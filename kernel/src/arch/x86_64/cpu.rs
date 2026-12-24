//! Single instructions that read or change the state of the CPU.

use core::arch::asm;
use core::arch::x86_64::{__cpuid, __cpuid_count};

/// A model-specific register: a setting of the CPU with a number.
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Msr {
    /// Whether the interrupt controller of this CPU is on.
    ApicBase = 0x1b,
    /// Which kinds of caching page tables can choose from.
    Pat = 0x277,
    /// Whether RAM is encrypted, and how many address bits choose the key.
    TmeActivate = 0x982,
    /// The number of that controller.
    ApicNumber = 0x802,
    /// The version of that controller, and how many of the `Lvt` ones exist.
    ApicVersion = 0x803,
    /// Interrupts of at most this importance wait.
    ApicTaskPriority = 0x808,
    /// Writing 0 says that an interrupt has been handled.
    ApicEnd = 0x80b,
    /// The software switch of the controller.
    ApicSpurious = 0x80f,
    /// Which interrupts are being handled. The first of 8.
    ApicInService = 0x810,
    /// What happens on many corrected memory errors.
    LvtCorrected = 0x82f,
    /// What happens when the timer reaches 0.
    LvtTimer = 0x832,
    /// What happens when the CPU gets too hot.
    LvtThermal = 0x833,
    /// What happens when a performance counter overflows.
    LvtPerformance = 0x834,
    /// What happens on a signal at the first pin.
    LvtPin0 = 0x835,
    /// What happens on a signal at the second pin.
    LvtPin1 = 0x836,
    /// What happens on an error in the controller.
    LvtError = 0x837,
    /// Where the timer starts to count down. Writing it starts the timer.
    TimerStart = 0x838,
    /// What the timer shows.
    TimerNow = 0x839,
    /// How much slower than its clock the timer counts.
    TimerDivide = 0x83e,
    /// The code segment for `sysenter`, an older way to call the kernel.
    SysenterCs = 0x174,
    /// Which optional features are on.
    Efer = 0xc000_0080,
    /// The segments that `syscall` uses.
    Star = 0xc000_0081,
    /// Where `syscall` enters the kernel.
    Lstar = 0xc000_0082,
    /// The flags that `syscall` clears.
    Fmask = 0xc000_0084,
}

/// Reads a model-specific register.
pub fn read_msr(msr: Msr) -> u64 {
    read_msr_after(msr, 0)
}

/// Reads the model-specific register `offset` places after `msr`.
pub fn read_msr_after(msr: Msr, offset: u32) -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: reading these registers has no side effect. If the CPU lacks one,
    // that is a fault, which stops the kernel.
    unsafe {
        asm!("rdmsr", in("ecx") msr as u32 + offset, out("eax") low, out("edx") high,
            options(nomem, nostack, preserves_flags));
    };
    u64::from(high) << 32 | u64::from(low)
}

/// Writes a model-specific register.
///
/// # Safety
/// The CPU must still run the kernel correctly with the new value.
pub unsafe fn write_msr(msr: Msr, value: u64) {
    let [high, low] = [value >> 32, value & 0xffff_ffff];
    // SAFETY: the caller answers for the effect.
    unsafe {
        asm!("wrmsr", in("ecx") msr as u32, in("rax") low, in("rdx") high,
            options(nostack, preserves_flags));
    };
}

/// Returns the address that the last page fault was about.
pub fn fault_address() -> u64 {
    let address;
    // SAFETY: reading this register has no side effect.
    unsafe { asm!("mov {}, cr2", out(reg) address, options(nomem, nostack, preserves_flags)) };
    address
}

/// Switches to another address space.
///
/// # Safety
/// `top_table` must be the physical address of a valid top page table that maps
/// the kernel's code, variables and current stack as they are mapped now.
pub unsafe fn set_top_table(top_table: u64) {
    // SAFETY: the caller promises that the kernel can continue there.
    unsafe { asm!("mov cr3, {}", in(reg) top_table, options(nostack, preserves_flags)) };
}

/// Features this CPU has.
pub struct Features {
    /// Its interrupt controller can be reached through model-specific registers.
    pub x2apic: bool,
    /// Pages can be marked as not executable.
    pub no_execute: bool,
    /// The kernel can be kept from executing a program's pages.
    pub smep: bool,
    /// The kernel can be kept from reading and writing a program's pages.
    pub smap: bool,
    /// The CPU can report hardware errors.
    pub machine_check: bool,
    /// Programs can be kept from reading where the CPU's tables are.
    pub umip: bool,
}

/// How often two things count in one second.
#[derive(Clone, Copy)]
pub struct Speeds {
    /// The timer of the interrupt controller, if it counts every tick of its clock.
    pub timer: u64,
    /// The counter that `rdtsc` reads.
    pub counter: u64,
}

/// Returns both speeds, if the CPU says all of it.
pub fn speeds() -> Option<Speeds> {
    let known = __cpuid(0).eax >= 0x15;
    if !known {
        return None;
    }
    let leaf = __cpuid(0x15);
    // The timer runs at the clock in `ecx` only if the CPU also says how that relates
    // to the counter, which is `ebx / eax` times as fast.
    let [divisor, factor, clock] = [leaf.eax, leaf.ebx, leaf.ecx].map(u64::from);
    let is_complete = divisor != 0 && factor != 0 && clock != 0;
    is_complete.then(|| Speeds {
        timer: clock,
        // The product of two numbers of 32 bits fits.
        counter: clock * factor / divisor,
    })
}

/// Reports whether the CPU promises that the counter always runs at the same speed.
pub fn is_counter_steady() -> bool {
    let known = __cpuid(0x8000_0000).eax >= 0x8000_0007;
    known && __cpuid(0x8000_0007).edx & 1 << 8 != 0
}

/// Chooses the kinds of caching that page tables can ask for. With both caching bits
/// set in an entry, the CPU does not cache the page.
pub fn set_caching_types() {
    // SAFETY: this is the value after a reset. Limine changes only kinds that the
    // kernel's page tables do not use.
    unsafe { write_msr(Msr::Pat, 0x0007_0406_0007_0406) };
}

/// Returns the first physical address that the CPU cannot use.
pub fn end_of_addresses() -> u64 {
    let known = __cpuid(0x8000_0000).eax >= 0x8000_0008;
    let mut bits = if known {
        __cpuid(0x8000_0008).eax & 0xff
    } else {
        36
    };
    // With encryption by several keys, the upper bits choose the key. The same RAM
    // then has many addresses.
    let has_keys = __cpuid(0).eax >= 7 && __cpuid_count(7, 0).ecx & 1 << 13 != 0;
    if has_keys {
        bits -= (read_msr(Msr::TmeActivate) >> 32 & 0xf) as u32;
    }
    1 << bits.min(47)
}

/// Clears the segment registers that a program can change and no Thread saves.
pub fn clear_segments() {
    // SAFETY: the kernel does not use these segments.
    unsafe {
        asm!("mov ds, {0:e}", "mov es, {0:e}", "mov fs, {0:e}", "mov gs, {0:e}",
            in(reg) 0, options(nomem, nostack, preserves_flags));
    };
}

/// Turns off breakpoints that the firmware may have left.
pub fn clear_breakpoints() {
    // SAFETY: without breakpoints, the debug registers do nothing.
    unsafe { asm!("mov dr7, {}", in(reg) 0x400_u64, options(nomem, nostack, preserves_flags)) };
}

/// Asks the CPU which features it has.
pub fn features() -> Features {
    let has_leaf_7 = __cpuid(0).eax >= 7;
    let basic = __cpuid(1);
    let extended = __cpuid(0x8000_0001);
    let (b, c) = if has_leaf_7 {
        let leaf = __cpuid_count(7, 0);
        (leaf.ebx, leaf.ecx)
    } else {
        (0, 0)
    };
    Features {
        x2apic: basic.ecx & 1 << 21 != 0,
        no_execute: extended.edx & 1 << 20 != 0,
        machine_check: basic.edx & 1 << 7 != 0,
        smep: b & 1 << 7 != 0,
        smap: b & 1 << 20 != 0,
        umip: c & 1 << 2 != 0,
    }
}

/// Lets page tables forbid execution. Call this before using such tables.
pub fn allow_no_execute() {
    let value = read_msr(Msr::Efer) | 1 << 11;
    // SAFETY: this only gives a meaning to a bit in page table entries. The
    // bootloader's tables use it in the same way or not at all.
    unsafe { write_msr(Msr::Efer, value) };
}

/// Turns on the protections of the kernel against itself and programs. Whatever
/// else the bootloader or the firmware had turned on is off afterwards.
pub fn protect(features: &Features) {
    // 64-bit mode and paging, which are on already. The kernel obeys read-only
    // pages. A program that uses floating point causes a fault, because nothing
    // saves those registers yet.
    let cr0: u64 = 1 << 31 | 1 << 16 | 1 << 5 | 1 << 4 | 1 << 3 | 1 << 1 | 1;
    // Page tables with 64-bit entries, which are on already.
    let mut cr4: u64 = 1 << 5;
    for (wanted, bit) in [
        (features.machine_check, 6),
        (features.umip, 11),
        (features.smep, 20),
        (features.smap, 21),
    ] {
        if wanted {
            cr4 |= 1 << bit;
        }
    }
    // SAFETY: the CPU has these features. The kernel's own pages are not marked
    // as a program's, it writes only to writable ones, and it uses no floating
    // point. Limine uses page tables of four levels unless asked for five, so
    // the bit for five was off before.
    unsafe {
        asm!("mov cr0, {}", "mov cr4, {}", in(reg) cr0, in(reg) cr4,
            options(nostack, preserves_flags));
    };
}
