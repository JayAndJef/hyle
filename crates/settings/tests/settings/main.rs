//! Tests of the settings, written from `docs/spec/settings.md`.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod format;
mod network;
mod partition;
mod random;
mod system;
mod user;

use settings::{Interrupts, MAX_TIME, Memory, Mistake, Ports, Program, Reason, Share, User};

/// Reads settings of the user, and returns the lines of the mistakes with their reasons.
fn read_user(file: &[u8]) -> (User<'_>, Vec<(u32, Reason)>) {
    let mut mistakes = Vec::new();
    let user = settings::user(file, |mistake| mistakes.push(numbered(mistake)));
    (user, mistakes)
}

/// Reads settings of the system, with the table of `docs/spec/init.md`.
fn read_system(file: &[u8]) -> ([Program<'static>; 13], Vec<(u32, Reason)>) {
    let mut mistakes = Vec::new();
    let programs = settings::system(file, &table(), |mistake| mistakes.push(numbered(mistake)));
    (programs, mistakes)
}

/// Returns 0 as the line if the whole file is wrong.
fn numbered(mistake: Mistake) -> (u32, Reason) {
    assert_ne!(mistake.line, Some(0), "the first line is 1");
    (mistake.line.unwrap_or(0), mistake.reason)
}

/// The names of the table, in its order.
const NAMES: [&str; 13] = [
    "log", "clock", "pci", "disk", "stick", "usb", "files", "pipes", "power", "keyboard", "screen",
    "terminal", "shell",
];

/// The table of `docs/spec/init.md`. Its shares are those of today's `init`.
fn table() -> [Program<'static>; 13] {
    let ports = |first, last| Some(Ports::new(first, last).unwrap());
    let interrupts = |number| Interrupts::new([number]).unwrap();
    let share = |parts| Memory::Share(Share::new(parts, 6).unwrap());
    let server = |name, priority, time, uses| Program {
        name,
        count: 1,
        uses,
        priority,
        lowest_priority: 1,
        memory: Memory::Pages(500),
        time: Some(time),
        lowest_time: 1,
        ports: None,
        interrupts: Interrupts::default(),
    };
    [
        Program {
            ports: ports(0x3f8, 0x3ff),
            ..server("log", 58, 30, &[])
        },
        Program {
            ports: ports(0x70, 0x71),
            interrupts: interrupts(176),
            ..server("clock", 56, 30, &["log"])
        },
        server("pci", 57, 10, &["log"]),
        Program {
            interrupts: interrupts(128),
            ..server("disk", 54, 60, &["log", "clock", "pci"])
        },
        Program {
            memory: Memory::Pages(1_200),
            ..server("stick", 55, 12, &["log", "clock"])
        },
        Program {
            memory: Memory::Pages(1_600),
            lowest_time: 8,
            interrupts: Interrupts::range(129, 136).unwrap(),
            ..server("usb", 54, 20, &["log", "clock", "pci", "keyboard", "stick"])
        },
        Program {
            memory: share(2),
            ..server("files", 52, 70, &["log", "clock", "disk", "stick"])
        },
        server("pipes", 51, 20, &["log"]),
        Program {
            time: None,
            ports: ports(0xcf9, 0xcf9),
            ..server("power", 53, 0, &["log"])
        },
        Program {
            ports: ports(0x60, 0x64),
            interrupts: interrupts(1),
            ..server("keyboard", 56, 40, &["log"])
        },
        server("screen", 54, 60, &["log", "keyboard"]),
        Program {
            count: 4,
            ..server("terminal", 50, 25, &["log", "screen"])
        },
        Program {
            count: 4,
            lowest_priority: 21,
            memory: share(1),
            ..server(
                "shell",
                40,
                117,
                &["log", "files", "clock", "pipes", "power", "terminal"],
            )
        },
    ]
}

/// Returns a program of a table.
fn program<'a>(programs: &[Program<'a>], name: &str) -> Program<'a> {
    *programs.iter().find(|one| one.name == name).unwrap()
}
