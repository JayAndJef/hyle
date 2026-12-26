//! `stick`, the server between the drivers for USB and `files`. The rules check at each moment who
//! may run and what it has got.

use protocol::programs::Request;

use crate::computer::{CRASHES, Device, Setup, Started, exits};

/// The priority with which a program was created.
fn priority(started: &Started, name: &str) -> u64 {
    let program = started.number(name).get();
    let root = started.computer.root.server();
    let mut last = None;
    for (_, request) in root.requests() {
        let runtime::either::Either::Second(request) = request else {
            continue;
        };
        match request {
            Request::Create { priority, .. } => last = Some(priority.get()),
            Request::Begin { program: other, .. } if *other == program => return last.unwrap(),
            _ => {}
        }
    }
    panic!("{name} has never begun");
}

fn time(started: &Started, name: &str) -> u64 {
    let program = started.number(name);
    started.computer.root.server().time(program).unwrap().get()
}

/// The table of the page: `stick` has 55, so it runs before the drivers with 54, and those before
/// `files` with 52.
#[test]
fn its_place_in_the_table() {
    let started = Setup::good(2).start();
    let names = ["stick", "usb/1", "usb/2", "files"];
    assert_eq!(names.map(|name| priority(&started, name)), [55, 54, 54, 52]);
    assert_eq!(time(&started, "stick"), 12);
}

/// The shells have what the drivers and `stick` do not need: four times 125 is as much as 20, 12 and
/// four times 117.
#[test]
fn the_shares_fit_together() {
    for (count, stick, shell) in [(0, 0, 125), (1, 12, 117), (8, 12, 117)] {
        let started = Setup::good(count).start();
        let usb: u64 = (1..=count)
            .map(|n| time(&started, &format!("usb/{n}")))
            .sum();
        assert!(usb <= 20);
        assert_eq!(started.runs("stick"), stick > 0);
        assert_eq!(time(&started, "shell/1"), shell);
    }
}

/// `stick` has settings like the others. "A program must have a lower priority than each server that
/// it uses. […] A priority that breaks this order does not count": `usb` uses `stick`, and that uses
/// `clock`.
#[test]
fn its_settings() {
    for (conf, time_of_it, expected) in [
        ("stick.time = 5", 5, 55),
        ("stick.priority = 54", 12, 55),
        ("stick.priority = 30", 12, 55),
        ("stick.priority = 56", 12, 55),
        (
            "usb.priority = 53\nstick.priority = 54\nstick.time = 11",
            11,
            54,
        ),
        // One thousandth too much, so no amount counts.
        ("stick.time = 13", 12, 55),
    ] {
        let started = Setup::good(1).conf(conf).start();
        assert_eq!(time(&started, "stick"), time_of_it, "{conf}");
        assert_eq!(priority(&started, "stick"), expected, "{conf}");
        assert_eq!(time(&started, "shell/1"), 117, "{conf}");
    }
}

/// "`stick` | Nobody. `usb` and `files` connect again".
#[test]
fn nobody_ends_with_it() {
    let others = [
        "usb/1",
        "usb/2",
        "disk",
        "pci",
        "files",
        "keyboard",
        "screen",
        "log",
        "clock",
        "power",
        "pipes",
        "terminal/1",
        "shell/1",
        "shell/4",
    ];
    for code in [0, 1, 101, u64::MAX] {
        let mut started = Setup::good(2).start();
        let before = others.map(|name| started.number(name));
        for _ in 0..7 {
            let old = started.number("stick");
            let story = started.story().len();
            started.end("stick", code);
            assert_ne!(started.number("stick"), old);
            assert_eq!(others.map(|name| started.number(name)), before, "{code}");
            assert_eq!(started.story_since(story), Vec::<String>::new(), "no reset");
            assert_eq!(time(&started, "stick"), 12);
        }
        assert!(started.log().contains("stick"), "{}", started.report());
    }
}

/// The other way round, nobody takes `stick` along: it is in no line of the table but its own.
#[test]
fn it_ends_with_nobody() {
    let mut started = Setup::good(2).start();
    let before = started.number("stick");
    for who in [
        "usb/1",
        "usb/2",
        "pci",
        "disk",
        "files",
        "keyboard",
        "screen",
        "log",
        "clock",
        "power",
        "pipes",
        "terminal/2",
        "shell/3",
    ] {
        started.end(who, 101);
        assert_eq!(started.number("stick"), before, "{who}");
    }
}

/// "If a program crashes 5 times within one minute, `init` leaves it and all that depends on it
/// stopped, and writes that to the log." Nobody depends on `stick`.
#[test]
fn too_many_crashes() {
    let mut started = Setup::good(2).start();
    started.pass(60_000);
    let others = ["usb/1", "usb/2", "disk", "files", "shell/1"];
    let before = others.map(|name| started.number(name));
    for _ in 0..4 {
        assert!(started.computer.end_name("stick", 101));
        started.go_on();
        assert!(started.runs("stick"));
    }
    let lines = started.log().lines().count();
    assert!(started.computer.end_name("stick", 101));
    // The rules want it to run, so this goes on without them.
    started.go_on_without_rules();
    assert!(!started.runs("stick"), "{}", started.report());
    assert!(started.log().lines().count() > lines);
    assert_eq!(others.map(|name| started.number(name)), before);
    assert_eq!(
        time(&started, "shell/1"),
        117,
        "a share does not change later"
    );
    started.computer.end_name("usb/1", 101);
    started.go_on_without_rules();
    assert!(started.runs("usb/1") && !started.runs("stick"));
}

/// Controllers that are there, but do not work, are used all the same: whether there is a `stick`
/// does not depend on what happens later.
#[test]
fn controllers_that_do_not_work() {
    let useless = Device::good().serves(&[exits(2)]);
    let broken = Device::good().serves(&[CRASHES]).resets(&[exits(1)]);
    for device in [useless, broken] {
        let mut started = Setup::new(&[device.clone(), device]).start();
        assert!(!started.runs("usb/1") && !started.runs("usb/2"));
        assert!(started.runs("stick"), "{}", started.report());
        assert_eq!(time(&started, "shell/1"), 117);
        started.end("stick", 101);
        assert!(started.runs("stick"));
    }
}

/// It ends at each moment of the start, alone and together with others. The rules check everything.
#[test]
fn it_ends_at_each_moment_of_the_start() {
    let whole = Setup::good(1).start();
    let moments = whole.computer.notes.borrow().moments;
    drop(whole);
    for moment in 0..moments {
        for other in [None, Some("pci"), Some("usb/1"), Some("files")] {
            let mut setup = Setup::good(1).fault(moment, "stick", 101);
            if let Some(other) = other {
                setup = setup.fault(moment, other, 101);
            }
            let started = setup.start();
            assert!(
                started.runs("stick") && started.runs("shell/4"),
                "{}",
                started.report()
            );
        }
    }
}

/// "`init` starts them after the driver of the disk, and before `files`", and nobody waits: a
/// computer with `stick` starts as fast as one without.
#[test]
fn the_order_at_the_start() {
    let started = Setup::good(2).start();
    let begins = ["disk", "stick", "usb/1", "usb/2", "files"].map(|name| {
        let program = started.number(name).get();
        let is_own = |request: &Request| {
            matches!(request, Request::Begin { program: other, .. } if *other == program)
        };
        started.requests(is_own)[0]
    });
    let [disk, stick, first, second, files] = begins;
    assert!(disk < stick && disk < first && first < second, "{begins:?}");
    assert!(stick < files && second < files, "{begins:?}");
    let without = Setup::good(0).start();
    assert_eq!(started.computer.now(), without.computer.now());
}
