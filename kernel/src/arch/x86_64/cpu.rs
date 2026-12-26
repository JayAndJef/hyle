//! Single instructions that read or change the state of the CPU.

use core::arch::asm;
use core::arch::x86_64::{__cpuid, __cpuid_count, _rdtsc};

use kcore::mem::Window;
use kcore::processor::{Facts, Settings};

use crate::cell::KernelCell;

/// A model-specific register: a setting of the CPU with a number.
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Msr {
    /// Whether the interrupt controller of this CPU is on.
    ApicBase = 0x1b,
    /// Which guesses count. Only processors with [`Settings::enhanced_ibrs`] get a value here.
    SpeculationControl = 0x48,
    /// The version of the microcode of a processor of AMD.
    MicrocodeVersion = 0x8b,
    /// Which flaws a processor of Intel does not have.
    Capabilities = 0x10a,
    /// Which protections of a processor of Intel are switched off.
    Switches = 0x123,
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
    /// What the CPU adds to an address that uses the segment `fs`.
    FsBase = 0xc000_0100,
    /// The same for `gs`.
    GsBase = 0xc000_0101,
    /// How a processor of AMD decodes instructions.
    DecodeControl = 0xc001_1029,
}

/// Whether the CPU has the instructions for the bases of `fs` and `gs`, and
/// [`protect`] has allowed them.
static HAS_BASES: KernelCell<bool> = KernelCell::new(false);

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
    /// Programs can use AVX, and the kernel can save its registers with `xsave`.
    pub avx: bool,
    /// The CPU has AVX-512.
    pub avx_512: bool,
    /// Programs can set the bases of `fs` and `gs`.
    pub fsgsbase: bool,
    /// The CPU has the instruction `cmpxchg16b`, which writes 16 bytes at once.
    pub cmpxchg16b: bool,
    /// The CPU has the instruction `clflush`, and it is for [`CACHE_LINE`] bytes.
    pub clflush: bool,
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

/// Reads the CPU's counter.
pub fn read_counter() -> u64 {
    // SAFETY: every CPU with 64-bit mode has it, and reading it has no side effect.
    unsafe { _rdtsc() }
}

/// Reports whether the CPU promises that the counter always runs at the same speed.
pub fn is_counter_steady() -> bool {
    let known = __cpuid(0x8000_0000).eax >= 0x8000_0007;
    known && __cpuid(0x8000_0007).edx & 1 << 8 != 0
}

/// Chooses the kinds of caching that page tables can ask for. With both caching bits
/// set in an entry, the CPU does not cache the page. With only the first one, it
/// collects writes (write-combining), instead of write-through as after a reset.
///
/// Call this directly after the switch to the kernel's own page tables. Only the entries for
/// the screen have only the first bit there, and nothing may have used them before.
pub fn set_caching_types() {
    // SAFETY: all other kinds are as after a reset. Limine changes only kinds that the
    // kernel's page tables do not use. The kernel has not touched the screen through its own
    // mapping yet, so no cache holds a part of it.
    unsafe { write_msr(Msr::Pat, 0x0007_0106_0007_0106) };
    // The CPU can have read entries ahead of time, together with the old meaning.
    forget_translations();
}

/// Makes the CPU forget what it knows from the page tables, and read them again.
fn forget_translations() {
    // SAFETY: the same table stays in use. The kernel marks no entry as global, and
    // `protect` has turned that feature off, so nothing survives.
    unsafe {
        asm!("mov {0}, cr3", "mov cr3, {0}", out(reg) _, options(nostack, preserves_flags));
    };
}

/// Waits until everything that was written has left the CPU, also writes that it collects.
pub fn finish_writes() {
    // SAFETY: this changes no value.
    unsafe { asm!("sfence", options(nostack, preserves_flags)) };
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

/// How many bytes [`write_back`] concerns.
pub const CACHE_LINE: usize = 64;

const _: () = assert!(CACHE_LINE as u64 == Window::CACHE_LINE);

/// Writes the part of the caches that contains this byte back to RAM. It is there before
/// anything that is written afterwards.
///
/// # Safety
/// The CPU must have [`Features::clflush`], and the byte must be mapped.
pub unsafe fn write_back(byte: *const u8) {
    // SAFETY: the caller promises both. The instruction changes no value.
    unsafe { asm!("clflush [{}]", in(reg) byte, options(nostack, preserves_flags)) };
}

/// Returns the bases of `fs` and `gs`. Both are 0 if programs cannot set them.
pub fn bases() -> [u64; 2] {
    if !has_bases() {
        return [0; 2];
    }
    let (fs, gs);
    // SAFETY: `protect` has allowed these instructions, and they only read.
    unsafe {
        asm!("rdfsbase {}", "rdgsbase {}", out(reg) fs, out(reg) gs,
            options(nomem, nostack, preserves_flags));
    };
    [fs, gs]
}

/// Sets the bases of `fs` and `gs` to values from [`bases`], or to 0. Call this after
/// [`clear_segments`], which can change them.
pub fn set_bases([fs, gs]: [u64; 2]) {
    if has_bases() {
        // SAFETY: `protect` has allowed these instructions, and the kernel uses neither
        // segment. The CPU accepts every value that a program could set.
        unsafe {
            asm!("wrfsbase {}", "wrgsbase {}", in(reg) fs, in(reg) gs,
                options(nomem, nostack, preserves_flags));
        };
    }
}

/// Reports whether [`bases`] can work.
fn has_bases() -> bool {
    // SAFETY: only `protect` writes this, during boot. No reference to it exists.
    unsafe { HAS_BASES.get().read() }
}

/// Makes `fxsave` save all registers. AMD has a setting with which it leaves out those
/// of SSE when the kernel uses it.
pub fn save_everything() {
    let value = read_msr(Msr::Efer) & !(1 << 14);
    // SAFETY: the kernel does not use that setting, and the other bits stay.
    unsafe { write_msr(Msr::Efer, value) };
}

/// Sets `XCR0`: the registers that programs can use, and that `xsave` saves.
///
/// # Safety
/// The CPU must have all of them, x87 must be among them, and [`protect`] must have
/// found that [`Features::avx`] is true.
pub unsafe fn set_allowed_registers(parts: u64) {
    let [high, low] = [parts >> 32, parts & 0xffff_ffff];
    // SAFETY: the caller promises that the CPU accepts the value. The kernel uses none
    // of these registers.
    unsafe {
        asm!("xsetbv", in("ecx") 0, in("rax") low, in("rdx") high,
            options(nostack, preserves_flags));
    };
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
        // AVX without XSAVE cannot exist, but a virtual machine may claim it.
        avx: basic.ecx & 1 << 26 != 0 && basic.ecx & 1 << 28 != 0,
        avx_512: b & 1 << 16 != 0,
        fsgsbase: b & 1 != 0,
        cmpxchg16b: basic.ecx & 1 << 13 != 0,
        // The number stands for 8 bytes each.
        clflush: basic.edx & 1 << 19 != 0 && (basic.ebx >> 8 & 0xff) * 8 == CACHE_LINE as u32,
    }
}

/// Asks the CPU what `kcore` must know to decide whether untrusted programs are possible.
pub fn facts() -> Facts {
    let first = __cpuid(0);
    let basic = __cpuid(1);
    let last_of_amd = __cpuid(0x8000_0000).eax;
    let mut facts = Facts {
        maker: [first.ebx, first.edx, first.ecx],
        signature: basic.eax,
        leaf_1_ecx: basic.ecx,
        ..Facts::default()
    };
    // Some processors answer with another leaf if one does not exist.
    if first.eax >= 7 {
        let leaf = __cpuid_count(7, 0);
        facts.leaf_7_ebx = leaf.ebx;
        facts.leaf_7_edx = leaf.edx;
    }
    if last_of_amd >= 0x8000_0008 {
        facts.amd_8_ebx = __cpuid(0x8000_0008).ebx;
    }
    if last_of_amd >= 0x8000_0021 {
        let leaf = __cpuid(0x8000_0021);
        facts.amd_21_eax = leaf.eax;
        facts.amd_21_ecx = leaf.ecx;
    }
    if facts.has_capabilities() {
        facts.capabilities = read_msr(Msr::Capabilities);
    }
    if facts.has_switches() {
        facts.switches = read_msr(Msr::Switches);
    }
    if facts.has_version() {
        facts.version = (read_msr(Msr::MicrocodeVersion) & 0xffff_ffff) as u32;
    }
    facts
}

/// Turns on what keeps programs from choosing the kernel's guesses. It stays on for all
/// programs.
pub fn limit_guesses(settings: Settings) {
    if settings.automatic_ibrs {
        let value = read_msr(Msr::Efer) | 1 << 21;
        // SAFETY: `kcore` has found that the CPU has this bit. It only changes guesses.
        unsafe { write_msr(Msr::Efer, value) };
    }
    if settings.enhanced_ibrs {
        // SAFETY: as above. All other bits are off, as after a reset.
        unsafe { write_msr(Msr::SpeculationControl, 1) };
    }
    if settings.waiting_lfence {
        let value = read_msr(Msr::DecodeControl) | 1 << 1;
        // SAFETY: `kcore` has found that this is a real processor of a family that has this
        // register. The bit only makes `lfence` wait.
        unsafe { write_msr(Msr::DecodeControl, value) };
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
    // pages. Programs can use floating point, and a mistake in x87 is a fault and not
    // an interrupt.
    let cr0: u64 = 1 << 31 | 1 << 16 | 1 << 5 | 1 << 4 | 1 << 1 | 1;
    // Page tables with 64-bit entries, which are on already. Programs can use SSE, and
    // a mistake there is a fault of its own.
    let mut cr4: u64 = 1 << 5 | 1 << 9 | 1 << 10;
    for (wanted, bit) in [
        (features.machine_check, 6),
        (features.umip, 11),
        (features.fsgsbase, 16),
        // Without AVX, `fxsave` is enough. Programs then see that `xgetbv` does not
        // exist.
        (features.avx, 18),
        (features.smep, 20),
        (features.smap, 21),
    ] {
        if wanted {
            cr4 |= 1 << bit;
        }
    }
    // SAFETY: the CPU has these features. The kernel's own pages are not marked
    // as a program's, it writes only to writable ones, and it uses neither floating
    // point nor `fs` and `gs`. Limine uses page tables of four levels unless asked for five, so
    // the bit for five was off before.
    unsafe {
        asm!("mov cr0, {}", "mov cr4, {}", in(reg) cr0, in(reg) cr4,
            options(nostack, preserves_flags));
    };
    // The firmware may have left something there, which no program may see. Without the
    // instructions for it, nothing sets the bases again.
    for msr in [Msr::FsBase, Msr::GsBase] {
        // SAFETY: the kernel uses neither `fs` nor `gs`.
        unsafe { write_msr(msr, 0) };
    }
    // SAFETY: this runs once, during boot, and nothing keeps a reference.
    unsafe { HAS_BASES.get().write(features.fsgsbase) };
}
