//! The tables that tell the CPU about segments, faults and stacks.

use core::arch::asm;

use super::cpu::{self, Msr};
use super::entry;
use super::stacks::{FAULTS, FaultStack, MAIN};
use crate::cell::KernelCell;

/// The segment of the kernel's code.
pub const KERNEL_CODE: u16 = 0x08;
/// The segment of the kernel's data and stack.
pub const KERNEL_DATA: u16 = 0x10;
/// The segment of a program's data and stack. The lowest two bits say that a
/// program uses it.
pub const USER_DATA: u16 = 0x18 | 3;
/// The segment of a program's code.
pub const USER_CODE: u16 = 0x20 | 3;
/// The segment that describes the [`TaskState`].
const TASK_STATE: u16 = 0x28;

/// Where the CPU finds the stacks to switch to. It is called the task state
/// segment (TSS), although nothing else in it is used any more.
#[repr(C, packed(4))]
struct TaskState {
    /// Unused.
    reserved_0: u32,
    /// The stack for entering the kernel, and two that are never used.
    entry_stacks: [u64; 3],
    /// Unused.
    reserved_1: u64,
    /// The stacks of [`FaultStack`], from number 1 on.
    fault_stacks: [u64; 7],
    /// Unused.
    reserved_2: u64,
    /// Unused.
    reserved_3: u16,
    /// Where the list of I/O ports that programs may use starts. A value past
    /// the end of the segment means that they may use none.
    port_list: u16,
}

/// One entry of the interrupt table.
#[derive(Clone, Copy)]
#[repr(C)]
struct Gate {
    /// Bits 0 to 15 of the handler's address.
    low: u16,
    /// The code segment of the handler.
    segment: u16,
    /// The number of the stack in [`TaskState`], or 0 for the main stack.
    stack: u8,
    /// The kind of entry.
    kind: u8,
    /// Bits 16 to 31 of the address.
    middle: u16,
    /// Bits 32 to 63 of the address.
    high: u32,
    /// Unused.
    reserved: u32,
}

/// The number of the fault for breakpoints.
const BREAKPOINT: usize = 3;

impl Gate {
    /// An entry that is not in use.
    const NONE: Self = Self {
        low: 0,
        segment: 0,
        stack: 0,
        kind: 0,
        middle: 0,
        high: 0,
        reserved: 0,
    };

    /// Makes an entry that runs `handler` with interrupts off. Programs cannot
    /// trigger it with the `int` instruction.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the address is split into three parts"
    )]
    const fn new(handler: u64, stack: FaultStack) -> Self {
        Self {
            low: handler as u16,
            segment: KERNEL_CODE,
            stack: stack as u8,
            kind: 0x8e,
            middle: (handler >> 16) as u16,
            high: (handler >> 32) as u32,
            reserved: 0,
        }
    }

    /// The same entry, but programs can trigger it.
    const fn for_programs(mut self) -> Self {
        self.kind |= 3 << 5;
        self
    }
}

/// What `lgdt` and `lidt` read: the last valid offset of a table, and its address.
#[repr(C, packed)]
struct TablePointer {
    /// The size in bytes minus 1.
    limit: u16,
    /// Where the table starts.
    base: u64,
}

/// The segment table. The order of the program's segments is the one `sysretq`
/// needs. The last two entries describe the [`TaskState`] and are filled at boot.
///
/// The CPU ignores the addresses and sizes in the others.
static SEGMENTS: KernelCell<[u64; 7]> = KernelCell::new([
    0,
    0x00af_9b00_0000_ffff,
    0x00cf_9300_0000_ffff,
    0x00cf_f300_0000_ffff,
    0x00af_fb00_0000_ffff,
    0,
    0,
]);

/// The task state.
static STATE: KernelCell<TaskState> = KernelCell::new(TaskState {
    reserved_0: 0,
    entry_stacks: [0; 3],
    reserved_1: 0,
    fault_stacks: [0; 7],
    reserved_2: 0,
    reserved_3: 0,
    port_list: size_of::<TaskState>() as u16,
});

/// The interrupt table: what to run for each fault and interrupt. Every entry is
/// used. An unexpected interrupt would look like a fault otherwise.
static INTERRUPTS: KernelCell<[Gate; 256]> = KernelCell::new([Gate::NONE; 256]);

/// Fills all tables and hands them to the CPU. Call this once, at boot.
pub fn load() {
    fill();
    let segments = TablePointer {
        limit: (size_of::<[u64; 7]>() - 1) as u16,
        base: SEGMENTS.get() as u64,
    };
    let interrupts = TablePointer {
        limit: (size_of::<[Gate; 256]>() - 1) as u16,
        base: INTERRUPTS.get() as u64,
    };
    // SAFETY: both tables are filled, stay where they are and are not changed any
    // more. The far return loads the new code segment, which is as valid as the
    // old one. The unused segment registers get the null segment.
    unsafe {
        asm!(
            "lgdt [{segments}]",
            "push {code}",
            "lea {scratch}, [rip + 2f]",
            "push {scratch}",
            "retfq",
            "2:",
            "mov ss, {data:e}",
            "xor {scratch:e}, {scratch:e}",
            "mov ds, {scratch:e}",
            "mov es, {scratch:e}",
            "mov fs, {scratch:e}",
            "mov gs, {scratch:e}",
            "ltr {state:x}",
            "lidt [{interrupts}]",
            // No table of extra segments. An old one could lie where a program can
            // write to it.
            "lldt {scratch:x}",
            segments = in(reg) &raw const segments,
            interrupts = in(reg) &raw const interrupts,
            code = const KERNEL_CODE as u64,
            data = in(reg) u32::from(KERNEL_DATA),
            state = in(reg) TASK_STATE,
            scratch = out(reg) _,
        );
    }
    // SAFETY: 0 makes `sysenter` a fault. The kernel has no entry for it.
    unsafe { cpu::write_msr(Msr::SysenterCs, 0) };
    enable_syscall();
}

/// Writes the parts of the tables that are known only when the kernel runs.
fn fill() {
    // SAFETY: this runs once at boot, before the CPU uses the tables, and no
    // other reference to them exists.
    let state = unsafe { &mut *STATE.get() };
    state.entry_stacks = [MAIN.top(), 0, 0];
    let [debug, non_maskable, double, machine_check] = &FAULTS;
    state.fault_stacks = [
        debug.top(),
        non_maskable.top(),
        double.top(),
        machine_check.top(),
        0,
        0,
        0,
    ];

    let base = STATE.get() as u64;
    let limit = size_of::<TaskState>() as u64 - 1;
    // SAFETY: as above.
    let segments = unsafe { &mut *SEGMENTS.get() };
    // The address is spread over the entry for historical reasons. 0x89 says that
    // this is a task state that is present and not in use yet.
    segments[5] = limit | (base & 0xff_ffff) << 16 | 0x89 << 40 | (base >> 24 & 0xff) << 56;
    segments[6] = base >> 32;

    // SAFETY: as above.
    let interrupts = unsafe { &mut *INTERRUPTS.get() };
    for (vector, handler) in entry::fault_handlers().into_iter().enumerate() {
        let stack = match vector {
            1 => FaultStack::Debug,
            2 => FaultStack::NonMaskable,
            8 => FaultStack::Double,
            18 => FaultStack::MachineCheck,
            _ => FaultStack::Main,
        };
        interrupts[vector] = Gate::new(handler, stack);
    }
    // Otherwise `int3` in a program would be a general protection fault.
    interrupts[BREAKPOINT] = interrupts[BREAKPOINT].for_programs();
    for (vector, gate) in interrupts.iter_mut().enumerate().skip(entry::FAULT_COUNT) {
        *gate = Gate::new(entry::interrupt_handler(vector), FaultStack::Main);
    }
}

/// Lets programs enter the kernel with `syscall`.
fn enable_syscall() {
    // `syscall` takes the kernel's segments from the first number. The second one
    // is for `sysretq`, which the kernel does not use.
    let segments = u64::from(KERNEL_CODE) << 32 | u64::from(USER_DATA - 8) << 48;
    // Trap, interrupt, direction, nested task and alignment check.
    let cleared_flags = 1 << 8 | 1 << 9 | 1 << 10 | 1 << 14 | 1 << 18;
    // SAFETY: the segments are those of the table that `load` has loaded.
    unsafe { cpu::write_msr(Msr::Star, segments) };
    // SAFETY: this function expects exactly the state that `syscall` leaves.
    unsafe { cpu::write_msr(Msr::Lstar, entry::syscall_address()) };
    // SAFETY: the kernel needs none of these flags.
    unsafe { cpu::write_msr(Msr::Fmask, cleared_flags) };
    let efer = cpu::read_msr(Msr::Efer);
    // SAFETY: bit 0 turns on `syscall`, whose settings are complete.
    unsafe { cpu::write_msr(Msr::Efer, efer | 1) };
}
