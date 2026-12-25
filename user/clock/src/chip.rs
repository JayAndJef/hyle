//! The clock chip, an MC146818 or something that behaves like it. It has a battery, so it knows
//! the date also after the computer was off.

use crate::date::Date;

/// The devices that the server needs.
pub trait Device {
    /// Reads a register of the chip.
    fn read(&mut self, register: u8) -> u8;

    /// Writes a register of the chip.
    fn write(&mut self, register: u8, value: u8);

    /// Lets the next interrupt of the chip arrive.
    fn acknowledge(&mut self);

    /// Reads the counter of the processor.
    fn counter(&mut self) -> u64;
}

/// How many ticks come in a second while they run.
pub const TICKS: u64 = 128;

/// The first control register. Bit 7 says that the date is changing at the moment, and the
/// lowest 4 bits how often the chip ticks.
const A: u8 = 10;
/// The second one: which interrupts there are, and how the date is written.
const B: u8 = 11;
/// The third one: which interrupts have come. Reading it clears all of them, and before that,
/// the chip interrupts no more.
const C: u8 = 12;

/// In A: the date is changing.
const IS_CHANGING: u8 = 1 << 7;
/// In A: 32,768 / 2^(9 − 1) ticks, which is 128.
const RATE: u8 = 9;
/// In B: the date stands still, so that somebody can set it.
const STANDS_STILL: u8 = 1 << 7;
/// In B: interrupt at every tick.
const TICKING: u8 = 1 << 6;
/// In B: interrupt at a certain time, and after each second.
const OTHERS: u8 = 1 << 5 | 1 << 4;
/// In B: numbers are ordinary ones. Otherwise each digit has 4 bits.
const IS_BINARY: u8 = 1 << 2;
/// In B: hours go from 0 to 23. Otherwise from 1 to 12, with [`AFTERNOON`].
const HAS_24_HOURS: u8 = 1 << 1;
/// In C: there was a tick.
const TICKED: u8 = 1 << 6;
/// In the hours: after noon.
const AFTERNOON: u8 = 1 << 7;

/// Where the century stands on nearly all computers. The chip itself has no place for it, so
/// another number can be there.
const CENTURY: u8 = 0x32;

/// How often [`read_date`] tries. A change takes about 2 ms, and one read over 1 µs, so this
/// is enough for several of them. Without a chip, the server goes on after less than a second.
const TRIES: u32 = 100_000;

/// Reads the date. `None` if the chip shows none that exists.
pub fn read_date(device: &mut impl Device) -> Option<Date> {
    let mut last = None;
    for _ in 0..TRIES {
        if device.read(A) & IS_CHANGING != 0 {
            last = None;
            continue;
        }
        // It can start to change while we read. Only two equal results in a row are certain.
        let registers = [0, 2, 4, 7, 8, 9, CENTURY, B].map(|register| device.read(register));
        if last == Some(registers) {
            return decode(registers);
        }
        last = Some(registers);
    }
    None
}

/// Turns the registers into a date.
fn decode(registers: [u8; 8]) -> Option<Date> {
    let [second, minute, hour, day, month, year, century, format] = registers;
    let number = |value: u8| {
        if format & IS_BINARY != 0 {
            return Some(u64::from(value));
        }
        let (tens, ones) = (value >> 4, value & 0xf);
        (tens < 10 && ones < 10).then(|| u64::from(tens) * 10 + u64::from(ones))
    };
    let hour = if format & HAS_24_HOURS != 0 {
        number(hour)?
    } else {
        let from_1 = number(hour & !AFTERNOON)?;
        if !(1..=12).contains(&from_1) {
            return None;
        }
        // 12 comes before 1 here.
        from_1 % 12 + if hour & AFTERNOON != 0 { 12 } else { 0 }
    };
    let year = number(year)?;
    if year > 99 {
        return None;
    }
    // The one of this software. A computer whose date is older has lost it.
    let century = number(century).filter(|century| (20..30).contains(century));
    Some(Date {
        year: century.unwrap_or(20) * 100 + year,
        month: number(month)?,
        day: number(day)?,
        hour,
        minute: number(minute)?,
        second: number(second)?,
    })
}

/// Turns off all interrupts of the chip, and forgets those that have come.
pub fn stop(device: &mut impl Device) {
    set_ticking(device, false);
    device.read(C);
    device.acknowledge();
}

/// Lets the chip tick, or not.
pub fn set_ticking(device: &mut impl Device, is_ticking: bool) {
    if is_ticking {
        let a = device.read(A);
        device.write(A, a & 0x70 | RATE);
        // The chip notes ticks also while they are off. An old one would come at once.
        device.read(C);
    }
    let b = device.read(B) & !(TICKING | OTHERS | STANDS_STILL);
    device.write(B, if is_ticking { b | TICKING } else { b });
}

/// Returns whether there was a tick since the last call. The next one can come after that.
pub fn take_tick(device: &mut impl Device) -> bool {
    let has_ticked = device.read(C) & TICKED != 0;
    // Only now. A tick in between has found the line free, and the kernel has kept it.
    device.acknowledge();
    has_ticked
}
