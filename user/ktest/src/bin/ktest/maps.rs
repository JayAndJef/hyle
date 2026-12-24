//! Address spaces: what `kcore`'s own tests cannot see, because it depends on the
//! translations that the processor remembers.

use core::sync::atomic::{AtomicU64, Ordering};

use abi::{BootInfo, Error, SlotName, object, rights};
use ktest::kernel;

use crate::kit::{DATA, HIGHEST, Kit, PAGE, SPACE, TABLE, is_stopped};

/// Runs all tests of this module.
pub fn run(info: &BootInfo) {
    example();
    shared_page();
    access();
    made_at_boot(info);
    old_translations();
    second_address_space();
}

/// Writes a number to an address and reads it back.
fn write_and_read(address: u64, value: u64) {
    let place = address as *mut u64;
    // SAFETY: the caller has mapped a Page there that nothing else uses.
    unsafe { place.write_volatile(value) };
    // SAFETY: as above.
    assert_eq!(unsafe { place.read_volatile() }, value);
}

/// 1 if a Thread that runs [`touch`] has got to its end, otherwise 0.
static TOUCHED: AtomicU64 = AtomicU64::new(0);

/// Reads from the address `address`, and writes the same back if bit 0 is set.
/// Then stops itself.
extern "C" fn touch(address: u64) -> ! {
    let place = (address & !1) as *mut u64;
    // SAFETY: the kernel stops this Thread if the address is not mapped. That is
    // what the tests want to know.
    let value = unsafe { place.read_volatile() };
    if address & 1 != 0 {
        // SAFETY: as above.
        unsafe { place.write_volatile(value) };
    }
    TOUCHED.store(1, Ordering::SeqCst);
    loop {
        kernel::yield_now();
    }
}

/// Reports whether a Thread can access an address. Bit 0 asks for writing too.
fn can_touch(kit: &mut Kit, address: u64) -> bool {
    TOUCHED.store(0, Ordering::SeqCst);
    let thread = kit.thread(HIGHEST, touch, address);
    assert_eq!(kernel::start(thread), Ok(()));
    kernel::yield_now();
    let is_alive = !is_stopped(thread);
    assert_eq!(is_alive, TOUCHED.load(Ordering::SeqCst) != 0);
    assert_eq!(kernel::delete(thread), Ok(()));
    is_alive
}

/// The example of the specification, step by step.
fn example() {
    let mut kit = Kit::new();
    let page = kit.object(object::PAGE, 0);
    let [high, middle, low] = [(); 3].map(|()| kit.object(object::PAGE_TABLE, 0));
    let address = 0x100_0000_0000;
    let map = || kernel::map_page(page, SPACE, address, DATA);
    assert_eq!(map(), Err(Error::NoPageTable));
    for table in [high, middle, low] {
        assert_eq!(kernel::map_table(table, SPACE, address), Ok(()));
    }
    assert_eq!(map(), Ok(()));
    write_and_read(address, 0x1234);
    let again = kernel::map_page(page, SPACE, address + PAGE, rights::READ);
    assert_eq!(again, Err(Error::AlreadyMapped));
    assert_eq!(kernel::delete(middle), Ok(()));
    let table = || kernel::map_table(low, SPACE, address);
    assert_eq!(table(), Err(Error::TableNotEmpty));
    assert_eq!(kernel::unmap(low), Ok(()));
    assert_eq!(table(), Ok(()));
    kit.finish();
}

/// Two addresses can lead to the same RAM.
fn shared_page() {
    let mut kit = Kit::new();
    let (page, first) = kit.page();
    let copy = kit.slot();
    assert_eq!(kernel::copy(page, copy, rights::READ, 0), Ok(()));
    let second = kit.address(1);
    let too_much = kernel::map_page(copy, SPACE, second, DATA);
    assert_eq!(too_much, Err(Error::InvalidAccess));
    kit.map(copy, SPACE, second, rights::READ);
    write_and_read(first, 77);
    // SAFETY: the copy is mapped there.
    assert_eq!(unsafe { (second as *const u64).read_volatile() }, 77);
    kit.finish();
}

/// The processor enforces the access of a mapping.
fn access() {
    let mut kit = Kit::new();
    let (page, address) = kit.page();
    write_and_read(address, 5);
    assert!(can_touch(&mut kit, address));
    assert!(can_touch(&mut kit, address | 1));
    assert_eq!(kernel::unmap(page), Ok(()));
    kit.map(page, SPACE, address, rights::READ);
    assert!(can_touch(&mut kit, address));
    assert!(!can_touch(&mut kit, address | 1), "wrote to a constant");
    kit.finish();
}

/// The program can read the boot information and the archive, from the first Page to
/// the last one, and cannot write to them.
fn made_at_boot(info: &BootInfo) {
    let mut kit = Kit::new();
    let start = &raw const *info as u64;
    let mut check = |start: u64, bytes: u64| {
        for address in [start, start + bytes - 8] {
            assert!(can_touch(&mut kit, address), "no read at {address:#x}");
            assert!(!can_touch(&mut kit, address | 1), "wrote to {address:#x}");
        }
    };
    check(start, BootInfo::SPACE as u64);
    if info.archive != 0 {
        check(info.archive, info.archive_size.next_multiple_of(PAGE));
    }
    kit.finish();
}

/// Every way to remove a mapping takes effect at once, although the processor has
/// used it shortly before.
fn old_translations() {
    let mut kit = Kit::new();
    let ways: [fn(SlotName, SlotName); 5] = [
        |page, _| assert_eq!(kernel::unmap(page), Ok(())),
        |page, _| assert_eq!(kernel::delete(page), Ok(())),
        |_, original| assert_eq!(kernel::revoke(original), Ok(())),
        |_, original| assert_eq!(kernel::delete(original), Ok(())),
        |_, _| {},
    ];
    for (number, remove) in ways.into_iter().enumerate() {
        let original = kit.object(object::PAGE, 0);
        let page = kit.slot();
        assert_eq!(kernel::copy(original, page, DATA, 0), Ok(()));
        let address = kit.address(1);
        kit.map(page, SPACE, address, DATA);
        write_and_read(address, 9);
        remove(page, original);
        // The last two ways leave the mapping alone.
        assert_eq!(can_touch(&mut kit, address), number >= 3, "way {number}");
    }

    // The same through a PageTable of its own.
    let page = kit.object(object::PAGE, 0);
    let table = kit.object(object::PAGE_TABLE, 0);
    // The other tables on the way exist, because this is 2 MiB further.
    let address = 0x200_0020_0000;
    assert_eq!(kernel::map_table(table, SPACE, address), Ok(()));
    kit.map(page, SPACE, address, DATA);
    write_and_read(address, 9);
    assert_eq!(kernel::delete(table), Ok(()));
    assert!(!can_touch(&mut kit, address));
    kit.finish();
}

/// Where the second program finds its code, and the Page it shares.
const CODE: u64 = 0x40_0000;
/// The shared Page. This program has it at another address.
const SHARED: u64 = 0x50_0000;

/// A whole program. It adds 1 to the number at `rdi`, makes system calls, and
/// repeats that. It must not depend on where it is.
#[unsafe(naked)]
extern "C" fn counter() -> ! {
    core::arch::naked_asm!(
        "2:",
        "inc qword ptr [rdi]",
        // `yield`.
        "mov eax, 14",
        "syscall",
        "test rax, rax",
        "jz 2b",
        "ud2",
    )
}

/// A program in an address space of its own runs, makes calls and is interrupted.
fn second_address_space() {
    let mut kit = Kit::new();
    let space = kit.object(object::ADDRESS_SPACE, 0);

    let (code, address) = kit.page();
    // SAFETY: the Page is mapped there and nothing else uses it. The program is
    // shorter than 64 bytes, and more bytes of code follow it.
    unsafe {
        core::ptr::copy_nonoverlapping(counter as *const u8, address as *mut u8, 64);
    };
    let code_copy = kit.slot();
    let readable = rights::READ | rights::EXTRA;
    assert_eq!(kernel::copy(code, code_copy, readable, 0), Ok(()));
    kit.map(code_copy, space, CODE, readable);

    let (shared, address) = kit.page();
    let shared_copy = kit.slot();
    assert_eq!(kernel::copy(shared, shared_copy, DATA, 0), Ok(()));
    kit.map(shared_copy, space, SHARED, DATA);

    let thread = kit.object(object::THREAD, 0);
    assert_eq!(kernel::start(thread), Err(Error::NotConfigured));
    assert_eq!(kernel::attach(thread, 1, TABLE), Ok(()));
    assert_eq!(kernel::attach(thread, 2, space), Ok(()));
    assert_eq!(kernel::set_registers(thread, CODE, 0, SHARED), Ok(()));
    assert_eq!(kernel::set_priority(thread, HIGHEST), Ok(()));
    assert_eq!(kernel::start(thread), Ok(()));
    let count = || {
        // SAFETY: the Page is mapped there. Both programs use it one at a time.
        unsafe { (address as *const u64).read_volatile() }
    };
    // It runs at least once for each `yield`, and also when the turn of this
    // Thread ends by itself.
    let runs_again = || {
        let before = count();
        kernel::yield_now();
        count() > before
    };
    for _ in 0..100 {
        assert!(runs_again());
    }

    // Without its address space, the next instruction is a fault.
    assert_eq!(kernel::delete(space), Ok(()));
    assert!(runs_again(), "its own capability keeps the address space");
    let another = kit.object(object::ADDRESS_SPACE, 0);
    assert_eq!(kernel::attach(thread, 2, another), Ok(()));
    assert!(!runs_again());
    assert!(is_stopped(thread));
    kit.finish();
}
