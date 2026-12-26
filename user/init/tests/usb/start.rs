//! Which controllers are used, and what each driver gets.

use protocol::memory::Limit;
use protocol::pci::{self, Place};
use protocol::programs::Request;

use crate::computer::{CRASHES, Device, HANGS, Setup, Started, XHCI, place_of};

/// The names of the drivers that run.
fn drivers(started: &Started) -> Vec<String> {
    let running = started.computer.running();
    let names = running.keys().filter(|name| name.starts_with("usb"));
    names.cloned().collect()
}

/// The names `usb/1` to `usb/…`.
fn names(count: usize) -> Vec<String> {
    (1..=count).map(|number| format!("usb/{number}")).collect()
}

/// The share of the processor's time that a program has got, in thousandths.
fn time(started: &Started, name: &str) -> u64 {
    let program = started.number(name);
    let root = started.computer.root.server();
    root.time(program).unwrap().get()
}

/// How many Pages a driver has got.
fn memory(started: &Started, name: &str) -> u64 {
    let program = started.number(name);
    let root = started.computer.root.server();
    let mut limits = Vec::new();
    let mut owner = None;
    // The answers are not in the list. But `init` hands the device over before it creates the
    // next program, so the last limit before that is the right one.
    for (_, request) in root.requests() {
        let runtime::either::Either::Second(request) = request else {
            continue;
        };
        match request {
            Request::Create { limit, .. } => limits.push(*limit),
            Request::Begin { program: other, .. } if *other == program.get() => {
                owner = limits.last().copied();
            }
            _ => {}
        }
    }
    owner.map(Limit::get).unwrap()
}

/// What the log says about USB.
fn lines(started: &Started) -> Vec<String> {
    let log = started.log();
    let lines = log
        .lines()
        .filter(|line| line.to_lowercase().contains("usb"));
    lines.map(str::to_owned).collect()
}

/// "It uses the first ones in the order of their places, as many as `usb.interrupts` has numbers.
/// That is 8 if nothing is set, and never more."
#[test]
fn up_to_ten_controllers() {
    for count in 0..=10 {
        for is_limited in [false, true] {
            let started = Setup::good(count).limited(is_limited).start();
            assert_eq!(drivers(&started), names(count.min(8)), "{count}");
        }
    }
}

/// "The log says if there are others."
#[test]
fn the_log_says_if_there_are_others() {
    // On a computer with an IOMMU, there is no other line about a driver.
    let quiet = Setup::good(8).limited(true).start();
    let without = lines(&quiet).len();
    for count in [9, 10] {
        let started = Setup::good(count).limited(true).start();
        assert!(lines(&started).len() > without, "{}", started.report());
    }
    let started = Setup::good(3).limited(true).interrupts(2, 129).start();
    assert!(lines(&started).len() > without, "{}", started.report());
}

/// "Each driver gets the same part of `usb.time` […], rounded down", which is 20 together. And:
/// "If Hyle uses no USB controller, there is neither `usb` nor `stick`, and the four shells share
/// their part, […] so each one has 125."
#[test]
fn everybody_gets_a_share_of_the_time() {
    for count in 0..=9_usize {
        let started = Setup::good(count).start();
        for name in drivers(&started) {
            let share = 20 / u64::try_from(count.min(8)).unwrap();
            assert_eq!(time(&started, &name), share, "{count}");
        }
        for number in 1..=4 {
            let expected = if count == 0 { 125 } else { 117 };
            let shell = format!("shell/{number}");
            assert_eq!(time(&started, &shell), expected, "{count}");
        }
        assert_eq!(started.runs("stick"), count > 0);
        if count > 0 {
            assert_eq!(time(&started, "stick"), 12);
        }
        assert_eq!(time(&started, "disk"), 60);
        assert_eq!(time(&started, "keyboard"), 30);
    }
}

/// `usb.time` "is at least 8", so that each of 8 drivers gets something.
#[test]
fn another_share_of_the_time() {
    for (conf, count, share) in [
        ("usb.time = 8", 8, 1),
        ("usb.time = 8", 3, 2),
        ("usb.time = 19", 2, 9),
        // This makes no sense, so the 20 count.
        ("usb.time = 7", 2, 10),
        ("usb.time = 0", 1, 20),
        // More than 920 together, so no amount of the file counts.
        ("usb.time = 21", 1, 20),
        ("usb.time = 60\nshell.time = 107", 3, 20),
    ] {
        let started = Setup::good(count).conf(conf).start();
        for name in names(count) {
            assert_eq!(time(&started, &name), share, "{conf}, {count}");
        }
    }
}

/// "Each driver gets the same part […] of `usb.memory`, rounded down, and at most 400 Pages."
#[test]
fn everybody_gets_a_share_of_the_memory() {
    for (pages, count, share) in [
        (1_000, 1, 400),
        (1_000, 2, 400),
        (1_000, 3, 333),
        (1_201, 3, 400),
        (1_199, 3, 399),
        (2_000, 8, 250),
        (2_000, 7, 285),
        (300, 1, 300),
    ] {
        let conf = format!("usb.memory = {pages}");
        let started = Setup::good(count).conf(&conf).start();
        for name in names(count) {
            assert_eq!(memory(&started, &name), share, "{pages}, {count}");
        }
    }
    // Whatever is built in, all have the same, and never more than that.
    for count in 1..=8 {
        let started = Setup::good(count).start();
        let first = memory(&started, "usb/1");
        assert!(first <= 400, "{first}");
        for name in names(count) {
            assert_eq!(memory(&started, &name), first);
        }
    }
}

/// The next driver after a crash, and the one that only resets, get the same as the first one.
#[test]
fn the_shares_stay_the_same_after_a_crash() {
    let mut started = Setup::good(3).conf("usb.memory = 1000").start();
    for _ in 0..3 {
        started.end("usb/2", 101);
        for name in names(3) {
            assert_eq!(memory(&started, &name), 333);
            assert_eq!(time(&started, &name), 6);
        }
        assert_eq!(time(&started, "shell/1"), 117);
    }
}

/// "First and last interrupt, at most 8. Each USB controller gets one of them, so this also says
/// how many are used."
#[test]
fn ranges_of_interrupts() {
    for (count, first) in [
        (1, 129),
        (2, 140),
        (3, 168),
        (8, 168),
        (5, 175 - 4),
        (1, 175),
    ] {
        for controllers in [1, 2, 6, 9] {
            // The rules check who has which one.
            let started = Setup::good(controllers).interrupts(count, first).start();
            let used = controllers.min(count);
            assert_eq!(drivers(&started), names(used), "{first}, {count}");
        }
    }
    // Numbers can start with `0x`.
    let mut setup = Setup::good(3).conf("usb.interrupts = 0x90-0x91");
    setup.interrupts = (2, 0x90);
    assert_eq!(drivers(&setup.start()), names(2));
}

/// "A value that makes no sense: […] the value that is built in counts then", and the log says
/// so.
#[test]
fn ranges_that_make_no_sense() {
    for value in [
        "129-137",
        "130-129",
        "129-",
        "-129",
        "x",
        "",
        "129-130-131",
        "None",
    ] {
        let conf = format!("usb.interrupts = {value}");
        let started = Setup::good(3).conf(&conf).start();
        assert_eq!(drivers(&started), names(3), "{value}");
        let log = started.log();
        assert!(log.contains("system.conf, line 1"), "{value}: {log}");
    }
}

/// "`none` means that Hyle leaves all of them to the firmware, which can then go on imitating a
/// PS/2 keyboard." The rules check that `init` hands none of them over.
#[test]
fn no_interrupts() {
    for count in [0, 1, 8, 10] {
        let mut started = Setup::good(count).interrupts(0, 129).start();
        assert_eq!(drivers(&started), names(0));
        assert_eq!(time(&started, "shell/1"), 125);
        assert!(!started.runs("stick"));
        started.end("pci", 101);
        assert_eq!(drivers(&started), names(0));
        assert!(!started.runs("stick"));
    }
}

/// "`init` asks `pci` for every device of the class `0x0c_0330`." The older kinds have other
/// classes, and so has the part of a controller that acts as a device.
#[test]
fn other_devices_are_left_alone() {
    let mut setup = Setup::good(2);
    let classes = [
        0x0c_0300, 0x0c_0310, 0x0c_0320, 0x0c_0340, 0x0c_03fe, 0x0c_0000, 0x03_0000,
    ];
    setup.others = (0..)
        .zip(classes)
        .map(|(number, class)| pci::Device {
            // Before, between and behind the controllers.
            place: Place(number * 0x58 + 1),
            maker: 0x8086,
            model: 0x1e26,
            class,
        })
        .collect();
    let others: Vec<_> = setup.others.iter().map(|device| device.place).collect();
    assert!(others.iter().any(|place| *place < place_of(1)));
    assert!(others.iter().any(|place| *place > place_of(2)));
    let started = setup.start();
    assert_eq!(drivers(&started), names(2));
    assert_eq!(XHCI, 0x0c_0330);
    let story = started.story();
    assert_eq!(
        story
            .iter()
            .filter(|line| line.starts_with("serve"))
            .count(),
        3
    );
}

/// "Without a screen, `init` […] starts neither `keyboard`, `stick`, `usb` nor `screen`, terminals or
/// shells."
#[test]
fn a_computer_without_a_screen() {
    let mut setup = Setup::good(3);
    setup.has_screen = false;
    let mut started = setup.start();
    assert_eq!(drivers(&started), names(0));
    assert!(!started.runs("keyboard") && started.runs("files"));
    started.end("pci", 101);
    assert_eq!(drivers(&started), names(0));
    assert!(started.runs("disk"));
}

/// Without the area with the settings, `init` starts no driver, and the shells have the time.
#[test]
fn a_computer_without_pci() {
    let mut setup = Setup::good(3);
    setup.has_area = false;
    setup.disk = None;
    let started = setup.start();
    assert_eq!(drivers(&started), names(0));
    assert_eq!(time(&started, "shell/4"), 125);
}

/// "Nobody waits for them." Drivers that never do anything cost no time at the start.
#[test]
fn drivers_that_hang_hold_up_nobody() {
    let now = |setup: Setup| setup.start().computer.now();
    let without = now(Setup::good(0));
    assert_eq!(now(Setup::good(8)), without);
    let stuck = Device::good().serves(&[HANGS]).resets(&[HANGS]);
    assert_eq!(now(Setup::new(&vec![stuck; 8])), without);
    // Without a disk, it is the same.
    let mut setup = Setup::good(4);
    setup.disk = None;
    let started = setup.start();
    assert_eq!(drivers(&started), names(4));
}

/// "If one cannot be started, the log says why, and everything else goes on."
#[test]
fn pci_hands_a_controller_over_to_nobody() {
    for broken in 1..=3 {
        let mut setup = Setup::good(3);
        setup.not_handed_over.insert(broken);
        let mut started = setup.start();
        let mut expected = names(3);
        expected.remove(broken - 1);
        assert_eq!(drivers(&started), expected);
        let name = format!("usb/{broken}");
        assert!(started.log().contains(&name), "{}", started.report());
        // The others can end, and come back.
        started.end(&expected[0], 101);
        assert_eq!(drivers(&started), expected);
    }
}

/// "If the archive has no file `usb`, `init` leaves all controllers to the firmware, writes that to
/// the log once, and uses no controller: there is no `stick` either, and each shell has 125."
#[test]
fn an_archive_without_the_driver() {
    for count in [0, 1, 2, 10] {
        let mut setup = Setup::good(count).limited(true);
        setup.has_file = false;
        let mut started = setup.start();
        assert_eq!(drivers(&started), names(0));
        assert!(!started.runs("stick"));
        for number in 1..=4 {
            assert_eq!(time(&started, &format!("shell/{number}")), 125);
        }
        if count > 0 {
            assert!(!lines(&started).is_empty(), "{}", started.report());
        }
        let is_owner = |line: &String| line.starts_with("back") && line != "back 0";
        assert!(
            !started.story().iter().any(is_owner),
            "{}",
            started.report()
        );
        // A new `pci` is no reason to look again, or to write it twice.
        let before = lines(&started).len();
        started.end("pci", 101);
        assert_eq!(lines(&started).len(), before, "{}", started.report());
        assert!(!started.runs("stick"));
    }
}

/// The root program refuses one request, at each step of starting a driver. A place among the
/// 32 programs with devices must not stay used for ever by a driver that has never run.
#[test]
fn the_root_program_refuses_something() {
    let started = Setup::good(2).start();
    let programs = [1, 2].map(|number| started.number(&format!("usb/{number}")));
    let creates = started.requests(|request| matches!(request, Request::Create { .. }));
    let all = started.requests(|_| true);
    let begins = programs.map(|driver| {
        let begin = started.requests(
            |request| matches!(request, Request::Begin { program, .. } if *program == driver.get()),
        );
        begin[0]
    });
    // From the request that creates the first driver to the one that lets the second one run.
    let first = creates
        .into_iter()
        .rfind(|number| *number < begins[0])
        .unwrap();
    let range = all
        .into_iter()
        .filter(|number| (first..=begins[1]).contains(number));
    let mut count = 0;
    for refused in range {
        let mut setup = Setup::good(2);
        setup.refused = Some(refused);
        let started = setup.start();
        // The rules check that everybody else runs.
        let has_reason = drivers(&started) == names(2) || !lines(&started).is_empty();
        assert!(has_reason, "{}", started.report());
        count += 1;
    }
    assert!(count > 20, "{count}");
}

/// All of them crash before `init` has looked once.
#[test]
fn drivers_that_crash_at_the_start() {
    let bad = Device::good().serves(&[CRASHES, crate::computer::WORKS]);
    let started = Setup::new(&[bad.clone(), Device::good(), bad]).start();
    assert_eq!(drivers(&started), names(3));
    let story = started.story();
    let serves = |number| {
        let line = format!("serve {number}");
        story.iter().filter(|other| **other == line).count()
    };
    assert_eq!([1, 2, 3].map(serves), [2, 1, 2], "{story:?}");
}
