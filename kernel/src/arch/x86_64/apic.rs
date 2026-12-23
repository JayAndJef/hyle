//! The interrupt controller inside the CPU (APIC) and its timer.
//!
//! **Assumed:** the bootloader has turned off all device interrupts in the other
//! controller, the I/O APIC. M5 takes that one over.

use core::arch::x86_64::_rdtsc;

use super::cpu::{self, Msr, read_msr};
use super::port;
use crate::cell::KernelCell;

/// The number of the timer's interrupt.
pub const TIMER: u64 = 48;

/// The number of the interrupt that the APIC sends when the real one went away.
pub const SPURIOUS: u64 = 255;

/// How many turns fit into a second: one takes 10 ms.
const TURNS_PER_SECOND: u64 = 100;

/// The timer counts once in this many ticks of its clock.
const DIVIDER: u64 = 16;

/// The setting for [`DIVIDER`].
const DIVIDE_BY_16: u64 = 0b0011;

/// Turns off one source of interrupts.
const MASKED: u64 = 1 << 16;

/// What the timer showed when the kernel last looked.
static LAST: KernelCell<u64> = KernelCell::new(0);

/// Writes one of the controller's registers.
///
/// # Safety
/// The value must be one that this register allows, and must not cause an
/// interrupt that the kernel cannot handle.
unsafe fn write(msr: Msr, value: u64) {
    // SAFETY: the caller answers for the effect.
    unsafe { cpu::write_msr(msr, value) };
}

/// Turns the controller and its timer on. Returns how far the timer counts in
/// one turn of a Thread. The steps and their order come from
/// `docs/design/threads.md`.
///
/// # Errors
/// If the CPU has no x2APIC, or the speed of the timer cannot be measured.
pub fn start() -> Result<u64, &'static str> {
    if !cpu::features().x2apic {
        return Err("the CPU has no x2APIC");
    }
    let base = read_msr(Msr::ApicBase);
    // SAFETY: turns the controller on, and keeps where it is. Going from off to
    // x2APIC in one step would be a fault.
    unsafe { write(Msr::ApicBase, base | 1 << 11) };
    // SAFETY: the CPU has an x2APIC.
    unsafe { write(Msr::ApicBase, base | 1 << 11 | 1 << 10) };
    // SAFETY: bit 8 is the software switch. The interrupt has a handler.
    unsafe { write(Msr::ApicSpurious, 1 << 8 | SPURIOUS) };
    // SAFETY: 0 lets every interrupt through. All of them have handlers.
    unsafe { write(Msr::ApicTaskPriority, 0) };
    mask_all();
    finish_old_interrupts();
    // SAFETY: a valid setting. The timer is masked.
    unsafe { write(Msr::TimerDivide, DIVIDE_BY_16) };

    let per_second = match cpu::timer_clock() {
        Some(clock) => clock / DIVIDER,
        None => measure()?,
    };
    let turn = per_second / TURNS_PER_SECOND;
    if turn == 0 || turn > u64::from(u32::MAX) {
        return Err("the timer has an impossible speed");
    }
    // SAFETY: fires once each time it is started. The interrupt has a handler.
    unsafe { write(Msr::LvtTimer, TIMER) };
    Ok(turn)
}

/// Turns off every source of interrupts in the controller itself.
fn mask_all() {
    // SAFETY: masking is always allowed. All controllers have these four.
    let mask = |msr| unsafe { write(msr, MASKED) };
    for msr in [Msr::LvtTimer, Msr::LvtPin0, Msr::LvtPin1, Msr::LvtError] {
        mask(msr);
    }
    // The others exist only if the number of the last source is high enough.
    let last = read_msr(Msr::ApicVersion) >> 16 & 0xff;
    for (number, msr) in [
        (4, Msr::LvtPerformance),
        (5, Msr::LvtThermal),
        (6, Msr::LvtCorrected),
    ] {
        if last >= number {
            mask(msr);
        }
    }
}

/// Says that all interrupts are handled that the firmware left unfinished. They
/// would block the timer.
fn finish_old_interrupts() {
    let unfinished: u32 = (0..8)
        .map(|part| cpu::read_msr_after(Msr::ApicInService, part).count_ones())
        .sum();
    for _ in 0..unfinished {
        acknowledge();
    }
}

/// Measures how far the timer counts in a second, with the old PC timer (PIT).
///
/// # Errors
/// If the PIT does not run. Some computers have it turned off.
fn measure() -> Result<u64, &'static str> {
    /// How often the PIT counts in a second.
    const PIT_CLOCK: u64 = 1_193_182;
    /// How far it counts here: 10 ms.
    const COUNT: u16 = 11_932;
    /// The port that starts its third channel, in bit 0, and shows in bit 5 that
    /// it has reached 0. Bit 1 is the speaker.
    const GATE: u16 = 0x61;
    /// The port for the count of the third channel.
    const CHANNEL: u16 = 0x42;
    /// The port for its mode.
    const MODE: u16 = 0x43;
    /// More CPU cycles than this mean that it does not count. At 5 GHz it is 3 s.
    const LIMIT: u64 = 15_000_000_000;

    // SAFETY: reading this port has no side effect.
    let stopped = unsafe { port::read_u8(GATE) } & !0b11;
    let [low, high] = COUNT.to_le_bytes();
    for (port, value) in [
        (GATE, stopped),
        // The third channel counts down once, from a number of two bytes.
        (MODE, 0b1011_0000),
        (CHANNEL, low),
        (CHANNEL, high),
        (GATE, stopped | 1),
    ] {
        // SAFETY: these ports belong to the PIT and the speaker, which do not
        // access memory.
        unsafe { port::write_u8(port, value) };
    }
    set_timer(u64::from(u32::MAX));
    // SAFETY: every CPU with 64-bit mode has this counter.
    let start = unsafe { _rdtsc() };
    // SAFETY: as for the first read.
    while unsafe { port::read_u8(GATE) } & 1 << 5 == 0 {
        // SAFETY: as above.
        let now = unsafe { _rdtsc() };
        if now.wrapping_sub(start) > LIMIT {
            return Err("the old PC timer does not count, so the new one cannot be measured");
        }
    }
    let counted = elapsed();
    set_timer(0);
    Ok(counted * PIT_CLOCK / u64::from(COUNT))
}

/// Sets the timer to fire after `count`, or never if it is 0.
pub fn set_timer(count: u64) {
    // SAFETY: any number of 32 bits is allowed, and `start` checks that a turn
    // fits. If the timer is not masked, its interrupt has a handler.
    unsafe { write(Msr::TimerStart, count) };
    // SAFETY: `KernelCell` says why nothing else uses it now.
    unsafe { LAST.get().write(count) };
}

/// Returns what the timer showed at the last [`set_timer`] or [`elapsed`].
pub fn last_shown() -> u64 {
    // SAFETY: as in `set_timer`.
    unsafe { LAST.get().read() }
}

/// Returns how far the timer has counted since the kernel last looked.
pub fn elapsed() -> u64 {
    let now = read_msr(Msr::TimerNow);
    // SAFETY: as in `set_timer`.
    let last = unsafe { LAST.get().replace(now) };
    last.saturating_sub(now)
}

/// Says that the last interrupt is handled, so that others can follow.
pub fn acknowledge() {
    // SAFETY: this register allows only 0.
    unsafe { write(Msr::ApicEnd, 0) };
}
