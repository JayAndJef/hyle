//! Single instructions that read or change the state of the CPU.

use core::arch::asm;
use core::arch::x86_64::{__cpuid, __cpuid_count};

/// A model-specific register: a setting of the CPU with a number.
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Msr {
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
    let (low, high): (u32, u32);
    // SAFETY: every CPU with 64-bit mode has the registers in `Msr`, and reading
    // them has no side effect.
    unsafe {
        asm!("rdmsr", in("ecx") msr as u32, out("eax") low, out("edx") high,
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
