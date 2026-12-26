//! The kernel's stacks.

use core::cell::UnsafeCell;

/// The size of a page.
const PAGE: usize = 4096;

/// The size of the stack for ordinary work. Boot needs the most, because it builds
/// large lists and a debug build copies them several times.
const MAIN_SIZE: usize = 256 * 1024;

/// The size of the stack for each fault that can strike at any moment.
const FAULT_SIZE: usize = 16 * 1024;

/// A stack, with a page below it that boot leaves unmapped. A stack that grows
/// too far then causes a fault instead of overwriting something.
#[repr(C, align(4096))]
pub struct Stack<const SIZE: usize> {
    /// The page that is not mapped.
    guard: [u8; PAGE],
    /// The stack itself.
    bytes: UnsafeCell<[u8; SIZE]>,
}

// SAFETY: Rust code never refers to the contents. Only the CPU uses them, as the
// stack of the one thing that runs.
unsafe impl<const SIZE: usize> Sync for Stack<SIZE> {}

impl<const SIZE: usize> Stack<SIZE> {
    /// Makes an empty stack.
    const fn new() -> Self {
        Self {
            guard: [0; PAGE],
            bytes: UnsafeCell::new([0; SIZE]),
        }
    }

    /// Returns the address after the last byte, where an empty stack starts.
    pub fn top(&self) -> u64 {
        self.bytes.get() as u64 + SIZE as u64
    }

    /// Returns how many bytes of the stack have been used at most, since the kernel
    /// has started.
    pub fn most_used(&self) -> usize {
        // The bootloader has filled it with zeros, and it grows downwards. So the
        // first word that is not zero is the deepest one that was used.
        let start = self.bytes.get().cast::<u64>();
        let words = SIZE / 8;
        let unused = (0..words)
            .take_while(|index| {
                let word = start.wrapping_add(*index);
                // SAFETY: the word lies inside the stack, which is always mapped. It
                // is volatile because the stack changes while this runs.
                unsafe { word.read_volatile() == 0 }
            })
            .count();
        SIZE - unused * 8
    }

    /// Returns the address of the page that must not be mapped.
    fn guard(&self) -> u64 {
        &raw const self.guard as u64
    }
}

/// The distance from the start of [`MAIN`] to its top, for assembly code.
pub const MAIN_TOP: usize = PAGE + MAIN_SIZE;

/// The stack for everything but the faults below.
pub static MAIN: Stack<MAIN_SIZE> = Stack::new();

/// The stacks for faults that can strike at any moment, in the order of
/// [`FaultStack`].
pub static FAULTS: [Stack<FAULT_SIZE>; 4] = [const { Stack::new() }; 4];

/// Which stack of [`FAULTS`] a fault uses. The values are the numbers that the
/// interrupt table stores, where 0 means the main stack.
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum FaultStack {
    /// The main stack.
    Main = 0,
    /// The debug exception.
    Debug = 1,
    /// The non-maskable interrupt.
    NonMaskable = 2,
    /// A fault while the CPU handled another fault.
    Double = 3,
    /// An error in the hardware.
    MachineCheck = 4,
}

/// Reports whether `page` lies below a stack and must stay unmapped.
pub fn is_guard(page: u64) -> bool {
    page == MAIN.guard() || FAULTS.iter().any(|stack| page == stack.guard())
}
