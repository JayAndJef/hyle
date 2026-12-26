//! Makes the kernel stop at five places of the boot, and once because there is no `init`. Reads
//! on the screen what it says. Reads the text of the start too, while the kernel sleeps.
//!
//! `docs/spec/kernel-text.md` says what must be there, and `kernel/src/places.rs` has the places.

use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use crate::Result;
use crate::control::Control;
use crate::picture::Font;
use crate::qemu::{self, Build, Built, Firmware, Image, Look, Machine};
use crate::run::work_dir;

/// How long a computer may take until it has stopped.
const LIMIT: Duration = Duration::from_secs(40);

/// The first row of the picture.
const TITLE: &str = "Hyle has stopped, and cannot go on.";

/// The row above the old lines.
const HEADING: &str = "The last lines of the kernel:";

/// The last row of the picture.
const LAST: &str = "Hold the power button to switch off.";

/// The first line that the kernel writes.
const FIRST_LINE: &str = "hyle: booted";

/// The size of a character of the kernel in pixels.
const CHARACTER: (usize, usize) = (8, 16);

/// A place where the kernel stops.
struct Place {
    /// Its name on the command line.
    name: &'static str,
    /// How the lines of the reason start.
    reason: &'static [&'static str],
    /// How the last line before the reason starts.
    before: &'static str,
}

/// All places, in the order of the boot.
const PLACES: [Place; 5] = [
    Place {
        name: "early",
        reason: &["ERROR a test has asked for a stop, before the switch of page tables"],
        before: "hyle: untrusted programs ",
    },
    Place {
        name: "switched",
        reason: &["ERROR a test has asked for a stop, after the switch of page tables"],
        before: "hyle: ",
    },
    Place {
        name: "panic",
        reason: &["ERROR kernel panicked at ", "a test has asked for a panic"],
        before: "hyle: ",
    },
    Place {
        name: "fault",
        reason: &["ERROR kernel fault: page fault (14) at "],
        before: "hyle: ",
    },
    Place {
        name: "end",
        reason: &["ERROR a test has asked for a stop, at the end of the boot"],
        before: "hyle: starting the first program",
    },
];

/// What the kernel says if the root program finds no `init`. The first line has more behind it.
const NO_INIT: Place = Place {
    name: "none",
    reason: &[
        "ERROR program stopped: ",
        "ERROR the first program has stopped: the archive has no init",
    ],
    before: "hyle: starting the first program",
};

/// The kernel sleeps after its last line, so the text of the start stays.
const STILL: Place = Place {
    name: "still",
    reason: &[],
    before: "hyle: starting the first program",
};

/// What is on the screen of a computer that has stopped.
struct Seen {
    /// The rows of text, without empty ones at the end.
    rows: Vec<String>,
    /// The size of the screen in pixels.
    size: (usize, usize),
    /// Whether there is anything but white characters on black, and where.
    colours: Result,
}

/// Stops the kernel at each place, once with BIOS and a serial port, and once with UEFI, without
/// a serial port and with the screen of a laptop.
///
/// # Errors
/// Fails if a picture is not as specified.
pub fn test() -> Result<String> {
    let files = qemu::build_files(Image::KTEST, Build::Debug)?;
    let font = Font::of_kernel()?;
    // The user's system. Its kernel does not end QEMU.
    let system = qemu::build_files(Image::System, Build::Release)?.without_init()?;
    let mut cases: Vec<(&Built, &Place)> = PLACES.iter().map(|place| (&files, place)).collect();
    cases.push((&system, &NO_INIT));
    cases.push((&files, &STILL));
    for (files, place) in cases {
        for (firmware, look) in [
            (Firmware::Bios, Look::Usual),
            (Firmware::Uefi, Look::Laptop),
        ] {
            let (seen, serial) = stop(files, place, firmware, look, &font)?;
            let result = if place.name == STILL.name {
                check_start(place, look, &seen, &serial)
            } else {
                check(place, look, &seen, &serial)
            };
            result.map_err(|reason| {
                let screen = seen.rows.join("\n");
                format!(
                    "{}, {look:?}: {reason}. On the screen:\n{screen}",
                    place.name
                )
            })?;
        }
    }
    Ok("5 places, no init, and the text of the start, each with BIOS, and with UEFI as on a laptop".to_owned())
}

/// Turns on a computer and waits until it has stopped. Returns what is on its screen, and what
/// the serial port has printed.
fn stop(
    files: &Built,
    place: &Place,
    firmware: Firmware,
    look: Look,
    font: &Font,
) -> Result<(Seen, String)> {
    let socket = work_dir()?.join("qemu.sock");
    let machine = Machine::start_to_stop(files, place.name, firmware, look, &socket)?;
    let mut control = Control::connect(&socket)?;
    let start = Instant::now();
    loop {
        // A kernel for tests ends QEMU after the picture is complete, so nothing changes any more.
        // The others only halt, and their last row is drawn last.
        let has_stopped = control.has_stopped()?;
        let seen = look_at(&mut control, font)?;
        let last = if place.name == STILL.name {
            STILL.before
        } else {
            LAST
        };
        let is_complete = seen.rows.last().is_some_and(|row| row == last);
        if has_stopped || is_complete {
            return Ok((seen, machine.serial()?));
        }
        if start.elapsed() > LIMIT {
            return Err(format!(
                "{}, {look:?}: still running after {LIMIT:?}. On the screen:\n{}",
                place.name,
                seen.rows.join("\n")
            ));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Takes a picture and reads it.
fn look_at(control: &mut Control, font: &Font) -> Result<Seen> {
    let path: PathBuf = work_dir()?.join("stopped.ppm");
    control.take_picture(&path)?;
    let picture = fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut rows = font.read_picture(&picture)?;
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    let size = Font::size_of(&picture)?;
    // The firmware and the bootloader may use other colours, so this only counts at the end.
    let colours = font.check_white_on_black(&picture);
    Ok(Seen {
        rows,
        size,
        colours,
    })
}

/// Checks the size and the colours of the screen. Returns how many characters a row has.
fn check_screen(look: Look, seen: &Seen) -> Result<usize> {
    if look == Look::Laptop && seen.size != (1920, 1200) {
        return Err(format!("the screen has {:?} pixels", seen.size));
    }
    seen.colours.clone()?;
    Ok(seen.size.0 / CHARACTER.0)
}

/// Compares the text of the start with the specification: all lines, from the top down.
fn check_start(place: &Place, look: Look, seen: &Seen, serial: &str) -> Result {
    let columns = check_screen(look, seen)?;
    let rows: Vec<&str> = seen.rows.iter().map(String::as_str).collect();
    if rows.first() != Some(&FIRST_LINE) || rows.last() != Some(&place.before) {
        return Err("the first or the last line is missing".to_owned());
    }
    check_port(look, serial, columns, &rows)
}

/// Compares the screen with the specification.
fn check(place: &Place, look: Look, seen: &Seen, serial: &str) -> Result {
    let columns = check_screen(look, seen)?;
    let rows: Vec<&str> = seen.rows.iter().map(String::as_str).collect();
    let [TITLE, "", middle @ .., "", LAST] = &rows[..] else {
        return Err("the first or the last rows are wrong".to_owned());
    };
    let heading = middle.iter().position(|row| *row == HEADING);
    let (reason, old) = middle.split_at(heading.ok_or("there are no old lines")?);
    let [reason @ .., ""] = reason else {
        return Err("there is no empty row before the old lines".to_owned());
    };
    let old = &old[1..];

    let starts = |rows: &[&str], start: &str| rows.iter().any(|row| row.starts_with(start));
    let first = reason.first();
    if !first.is_some_and(|row| row.starts_with(place.reason[0])) {
        return Err("the reason does not start as expected".to_owned());
    }
    if let Some(missing) = place.reason.iter().find(|start| !starts(reason, start)) {
        return Err(format!("the reason lacks {missing:?}"));
    }
    if starts(old, "ERROR") {
        return Err("the reason is among the old lines".to_owned());
    }
    if old.first() != Some(&FIRST_LINE) {
        return Err("the old lines do not start with the first one".to_owned());
    }
    let last = old.iter().rfind(|row| row.starts_with("hyle: "));
    if !last.is_some_and(|row| row.starts_with(place.before)) {
        return Err(format!("the last line before is not {:?}", place.before));
    }
    check_port(look, serial, columns, &[old, reason].concat())
}

/// Checks that the serial port has printed what is `shown`, or that there is none.
fn check_port(look: Look, serial: &str, columns: usize, shown: &[&str]) -> Result {
    match look {
        Look::Usual => check_serial(serial, columns, shown),
        Look::Laptop if serial.is_empty() => Ok(()),
        Look::Laptop => Err("there is a serial port".to_owned()),
    }
}

/// Checks that the serial port has printed the same lines as the screen shows. Those of the root
/// program are only there.
fn check_serial(serial: &str, columns: usize, shown: &[&str]) -> Result {
    let start = serial
        .find(FIRST_LINE)
        .ok_or("nothing on the serial port")?;
    let printed: Vec<String> = serial[start..]
        .lines()
        .filter(|line| !line.starts_with("root: ") && !line.starts_with("ERROR root: "))
        .flat_map(|line| rows_of(line, columns))
        .collect();
    if printed == shown {
        Ok(())
    } else {
        Err(format!("the serial port has printed {printed:#?}"))
    }
}

/// Cuts a line into the rows that it takes on a screen with this many columns.
fn rows_of(line: &str, columns: usize) -> Vec<String> {
    let characters: Vec<char> = line.chars().collect();
    if characters.is_empty() {
        return vec![String::new()];
    }
    let rows = characters.chunks(columns);
    rows.map(|row| row.iter().collect::<String>().trim_end().to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a right picture for the last place, and what the serial port prints with it.
    fn example() -> (Seen, String) {
        let place = &PLACES[4];
        let rows = [
            TITLE,
            "",
            place.reason[0],
            "",
            HEADING,
            FIRST_LINE,
            place.before,
            "",
            LAST,
        ];
        let serial = format!(
            "bootloader\n{FIRST_LINE}\n{}\n{}\n",
            place.before, place.reason[0]
        );
        let rows = rows.map(str::to_owned).to_vec();
        let size = (1280, 800);
        let colours = Ok(());
        let seen = Seen {
            rows,
            size,
            colours,
        };
        (seen, serial)
    }

    #[test]
    fn a_right_picture_is_accepted() {
        let (seen, serial) = example();
        check(&PLACES[4], Look::Usual, &seen, &serial).unwrap();
    }

    #[test]
    fn each_missing_row_is_noticed() {
        let (seen, serial) = example();
        for (index, row) in seen.rows.iter().enumerate() {
            let (mut wrong, _) = example();
            wrong.rows.remove(index);
            let result = check(&PLACES[4], Look::Usual, &wrong, &serial);
            assert!(result.is_err(), "{row:?}");
        }
    }

    #[test]
    fn another_place_another_size_and_a_serial_port_are_noticed() {
        let (mut seen, serial) = example();
        assert!(check(&PLACES[0], Look::Usual, &seen, &serial).is_err());
        assert!(check(&PLACES[4], Look::Laptop, &seen, "").is_err());
        seen.size = (1920, 1200);
        check(&PLACES[4], Look::Laptop, &seen, "").unwrap();
        assert!(check(&PLACES[4], Look::Laptop, &seen, &serial).is_err());
    }

    #[test]
    fn a_wrong_colour_is_noticed() {
        let (mut seen, serial) = example();
        seen.colours = Err("red".to_owned());
        assert!(check(&PLACES[4], Look::Usual, &seen, &serial).is_err());
        assert!(check_start(&STILL, Look::Usual, &seen, &serial).is_err());
    }

    #[test]
    fn the_text_of_the_start_must_be_complete() {
        let (mut seen, _) = example();
        let lines = [FIRST_LINE, "hyle: b", STILL.before];
        let serial = lines.join("\n");
        for missing in 0..=3 {
            let rows = lines.iter().enumerate();
            let rows = rows.filter(|(index, _)| *index != missing);
            seen.rows = rows.map(|(_, row)| (*row).to_owned()).collect();
            let result = check_start(&STILL, Look::Usual, &seen, &serial);
            assert_eq!(result.is_ok(), missing == 3, "{missing}");
        }
    }

    #[test]
    fn a_long_line_takes_several_rows() {
        assert_eq!(rows_of("abcde", 2), ["ab", "cd", "e"]);
        assert_eq!(rows_of("", 2), [""]);
    }
}
