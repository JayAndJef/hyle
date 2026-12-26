//! The table under "Settings of the system", and the checks across several settings.

use super::*;

/// Checks that a file changes nothing but one program.
fn check_one(file: &str, name: &str, change: impl FnOnce(&mut Program<'_>)) {
    let (programs, mistakes) = read_system(file.as_bytes());
    let mut expected = table();
    change(expected.iter_mut().find(|one| one.name == name).unwrap());
    assert_eq!((programs, mistakes), (expected, vec![]), "{file}");
}

/// Checks that a value is wrong.
fn check_wrong(name: &str, values: &[&str]) {
    for value in values {
        let file = format!("{name} = {value}");
        let (programs, mistakes) = read_system(file.as_bytes());
        assert_eq!(programs, table(), "{file}");
        assert_eq!(mistakes, [(1, Reason::WrongValue)], "{file}");
    }
}

fn pages(pages: u64) -> Memory {
    Memory::Pages(pages)
}

fn share(parts: u64, whole: u64) -> Memory {
    Memory::Share(Share::new(parts, whole).unwrap())
}

/// The table that the tests use keeps the rules itself.
#[test]
fn nothing_changes_without_a_file() {
    assert_eq!(read_system(b""), (table(), vec![]));
    assert_eq!(table().map(|program| program.name), NAMES);
    // Shares that are together exactly 1 are right: files 2/6, and four shells 1/6.
    let file = "files.memory = 2/6\nshell.memory = 1/6";
    assert_eq!(read_system(file.as_bytes()), (table(), vec![]));
}

/// The last column of the table on the page.
#[test]
fn the_examples_of_the_table() {
    // It is what is built in, so something else stands before it.
    check_one(
        "files.priority = 51\nfiles.priority = 52",
        "files",
        |files| files.priority = 52,
    );
    check_one("shell.memory = 7\nshell.memory = 1/6", "shell", |shell| {
        shell.memory = share(1, 6)
    });
    check_one("shell.time = 7\nshell.time = 117", "shell", |shell| {
        shell.time = Some(117);
    });
    check_one(
        "keyboard.ports = 0-1\nkeyboard.ports = 0x60-0x64",
        "keyboard",
        |keyboard| keyboard.ports = Ports::new(0x60, 0x64),
    );
    check_one(
        "clock.interrupts = 8\nclock.interrupts = 176",
        "clock",
        |clock| clock.interrupts = Interrupts::new([176]).unwrap(),
    );
    check_one(
        "usb.interrupts = 8-9\nusb.interrupts = 129-136",
        "usb",
        |usb| usb.interrupts = Interrupts::range(129, 136).unwrap(),
    );
}

#[test]
fn every_program_has_all_settings() {
    for name in NAMES {
        check_one(&format!("{name}.memory = 77"), name, |one| {
            one.memory = pages(77);
        });
        // As much as the smallest one that is built in. `power` has nothing, so it needs room.
        let time = if name == "power" {
            "log.time = 20\n"
        } else {
            ""
        };
        let (programs, mistakes) = read_system(format!("{time}{name}.time = 10").as_bytes());
        assert_eq!(program(&programs, name).time, Some(10));
        assert_eq!(mistakes, []);
        check_one(&format!("{name}.ports = 1-2"), name, |one| {
            one.ports = Ports::new(1, 2);
        });
        let (text, interrupts) = if name == "usb" {
            ("5-6", Interrupts::range(5, 6))
        } else {
            ("5 6", Interrupts::new([5, 6]))
        };
        check_one(&format!("{name}.interrupts = {text}"), name, |one| {
            one.interrupts = interrupts.unwrap();
        });
        let priority = program(&table(), name).priority;
        check_one(&format!("{name}.priority = {priority}"), name, |_| {});
    }
}

#[test]
fn nobody_knows_other_names() {
    for name in [
        "keyboard",
        "priority",
        ".priority",
        "files.",
        "files",
        "files.prio",
        "files.priority.1",
        "init.priority",
        // `terminal` and `shell` mean all four, and there is no name for one of them.
        "shell/1.priority",
        "terminal/4.memory",
    ] {
        let file = format!("{name} = 50");
        let (programs, mistakes) = read_system(file.as_bytes());
        assert_eq!(programs, table());
        assert_eq!(mistakes, [(1, Reason::UnknownName)], "{name}");
    }
}

#[test]
fn numbers_are_decimal_or_start_with_0x() {
    for (text, number) in [
        ("50", 50),
        ("0x32", 0x32),
        ("0xfF", 0xff),
        ("007", 7),
        ("0x007", 7),
        ("18446744073709551615", u64::MAX),
        ("0xffffffffffffffff", u64::MAX),
    ] {
        check_one(&format!("log.memory = {text}"), "log", |log| {
            log.memory = pages(number);
        });
    }
    let wrong = [
        "",
        "+5",
        "-5",
        "0x",
        "0x+5",
        "0X5",
        "5x",
        "ff",
        "0b1",
        "1_000",
        "1,000",
        "1.5",
        "5 5",
        "٥",
        "18446744073709551616",
        "0x10000000000000000",
    ];
    check_wrong("log.memory", &wrong);
    check_wrong("log.priority", &wrong);
}

#[test]
fn priority() {
    for priority in [21, 39, 49] {
        check_one(&format!("shell.priority = {priority}"), "shell", |shell| {
            shell.priority = priority;
        });
    }
    check_one("log.priority = 61", "log", |log| log.priority = 61);
    check_wrong("log.priority", &["0", "62", "63", "0xff", "1/2"]);
    // Tools have 20, and the shell starts them.
    check_wrong("shell.priority", &["0", "1", "20", "62"]);
    check_one("pipes.priority = 41", "pipes", |pipes| pipes.priority = 41);
}

#[test]
fn memory() {
    check_one("shell.memory = 1/7", "shell", |shell| {
        shell.memory = share(1, 7);
    });
    check_one("files.memory = 0x1/0x10", "files", |files| {
        files.memory = share(1, 16);
    });
    check_wrong(
        "files.memory",
        &[
            "0", "0/6", "1/0", "0/0", "7/6", "/6", "1/", "/", "1/2/3", "1 / 6", "-1/6", "50%",
        ],
    );
    assert_eq!(Share::new(1, 3).unwrap().of(100), 33);
    assert_eq!(Share::new(1, 1).unwrap().of(u64::MAX), u64::MAX);
    let most = Share::new(u64::MAX, u64::MAX).unwrap();
    assert_eq!(most.of(u64::MAX), u64::MAX);
}

#[test]
fn ports() {
    for (text, first, count) in [
        ("0-0", 0, 1),
        ("0xcf9-0xcf9", 0xcf9, 1),
        ("96-0x64", 0x60, 5),
        ("0-65535", 0, 65_536),
    ] {
        let (programs, mistakes) = read_system(format!("power.ports = {text}").as_bytes());
        let ports = program(&programs, "power").ports.unwrap();
        assert_eq!((ports.first(), ports.count()), (first, count));
        assert_eq!(mistakes, []);
    }
    check_wrong(
        "power.ports",
        &[
            "", "5", "-", "5-", "-5", "6-5", "0-65536", "5 - 6", "5-6-7", "5 6", "0x5-x6",
        ],
    );
}

#[test]
fn interrupts() {
    for (text, numbers) in [
        ("0", &[0][..]),
        ("176", &[176]),
        ("1 12", &[1, 12]),
        ("0x4   3 2 0x1", &[4, 3, 2, 1]),
    ] {
        let (programs, mistakes) = read_system(format!("clock.interrupts = {text}").as_bytes());
        let found: Vec<_> = program(&programs, "clock").interrupts.numbers().collect();
        assert_eq!((&*found, mistakes), (numbers, vec![]), "{text}");
    }
    // The root program knows no interrupt above 176, and refuses to give one twice.
    check_wrong(
        "clock.interrupts",
        &[
            "",
            "\"  \"",
            "177",
            "1 2 3 4 5",
            "1,2",
            "1 1",
            "1 x",
            "x 1",
            "1 -2",
            // Only `usb` has a range.
            "1-2",
            "none",
        ],
    );
}

#[test]
fn a_range_of_interrupts() {
    for (text, numbers) in [
        ("129-136", 129..137),
        ("0-0", 0..1),
        ("0x81-130", 129..131),
        ("169-176", 169..177),
        ("none", 0..0),
    ] {
        let (programs, mistakes) = read_system(format!("usb.interrupts = {text}").as_bytes());
        let found = program(&programs, "usb").interrupts;
        assert!(found.numbers().eq(numbers), "{text}: {found:?}");
        assert_eq!(mistakes, []);
    }
    check_wrong(
        "usb.interrupts",
        &[
            "",
            "129",
            "129 130",
            "129-",
            "-136",
            "130-129",
            // Nine of them.
            "129-137",
            "0-18446744073709551615",
            // There is no interrupt 177.
            "170-177",
            "177-177",
            "129-130-131",
            "129 - 130",
            "None",
            "no",
            "none-none",
        ],
    );
}

#[test]
fn if_the_shares_are_too_many_none_counts() {
    let too_many = |line| (line, Reason::TooManyShares);
    // 2/6 + 4 × 1/5.
    let (programs, mistakes) = read_system(b"shell.memory = 1/5");
    assert_eq!((programs, mistakes), (table(), vec![too_many(1)]));
    // `terminal` is smaller now, and that alone would fit. Numbers of Pages still count.
    let file = b"files.memory = 1/10\nshell.memory = 1/4\nlog.memory = 600\nfiles.priority = 51";
    let (programs, mistakes) = read_system(file);
    let mut expected = table();
    expected[0].memory = pages(600);
    expected[6].priority = 51;
    assert_eq!(
        (programs, mistakes),
        (expected, vec![too_many(1), too_many(2)])
    );
    // A share for a program that has Pages counts together with those that are built in.
    let (programs, mistakes) = read_system(b"pipes.memory = 1/1000000");
    assert_eq!((programs, mistakes), (table(), vec![too_many(1)]));
    // The line that counts is the last one, and the one before it does not come back.
    let (programs, mistakes) = read_system(b"files.memory = 1/6\nfiles.memory = 3/6");
    assert_eq!((programs, mistakes), (table(), vec![too_many(2)]));
}

#[test]
fn time() {
    check_one("shell.time = 1", "shell", |shell| shell.time = Some(1));
    check_one("shell.time = 0x75", "shell", |shell| shell.time = Some(117));
    check_wrong("log.time", &["", "0", "1001", "-1", "1/2", "12.5", "5 %"]);
    // Up to 8 drivers share it, and each of them needs something.
    check_one("usb.time = 8", "usb", |usb| usb.time = Some(8));
    check_wrong("usb.time", &["0", "1", "7", "1001"]);
    // 1,000 is a right value, but never fits, because the others have something too.
    let (programs, mistakes) = read_system(b"log.time = 1000");
    assert_eq!(
        (programs, mistakes),
        (table(), vec![(1, Reason::TooMuchTime)])
    );
}

/// What is built in is exactly as much as there is.
#[test]
fn if_the_time_is_too_much_no_amount_counts() {
    let too_much = |line| (line, Reason::TooMuchTime);
    for file in [
        "power.time = 1",
        "log.time = 31",
        "shell.time = 118",
        "terminal.time = 26",
    ] {
        let (programs, mistakes) = read_system(file.as_bytes());
        assert_eq!((programs, mistakes), (table(), vec![too_much(1)]), "{file}");
    }
    // Each of the four counts.
    for (file, fits) in [
        ("shell.time = 116\npower.time = 4", true),
        ("shell.time = 116\npower.time = 5", false),
        ("terminal.time = 26\nfiles.time = 66", true),
        ("terminal.time = 26\nfiles.time = 67", false),
    ] {
        let expected = [too_much(1), too_much(2)];
        let expected = if fits { vec![] } else { expected.to_vec() };
        // The list has another order than the file.
        let mut mistakes = read_system(file.as_bytes()).1;
        mistakes.sort_unstable_by_key(|(line, _)| *line);
        assert_eq!(mistakes, expected, "{file}");
    }
    // `log` alone would fit. All that is no amount of time still counts.
    let file = b"log.time = 5\nlog.memory = 600\nfiles.time = 900\nfiles.priority = 51";
    let (programs, mistakes) = read_system(file);
    let mut expected = table();
    expected[0].memory = pages(600);
    expected[6].priority = 51;
    assert_eq!(
        (programs, mistakes),
        (expected, vec![too_much(1), too_much(3)])
    );
}

#[test]
fn shares_can_be_exactly_1() {
    for file in [
        "files.memory = 1/7\nshell.memory = 3/14",
        "files.memory = 9\nshell.memory = 1/4",
        "shell.memory = 9\nfiles.memory = 1/3\npipes.memory = 1/3\nlog.memory = 1/3",
        "shell.memory = 9\nfiles.memory = 1/1",
        "shell.memory = 9\nfiles.memory = 18446744073709551615/18446744073709551615",
    ] {
        assert_eq!(read_system(file.as_bytes()).1, [], "{file}");
    }
    // One part in 10^18 too many.
    let file = "shell.memory = 9\nfiles.memory = 1/2\n\
                pipes.memory = 500000000000000001/1000000000000000000";
    let lines: Vec<_> = read_system(file.as_bytes()).1;
    assert_eq!(lines, [2, 3].map(|line| (line, Reason::TooManyShares)));
    // Nobody can calculate this with 128 bits, so it counts as too many.
    let file = "shell.memory = 1/18446744073709551557\nfiles.memory = 1/18446744073709551533\n\
                pipes.memory = 1/18446744073709551521";
    let lines: Vec<_> = read_system(file.as_bytes()).1;
    let expected = [2, 3, 1].map(|line| (line, Reason::TooManyShares));
    assert_eq!(lines, expected);
}

#[test]
fn a_priority_that_breaks_the_order_does_not_count() {
    let wrong = |line| (line, Reason::WrongOrder);
    // Not lower than one server, or not higher than one client. Equal is wrong too.
    for file in [
        "files.priority = 54",
        "files.priority = 60",
        "files.priority = 40",
        "log.priority = 57",
        "terminal.priority = 40",
        "terminal.priority = 54",
        "shell.priority = 50",
        "disk.priority = 56",
        // Its servers are `keyboard` and `clock`, with 56.
        "usb.priority = 56",
        // These two have `stick` as a server, with 55.
        "usb.priority = 55",
        "files.priority = 55",
        // Its server `clock` has 56, and its client `usb` 54.
        "stick.priority = 56",
        "stick.priority = 54",
    ] {
        let (programs, mistakes) = read_system(file.as_bytes());
        assert_eq!((programs, mistakes), (table(), vec![wrong(1)]), "{file}");
    }
    // Two that do not use each other may have the same.
    check_one("files.priority = 51", "files", |files| files.priority = 51);
}

/// What was wrong with one server can be right with another file.
#[test]
fn all_priorities_count_together() {
    let file = b"terminal.priority = 57\nscreen.priority = 58\nkeyboard.priority = 59\n\
                 log.priority = 60";
    let (programs, mistakes) = read_system(file);
    assert_eq!(mistakes, []);
    let priorities = ["terminal", "screen", "keyboard", "log"];
    let priorities = priorities.map(|name| program(&programs, name).priority);
    assert_eq!(priorities, [57, 58, 59, 60]);
}

#[test]
fn a_wrong_order_leaves_other_priorities_alone() {
    let wrong = |line| (line, Reason::WrongOrder);
    // `log` is too low for everybody. The others are right without it.
    let (programs, mistakes) = read_system(b"shell.priority = 30\nlog.priority = 35");
    let mut expected = table();
    expected[12].priority = 30;
    assert_eq!((programs, mistakes), (expected, vec![wrong(2)]));
    // If two of the file do not fit together, both do not count.
    let (programs, mistakes) = read_system(b"files.priority = 45\nshell.priority = 45");
    assert_eq!((programs, mistakes), (table(), vec![wrong(1), wrong(2)]));
    // `keyboard` goes first, because it is above `log`. `screen` was right only with it.
    let (programs, mistakes) = read_system(b"screen.priority = 57\nkeyboard.priority = 59");
    assert_eq!((programs, mistakes), (table(), vec![wrong(2), wrong(1)]));
}
