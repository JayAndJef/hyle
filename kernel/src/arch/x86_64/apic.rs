//! The interrupt controller inside the CPU (APIC) and its timer.
//!
//! `io_apic` is about the other kind of controller, which collects the interrupts of
//! devices.

use kcore::device::Interrupt;

use super::cpu::{self, Msr, Speeds, read_msr};
use super::port;
use super::serial::report;

/// The number of the timer's interrupt.
pub const TIMER: u64 = 48;

/// The number that interrupt 0 of a device has for the CPU. The others follow.
pub const FIRST_DEVICE: u64 = 64;

/// The number of the interrupt that the APIC sends when the real one went away.
pub const SPURIOUS: u64 = 255;

/// The setting that lets the timer count with every tick of its clock.
const DIVIDE_BY_1: u64 = 0b1011;

/// Interrupts with numbers below 32 have to wait, for ever. Those numbers belong
/// to faults, but the firmware can have left such an interrupt behind.
const PRIORITY_ABOVE_FAULTS: u64 = 0x10;

/// Turns off one source of interrupts.
const MASKED: u64 = 1 << 16;

/// Writes one of the controller's registers.
///
/// # Safety
/// The value must be one that this register allows, and must not cause an
/// interrupt that the kernel cannot handle.
unsafe fn write(msr: Msr, value: u64) {
    // SAFETY: the caller answers for the effect.
    unsafe { cpu::write_msr(msr, value) };
}

/// Turns the controller on, and finds out how fast its timer and the CPU's counter run.
/// The timer is not set yet. The steps and their order come from `docs/design/threads.md`.
///
/// # Errors
/// If the CPU has no x2APIC, or one of the two speeds cannot be found out.
pub fn start() -> Result<Speeds, &'static str> {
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
    // SAFETY: the interrupts that this lets through have handlers.
    unsafe { write(Msr::ApicTaskPriority, PRIORITY_ABOVE_FAULTS) };
    mask_all();
    finish_old_interrupts();
    // SAFETY: a valid setting. The timer is masked.
    unsafe { write(Msr::TimerDivide, DIVIDE_BY_1) };
    // The firmware can have left it running.
    set_timer(0);

    let (speeds, source) = match cpu::speeds() {
        Some(speeds) => (speeds, "says the CPU"),
        None => (measure()?, "measured"),
    };
    let Speeds { timer, counter } = speeds;
    let promise = if cpu::is_counter_steady() {
        "steady, says the CPU"
    } else {
        "maybe not steady, so the kernel uses the timer"
    };
    report!("locOS: the timer counts {timer} times per second, {source}");
    report!("locOS: the clock counts {counter} times per second, {source}, {promise}");
    // SAFETY: fires once each time it is started. The interrupt has a handler.
    unsafe { write(Msr::LvtTimer, TIMER) };
    Ok(speeds)
}

/// Returns the number of this controller, for those who send it interrupts.
///
/// # Errors
/// If it does not fit into the 8 bits that they have. 255 means all controllers.
pub fn number() -> Result<u8, &'static str> {
    match u8::try_from(read_msr(Msr::ApicNumber)) {
        Ok(number) if number != u8::MAX => Ok(number),
        _ => Err("the number of the CPU's interrupt controller is too large"),
    }
}

/// Returns the number that a device's interrupt has for the CPU.
pub fn vector_of(interrupt: Interrupt) -> u32 {
    (FIRST_DEVICE + interrupt.get()) as u32
}

/// Ends an interrupt with the number [`SPURIOUS`], if it was a real one. It would
/// block all others otherwise.
pub fn acknowledge_if_real() {
    // The last of the 256 bits.
    if cpu::read_msr_after(Msr::ApicInService, 7) & 1 << 31 != 0 {
        acknowledge();
    }
}

/// Turns off every source of interrupts in the controller itself.
fn mask_all() {
    // SAFETY: masking is always allowed. All controllers have these four.
    let mask = |msr| unsafe { write(msr, MASKED) };
    // The one for errors comes first, because changing the others can cause one.
    for msr in [Msr::LvtError, Msr::LvtTimer, Msr::LvtPin0, Msr::LvtPin1] {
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

/// Measures how far the timer and the CPU's counter count in a second, with the old PC
/// timer (PIT).
///
/// # Errors
/// If the PIT does not run. Some computers have it turned off.
fn measure() -> Result<Speeds, &'static str> {
    // Something outside the kernel can hold up the CPU. At the start of a measurement
    // that makes the results too small, and later too large. So the middle one of three
    // counts, for each of the two by itself.
    let results = [measure_once()?, measure_once()?, measure_once()?];
    Ok(Speeds {
        timer: middle(results.map(|speeds| speeds.timer)),
        counter: middle(results.map(|speeds| speeds.counter)),
    })
}

/// Returns the number that is neither the smallest nor the largest.
fn middle(mut numbers: [u64; 3]) -> u64 {
    numbers.sort_unstable();
    numbers[1]
}

/// Does one measurement, which takes 10 ms.
///
/// # Errors
/// As [`measure`].
fn measure_once() -> Result<Speeds, &'static str> {
    /// How often the PIT counts in a second.
    const PIT_CLOCK: u64 = 1_193_182;
    /// How far it counts here: 10 ms.
    const COUNT: u16 = 11_932;
    /// The port that starts its third channel, in bit 0. Bit 1 is the speaker.
    const GATE: u16 = 0x61;
    /// The bit of the same port that shows that the channel has reached 0.
    const FINISHED: u8 = 1 << 5;
    /// The port for the count of the third channel.
    const CHANNEL: u16 = 0x42;
    /// The port for its mode.
    const MODE: u16 = 0x43;
    /// More CPU cycles than this mean that it does not count. At 5 GHz it is 3 s.
    const LIMIT: u64 = 15_000_000_000;

    // SAFETY: reading this port has no side effect.
    let read_gate = || unsafe { port::read_u8(GATE) };
    let stopped = read_gate() & 0b1100;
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
    set_timer(u32::MAX);
    let start = cpu::read_counter();
    if read_gate() & FINISHED != 0 {
        return Err("the old PC timer is missing, so the new one cannot be measured");
    }
    let cycles = loop {
        let is_finished = read_gate() & FINISHED != 0;
        let cycles = cpu::read_counter().wrapping_sub(start);
        if cycles > LIMIT {
            return Err("the old PC timer does not count, so the new one cannot be measured");
        }
        if is_finished {
            break cycles;
        }
    };
    let counted = u64::from(u32::MAX) - timer();
    set_timer(0);
    // Neither product can overflow: `counted` has 32 bits, and `cycles` is at most
    // `LIMIT`.
    let per_second = |count: u64| count * PIT_CLOCK / u64::from(COUNT);
    Ok(Speeds {
        timer: per_second(counted),
        counter: per_second(cycles),
    })
}

/// Sets the timer to fire after `count`, or never if it is 0.
pub fn set_timer(count: u32) {
    // SAFETY: any number of 32 bits is allowed. If the timer is not masked, its interrupt
    // has a handler.
    unsafe { write(Msr::TimerStart, count.into()) };
}

/// Returns how far the timer still has to count. 0 if it has fired or was never set.
pub fn timer() -> u64 {
    read_msr(Msr::TimerNow)
}

/// Says that the last interrupt is handled, so that others can follow.
pub fn acknowledge() {
    // SAFETY: this register allows only 0.
    unsafe { write(Msr::ApicEnd, 0) };
}
