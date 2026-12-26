//! The clock chip, an MC146818 or something that behaves like it. It has a battery, so it knows
//! the date also after the computer was off.

use crate::date::Date;
use crate::time::Device;

/// The first control register. Bit 7 says that the date is changing at the moment.
const A: u8 = 10;
/// The second one. It says how the date is written.
const B: u8 = 11;

/// In A: the date is changing.
const IS_CHANGING: u8 = 1 << 7;
/// In B: numbers are ordinary ones. Otherwise each digit has 4 bits.
const IS_BINARY: u8 = 1 << 2;
/// In B: hours go from 0 to 23. Otherwise from 1 to 12, with [`AFTERNOON`].
const HAS_24_HOURS: u8 = 1 << 1;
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
