//! All unsafe code of the root program: memory that the compiler does not know about.
//!
//! - [`Notes`] makes new memory for what the root program has to remember.
//! - [`write`] and [`copy`] change Pages of other programs. They map a copy of the
//!   capability for a moment, at an address that nothing else uses.
//! - [`Once`] gives out a variable that would not fit on the stack, or that is one.
//! - [`archive`] finds the archive.

use core::cell::UnsafeCell;
use core::mem::{align_of, size_of};
use core::ptr;
use core::slice;
use core::sync::atomic::{AtomicBool, Ordering};

use abi::{BootInfo, SlotName, object, rights};
use runtime::kernel;

use crate::supply::Supply;
use root::slots::{SECOND, TEMPORARY};

/// The size of a Page.
const PAGE: usize = 4096;
/// The AddressSpace of the root program.
const SPACE: SlotName = SlotName::own(BootInfo::ADDRESS_SPACE);
/// Where the Page is mapped that is written.
const TARGET: usize = 0x2000_0000_0000;
/// Where the Page is mapped that is read.
const SOURCE: usize = TARGET + PAGE;
/// Where the notes start. The Page before them stays free.
const NOTES: usize = TARGET + 4 * PAGE;
/// Read and Write.
const READ_WRITE: u64 = rights::READ | rights::WRITE;

/// A variable that can be taken once, and then belongs to whoever has taken it.
pub struct Once<T> {
    /// Whether that has happened.
    is_taken: AtomicBool,
    /// The variable.
    value: UnsafeCell<T>,
}

// SAFETY: `take` gives the value to one caller only, which can be in another Thread. That is
// what `Send` allows.
unsafe impl<T: Send> Sync for Once<T> {}

impl<T> Once<T> {
    /// Makes the variable.
    pub const fn new(value: T) -> Self {
        Self {
            is_taken: AtomicBool::new(false),
            value: UnsafeCell::new(value),
        }
    }

    /// Returns the variable, or `None` if somebody has it already.
    #[expect(clippy::mut_from_ref, reason = "it gives out only one reference")]
    pub fn take(&'static self) -> Option<&'static mut T> {
        if self.is_taken.swap(true, Ordering::AcqRel) {
            return None;
        }
        // SAFETY: nobody else gets here, so this is the only reference.
        Some(unsafe { &mut *self.value.get() })
    }
}

/// Returns the archive, which is empty if there is none.
pub fn archive(info: &'static BootInfo) -> &'static [u8] {
    let address = usize::try_from(info.archive).unwrap_or(0);
    let size = usize::try_from(info.archive_size).unwrap_or(0);
    if address == 0 {
        return &[];
    }
    // SAFETY: the kernel has mapped so many bytes there for good, and nobody can write to
    // them. The root program has only the boot information that comes from the kernel.
    unsafe { slice::from_raw_parts(ptr::with_exposed_provenance(address), size) }
}

/// New memory of the root program itself, which it keeps for ever.
pub struct Notes {
    /// The next address that is not used yet: a multiple of [`PAGE`].
    next: usize,
}

impl Notes {
    /// Starts with no memory, and prepares the addresses for [`write`] and [`copy`]. There
    /// can be only one value of this type.
    pub fn new(supply: &mut Supply) -> Self {
        static IS_USED: AtomicBool = AtomicBool::new(false);
        assert!(
            !IS_USED.swap(true, Ordering::Relaxed),
            "the notes exist already"
        );
        // This makes the PageTables that the two windows need too, because they are in the
        // same 2 MiB.
        let mut notes = Self { next: NOTES };
        notes.add_page(supply);
        notes
    }

    /// Maps one more Page at the end.
    fn add_page(&mut self, supply: &mut Supply) {
        let address = u64::try_from(self.next).unwrap_or(u64::MAX);
        let page = supply.make_new(object::PAGE);
        loop {
            match kernel::map_page(page, SPACE, address, READ_WRITE) {
                Ok(()) => break,
                Err(abi::Error::NoPageTable) => {
                    let table = supply.make_new(object::PAGE_TABLE);
                    let result = kernel::map_table(table, SPACE, address);
                    assert_eq!(result, Ok(()), "cannot map a PageTable for the notes");
                }
                Err(error) => refuse(error),
            }
        }
        self.next = self.next.saturating_add(PAGE);
    }

    /// Returns how many Pages a list takes with so many values of this type.
    pub fn pages<T>(count: usize) -> usize {
        count.saturating_mul(size_of::<T>()).div_ceil(PAGE)
    }

    /// Makes a list with `count` values. `make` gets the index of each. A large value goes
    /// over the stack, so there is also [`copies`](Self::copies).
    pub fn list<T>(
        &mut self,
        supply: &mut Supply,
        count: usize,
        make: impl Fn(usize) -> T,
    ) -> &'static mut [T] {
        let write = |index, place: *mut T| {
            // SAFETY: `fill` promises memory for one value at `place`.
            unsafe { place.write(make(index)) }
        };
        // SAFETY: `write` writes a whole value.
        unsafe { self.fill(supply, count, write) }
    }

    /// Makes a list with `count` copies of `value`, which never goes over the stack.
    pub fn copies<T: Copy>(
        &mut self,
        supply: &mut Supply,
        count: usize,
        value: &T,
    ) -> &'static mut [T] {
        let write = |_, place| {
            // SAFETY: `fill` promises memory for one value at `place`. It is new, so `value`
            // does not lie there.
            unsafe { ptr::copy_nonoverlapping(value, place, 1) }
        };
        // SAFETY: `write` writes a whole value, which can be copied.
        unsafe { self.fill(supply, count, write) }
    }

    /// Makes a list with `count` values, which `write` writes one after the other.
    ///
    /// # Safety
    /// `write` gets the index of a value and its place, which is new, aligned and large
    /// enough. It must write a valid value there.
    unsafe fn fill<T>(
        &mut self,
        supply: &mut Supply,
        count: usize,
        write: impl Fn(usize, *mut T),
    ) -> &'static mut [T] {
        assert!(align_of::<T>() <= PAGE, "Pages are not aligned enough");
        let start = self.next;
        let Some(bytes) = count.checked_mul(size_of::<T>()) else {
            refuse(abi::Error::NotEnoughRam)
        };
        for _ in 0..bytes.div_ceil(PAGE) {
            self.add_page(supply);
        }
        let first: *mut T = ptr::with_exposed_provenance_mut(start);
        for index in 0..count {
            // `add_page` has mapped all these bytes, at addresses that nothing has used
            // before.
            write(index, first.wrapping_add(index));
        }
        // SAFETY: all values are written, `start` is a multiple of 4,096, and the memory
        // stays. Nobody else knows these addresses, because `next` lies behind them.
        unsafe { slice::from_raw_parts_mut(first, count) }
    }
}

/// Stops the root program, because the kernel has refused something that must work.
#[track_caller]
fn refuse(error: abi::Error) -> ! {
    let result: Result<(), abi::Error> = Err(error);
    assert_eq!(result, Ok(()), "cannot use memory");
    runtime::kernel::debug_exit(false)
}

/// Lets `use_it` use a Page that is mapped at `address`, and then removes it.
fn with_page(page: SlotName, slot: SlotName, address: usize, access: u64, use_it: impl FnOnce()) {
    let address = u64::try_from(address).unwrap_or(u64::MAX);
    let result = kernel::copy(page, slot, access, 0)
        .and_then(|()| kernel::map_page(slot, SPACE, address, access));
    if let Err(error) = result {
        refuse(error);
    }
    use_it();
    // This removes the mapping too. It fails only if there is no such slot.
    let _ = kernel::delete(slot);
}

/// Copies bytes to the start of a Page. Those that do not fit are left out.
pub fn write(page: SlotName, bytes: &[u8]) {
    let count = bytes.len().min(PAGE);
    with_page(page, TEMPORARY, TARGET, READ_WRITE, || {
        let target: *mut u8 = ptr::with_exposed_provenance_mut(TARGET);
        // SAFETY: a Page is mapped at `TARGET`, where no reference leads to. No program runs
        // that could use the same Page, because this Thread has the highest priority and does
        // not wait. The cleaner has a lower one too, and uses nothing but its stack.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), target, count) };
    });
}

/// Writes zeros to a Page, from this place on to its end.
pub fn clear_rest(page: SlotName, from: usize) {
    let from = from.min(PAGE);
    with_page(page, TEMPORARY, TARGET, READ_WRITE, || {
        let target: *mut u8 = ptr::with_exposed_provenance_mut(TARGET);
        // SAFETY: as in `write`. `from` + the number of bytes is the size of the Page.
        unsafe { ptr::write_bytes(target.wrapping_add(from), 0, PAGE.saturating_sub(from)) };
    });
}

/// Copies a whole Page.
pub fn copy(target: SlotName, source: SlotName) {
    with_page(target, TEMPORARY, TARGET, READ_WRITE, || {
        with_page(source, SECOND, SOURCE, rights::READ, || {
            let to: *mut u8 = ptr::with_exposed_provenance_mut(TARGET);
            let from: *const u8 = ptr::with_exposed_provenance(SOURCE);
            // SAFETY: as in `write`, for both Pages.
            unsafe { ptr::copy_nonoverlapping(from, to, PAGE) };
        });
    });
}
