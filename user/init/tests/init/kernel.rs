//! What `init` passes on from the kernel: its text to the log, and the ports and numbers for
//! switching off to `power`.
//!
//! The page says that a line with more than 100 characters goes on in a new one. It does not say
//! whether `kernel: ` or `hyle: ` counts. So these tests accept 92 to 100 characters of text in a
//! full line, and nothing else.

use protocol::programs::PowerOff;

use super::*;

/// Sets what the kernel has written. Only this function knows the type that the root program on
/// paper wants.
fn set_kernel_text(world: &World, text: &str) {
    assert!(text.len() <= 2_048, "the kernel remembers no more");
    world.root.server().set_kernel_text(text.as_bytes());
}

/// Starts everything on a computer after this change.
fn started_on(system: Option<&str>, change: impl FnOnce(&World)) -> (World, InitOnPaper) {
    let world = World::new(Some(screen()));
    world.notes.borrow_mut().root = Some(world.root);
    change(&world);
    let mut init = world.init(archive_with("", system));
    init.step();
    world.check(&init);
    (world, init)
}

fn log(world: &World) -> String {
    world.notes.borrow().log.clone()
}

const TEXT: &str = "hyle: kernel 0.1\n\
                    hyle: 16 GiB of RAM\n\
                    ACPI: a table is damaged\n\
                    hyle:without a space\n\
                    a line with hyle: in it\n";

const LINES: &str = "kernel: kernel 0.1\n\
                     kernel: 16 GiB of RAM\n\
                     kernel: ACPI: a table is damaged\n\
                     kernel: hyle:without a space\n\
                     kernel: a line with hyle: in it\n";

#[test]
fn the_lines_of_the_kernel_come_first() {
    let (world, _init) = started_on(None, |world| set_kernel_text(world, TEXT));
    assert_eq!(log(&world), LINES);
    let notes = world.notes.borrow();
    // Only `log` was there.
    assert!(!notes.created.is_empty());
    assert!(notes.created.iter().all(|created| *created == 1));
}

#[test]
fn a_kernel_without_text_leaves_the_log_empty() {
    let (world, _init) = started_on(None, |world| set_kernel_text(world, ""));
    assert_eq!(log(&world), "");
}

/// What `init` has to say itself comes later, also if it knows it before there is a log server.
#[test]
fn messages_of_init_come_after_the_kernel() {
    let world = World::new(None);
    set_kernel_text(&world, TEXT);
    let mut init = world.init(archive_with("", Some("nonsense\n")));
    init.step();
    world.check(&init);
    let log = log(&world);
    let own = log.strip_prefix(LINES).unwrap();
    assert!(own.lines().count() >= 2, "{own}");
    assert!(own.lines().all(|line| line.starts_with("init: ")), "{own}");
}

/// `init` waits for the server, so nothing is lost if that takes longer.
#[test]
fn a_late_log_server_gets_all_lines() {
    let (world, _init) = started_on(None, |world| {
        set_kernel_text(world, TEXT);
        world.notes.borrow_mut().late.insert("log".to_owned(), 30);
    });
    assert_eq!(log(&world), LINES);
    let notes = world.notes.borrow();
    assert!(notes.created.iter().all(|created| *created == 1));
}

#[test]
fn a_new_log_server_gets_the_same_lines_again() {
    let (world, mut init) = started_on(None, |world| set_kernel_text(world, TEXT));
    for _ in 0..3 {
        world.time.set(world.time.get() + 60_000);
        world.notes.borrow_mut().log.clear();
        world.end("log", PANICKED);
        init.step();
        world.check(&init);
        let log = log(&world);
        let own = log.strip_prefix(LINES).unwrap();
        assert_eq!(own, "init: log has ended with 357\n");
    }
    // The end of somebody else changes nothing about the log.
    world.notes.borrow_mut().log.clear();
    world.end("clock", PANICKED);
    world.end("power", PANICKED);
    init.step();
    assert!(!log(&world).contains("kernel: "));
}

#[test]
fn a_log_server_that_crashes_at_first_misses_nothing() {
    let (world, _init) = started_on(None, |world| {
        set_kernel_text(world, TEXT);
        world.notes.borrow_mut().broken.insert("log".to_owned(), 2);
    });
    let log = log(&world);
    assert_eq!(log.matches(LINES).count(), 1, "{log}");
    assert!(log.starts_with(LINES), "{log}");
}

/// Checks that `log` holds this line of the kernel, which has this text behind its beginning.
/// Returns how many lines it takes.
#[track_caller]
fn check_line(log: &str, text: &str) -> usize {
    assert!(log.ends_with('\n'));
    let pieces: Vec<&str> = log
        .lines()
        .map(|line| line.strip_prefix("kernel: ").unwrap())
        .collect();
    assert_eq!(pieces.concat(), text);
    let (last, full) = pieces.split_last().unwrap();
    assert!((1..=100).contains(&last.len()), "{log}");
    for piece in full {
        assert!((92..=100).contains(&piece.len()), "{log}");
        assert_eq!(piece.len(), full[0].len(), "{log}");
    }
    pieces.len()
}

#[test]
fn a_long_line_goes_on_in_a_new_one() {
    let characters = "abcdefghijklmnopqrstuvwxyz0123456789-";
    for length in (85..320).chain([1_000, 2_000, 2_041]) {
        let text: String = characters.chars().cycle().take(length).collect();
        let (world, _init) = started_on(None, |world| {
            set_kernel_text(world, &format!("hyle: {text}\n"));
        });
        let count = check_line(&log(&world), &text);
        // With either way to count.
        assert!((length.div_ceil(100)..=length.div_ceil(92)).contains(&count));
        assert!(length > 92 || count == 1, "{length} characters fit");
    }
}

/// `kernel_text` returns 24 bytes at once, and at most 2,048 in all. No length may lose a byte.
#[test]
fn text_of_any_length_arrives_as_a_whole() {
    for length in (1..=100).chain(2_010..=2_048) {
        let mut text = String::new();
        let mut expected = String::new();
        let mut number = 0;
        while text.len() < length {
            // The last line takes what is left.
            let left = length - text.len();
            let line = format!("line {number}, which is not very long");
            let line = &line[..line.len().min(left - 1)];
            if line.is_empty() {
                break;
            }
            text += &format!("{line}\n");
            expected += &format!("kernel: {line}\n");
            number += 1;
        }
        let (world, _init) = started_on(None, |world| set_kernel_text(world, &text));
        assert_eq!(log(&world), expected, "{length}");
    }
}

/// The numbers of the example on the page of the power server.
const QEMU: PowerOff = PowerOff {
    control_a: 0x604,
    kind_a: 0,
    control_b: 0,
    kind_b: 0,
    command: 0xb2,
    enable: 2,
};

const LARGE: PowerOff = PowerOff {
    control_a: 0x1804,
    kind_a: 7,
    control_b: 0x1904,
    kind_b: 5,
    command: 0xb2,
    enable: 0xf0,
};

/// Returns the ports that a program has got, in order. The first range is from `give_ports`.
fn ports_of(world: &World, name: &str) -> Vec<(u64, u64)> {
    let number = world.running()[name].get();
    let mut found = Vec::new();
    for request in world.requests() {
        match request {
            programs::Request::GivePorts { program, ports } if program == number => {
                assert!(found.is_empty(), "twice");
                found.push((ports.first(), ports.count()));
            }
            programs::Request::GiveMorePorts { program, ports } if program == number => {
                assert!(!found.is_empty(), "these come after the first");
                found.push((ports.first(), ports.count()));
            }
            _ => {}
        }
    }
    found
}

/// Returns the three settings of `power`. One that is missing counts as 0.
#[track_caller]
fn settings_of_power(world: &World) -> [u64; 3] {
    let (words, _) = world.words("power");
    assert_eq!(words[0], "power");
    let names = ["off_a", "off_b", "command"];
    let mut values = [None; 3];
    for word in &words[1..] {
        let (name, value) = word.split_once('=').unwrap();
        let index = names.iter().position(|one| *one == name).unwrap();
        let value: u64 = value.parse().unwrap();
        assert_eq!(values[index].replace(value), None, "{name} twice");
        assert!(word.ends_with(&format!("={value}")), "{word}");
    }
    values.map(Option::unwrap_or_default)
}

#[test]
fn power_gets_the_ports_and_numbers_to_switch_off() {
    let without_command = PowerOff {
        command: 0,
        enable: 0,
        ..LARGE
    };
    let only_a = PowerOff {
        control_b: 0,
        kind_b: 0,
        ..without_command
    };
    let restart = (0xcf9, 1);
    let cases = [
        (None, vec![restart], [0; 3]),
        (
            Some(QEMU),
            vec![restart, (0x604, 2), (0xb2, 1)],
            [1_540, 0, 131_250],
        ),
        (
            Some(LARGE),
            vec![restart, (0x1804, 2), (0x1904, 2), (0xb2, 1)],
            [0x7_1804, 0x5_1904, 0xf0_00b2],
        ),
        (
            Some(without_command),
            vec![restart, (0x1804, 2), (0x1904, 2)],
            [0x7_1804, 0x5_1904, 0],
        ),
        (Some(only_a), vec![restart, (0x1804, 2)], [0x7_1804, 0, 0]),
    ];
    for (power_off, ports, settings) in cases {
        let (world, mut init) = started_on(None, |world| {
            world.root.server().set_power_off(power_off);
        });
        // The next one after a crash needs the same.
        for _ in 0..3 {
            assert_eq!(ports_of(&world, "power"), ports, "{power_off:?}");
            assert_eq!(settings_of_power(&world), settings, "{power_off:?}");
            world.time.set(world.time.get() + 60_000);
            world.end("power", PANICKED);
            init.step();
            world.check(&init);
        }
    }
}

#[test]
fn nobody_else_gets_these_ports() {
    let (world, _init) = started_on(None, |world| {
        world.root.server().set_power_off(Some(LARGE));
    });
    let power = world.running()["power"].get();
    for request in world.requests() {
        if let programs::Request::GiveMorePorts { program, .. } = request {
            assert_eq!(program, power);
        }
    }
    for name in ALL.into_iter().filter(|name| *name != "power") {
        for (first, count) in ports_of(&world, name) {
            for port in [0x1804, 0x1904, 0xb2, 0xcf9] {
                assert!(!(first..first + count).contains(&port), "{name}");
            }
        }
        let words = world.words(name).0;
        assert!(!words.iter().any(|word| word.contains("off_")), "{name}");
    }
}

/// Other ports in `system.conf` replace only the port 0xcf9.
#[test]
fn other_ports_in_the_settings_do_not_change_that() {
    let (world, _init) = started_on(Some("power.ports = 0xcf8-0xcff\n"), |world| {
        world.root.server().set_power_off(Some(QEMU));
    });
    assert_eq!(log(&world), "");
    let ports = ports_of(&world, "power");
    assert_eq!(ports, [(0xcf8, 8), (0x604, 2), (0xb2, 1)]);
    assert_eq!(settings_of_power(&world), [1_540, 0, 131_250]);
}

/// The root program refuses one request, whichever it is. In the end, everybody runs once, and
/// `power` has all ports that its settings name.
#[test]
fn a_refused_request_leaves_nothing_half_done() {
    let start = |refused: Option<usize>| {
        let world = World::new(Some(screen()));
        world.root.server().set_power_off(Some(LARGE));
        let mut init = world.init(archive(""));
        let before = world.root.server().requests().len();
        if let Some(refused) = refused {
            let mut root = world.root.server();
            root.refuse_program_after(ProgramNumber::INIT, refused, Error::OutOfMemory);
        }
        init.step();
        let count = world.root.server().requests().len() - before;
        for _ in 0..2 {
            init.step();
        }
        world.check(&init);
        (world, count)
    };
    let (_, count) = start(None);
    for refused in 0..count {
        let (world, _) = start(Some(refused));
        assert!(world.running().keys().eq(ALL.iter()), "{refused}");
        assert_eq!(world.root.server().created(), 17, "{refused}");
        // The page does not say whether `init` asks for the numbers again if that was refused.
        // But the ports and the settings must fit together.
        let settings = settings_of_power(&world);
        let ports = ports_of(&world, "power");
        match settings[0] {
            0 => assert_eq!(ports.len(), 1, "{refused}"),
            _ => assert_eq!(ports.len(), 4, "{refused}"),
        }
    }
}
