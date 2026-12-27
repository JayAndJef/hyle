//! `system.conf`: who gets the memory, the time, the interrupt and the priority.

use protocol::ProgramNumber;
use protocol::programs::Request;
use runtime::either::Either;
use runtime::start::PANICKED;

use crate::computer::{FILES, Setup, Started};
use crate::rules::CARD;

/// The limit in Pages and the priority of a program that runs.
fn created(started: &Started, name: &str) -> (u64, u64) {
    let number = started.number(name);
    let root = started.computer.root.server();
    let mut last = None;
    // The answers are not in the list. But `init` finishes one program before it creates the next
    // one.
    for (client, request) in root.requests() {
        match request {
            Either::Second(Request::Create {
                limit, priority, ..
            }) if *client == ProgramNumber::INIT => {
                last = Some((limit.get(), priority.get()));
            }
            Either::Second(Request::Begin { program, .. }) if *program == number.get() => {
                return last.unwrap();
            }
            _ => {}
        }
    }
    panic!("{name} never began");
}

pub fn memory(started: &Started, name: &str) -> u64 {
    created(started, name).0
}

pub fn time(started: &Started, name: &str) -> u64 {
    let number = started.number(name);
    let root = started.computer.root.server();
    root.time(number).unwrap().get()
}

/// What `init` says for `network = no`, which is no mistake.
const SAYS_NO: &str = "init: there is no network, because system.conf says so";

/// The lines of the log about mistakes in `system.conf`.
fn mistakes(started: &Started) -> usize {
    let log = started.log();
    log.lines()
        .filter(|line| line.contains("system.conf") && *line != SAYS_NO)
        .count()
}

/// Computers whose card Hyle does not use: there is none, or one of three reasons.
pub fn without() -> Vec<Setup> {
    let mut no = Setup::good().conf("network = no");
    no.says_no = true;
    let mut setups = vec![Setup::without_card(), no];
    for file in FILES {
        let mut setup = Setup::good();
        setup.missing = vec![file];
        setups.push(setup);
    }
    setups
}

/// `network`: "`yes`, or `no` for a computer that shall use no network card. Built in is `yes`".
/// And "The value that is built in counts" after a mistake, which the log names.
#[test]
fn yes_and_no() {
    for (text, says_no, count) in [
        ("network = yes", false, 0),
        ("network = no", true, 0),
        ("network=no", true, 0),
        ("network = \"no\"", true, 0),
        ("network = maybe", false, 1),
        ("network = No", false, 1),
        ("network = NO", false, 1),
        ("network = 0", false, 1),
        ("network = ", false, 1),
        ("network = no # not here", false, 1),
        // "If a name comes twice, the last one with a right value counts."
        ("network = yes\nnetwork = no", true, 0),
        ("network = no\nnetwork = yes", false, 0),
        ("network = no\nnetwork = never", true, 1),
        ("# network = no", false, 0),
        ("net = no", false, 1),
        ("network.time = 3", false, 1),
    ] {
        let mut setup = Setup::good().conf(text);
        setup.says_no = says_no;
        let started = setup.start();
        for name in FILES {
            assert_eq!(started.runs(name), !says_no, "{text}\n{}", started.report());
        }
        assert_eq!(mistakes(&started), count, "{text}\n{}", started.report());
        let log = started.log();
        let said = log.lines().filter(|line| *line == SAYS_NO).count();
        assert_eq!(said, usize::from(says_no), "{text}\n{log}");
        assert_eq!(time(&started, "shell/1"), if says_no { 125 } else { 117 });
    }
}

/// "what belongs to `random`, `net` and `virtio-net` is set aside only with a network card that
/// Hyle uses […]. Otherwise it goes to those that get a share."
#[test]
fn memory_without_a_card() {
    let shares = "files.memory = 1/4\nshell.memory = 1/8";
    let numbers = "random.memory = 600\nnet.memory = 3000\nvirtio-net.memory = 400";
    for usb in 0..=1 {
        let with = Setup::good().usb(usb).conf(shares).conf(numbers).start();
        assert_eq!(FILES.map(|name| memory(&with, name)), [600, 3000, 400]);
        for setup in without() {
            let started = setup.usb(usb).conf(shares).conf(numbers).start();
            let more = |name: &str| memory(&started, name) - memory(&with, name);
            assert_eq!(more("files"), 1_000, "{}", started.report());
            for number in 1..=4 {
                assert_eq!(more(&format!("shell/{number}")), 500);
            }
            // Nobody else gets anything.
            for name in ["log", "clock", "pci", "disk", "keyboard", "screen", "pipes"] {
                let same = !started.runs(name) || more(name) == 0;
                assert!(same, "{name}");
            }
        }
    }
}

/// "what belongs to `usb` and `stick` only with such a USB controller", and the two do not mix.
#[test]
fn memory_without_a_usb_controller() {
    let conf = "files.memory = 1/4\nshell.memory = 1/8\nusb.memory = 1000\nstick.memory = 1000\n\
                random.memory = 600\nnet.memory = 3000\nvirtio-net.memory = 400";
    let files = |setup: Setup| memory(&setup.conf(conf).start(), "files");
    let both = files(Setup::good().usb(1));
    assert_eq!(files(Setup::good()) - both, 500);
    assert_eq!(files(Setup::without_card().usb(1)) - both, 1_000);
    assert_eq!(files(Setup::without_card()) - both, 1_500);
    // "If the archive has no file `usb`, `init` […] uses no controller".
    let mut setup = Setup::good().usb(1);
    setup.missing = vec!["usb"];
    setup.controllers.clear();
    assert_eq!(files(setup) - both, 500);
}

/// The same with the values that are built in. The limits stay the same after a crash.
#[test]
fn built_in_memory() {
    let mut with = Setup::good().start();
    for setup in without() {
        let started = setup.start();
        for name in ["files", "shell/1", "shell/4"] {
            assert!(memory(&started, name) > memory(&with, name), "{name}");
        }
    }
    let before = with
        .numbers()
        .into_keys()
        .map(|name| (memory(&with, &name), name));
    let before: Vec<_> = before.collect();
    for who in [CARD, "net", "random", "files", "pci"] {
        with.end(who, PANICKED);
    }
    for (limit, name) in before {
        assert_eq!(memory(&with, &name), limit, "{name}");
    }
}

/// "All numbers of Pages together must fit into what `init` can give away." What nobody sets
/// aside does not count, or `init` would refuse a setting that fits.
#[test]
fn memory_that_does_not_fit() {
    // `init` has 60,000 Pages here.
    let started = Setup::good().conf("net.memory = 59000").start();
    assert_eq!(
        memory(&started, "net"),
        memory(&Setup::good().start(), "net")
    );
    for name in FILES {
        assert!(started.runs(name), "{}", started.report());
    }
}

/// "each one has […] 8 more without a network card, or if `network` is `no`. Without both, that is
/// 125." With other amounts, "the four shells share its part".
#[test]
fn time_without_a_card() {
    let conf = "shell.time = 100\nnet.time = 56";
    for (usb, more) in [(1, 0), (0, 8)] {
        let started = Setup::good().usb(usb).conf(conf).start();
        assert_eq!(FILES.map(|name| time(&started, name)), [2, 56, 10]);
        assert_eq!(time(&started, "shell/1"), 100 + more);
        for setup in without() {
            let started = setup.usb(usb).conf(conf).start();
            for number in 1..=4 {
                // (2 + 56 + 10) / 4
                let share = time(&started, &format!("shell/{number}"));
                assert_eq!(share, 117 + more, "{}", started.report());
            }
        }
    }
}

/// "All thousandths of the time together can be at most 920 […]. If they are more, no amount of
/// the file counts."
#[test]
fn too_much_time() {
    for line in [
        "net.time = 21",
        "random.time = 3",
        "virtio-net.time = 11",
        "net.time = 1000",
    ] {
        let started = Setup::good()
            .usb(1)
            .conf(line)
            .conf("log.time = 30")
            .start();
        assert_eq!(
            FILES.map(|name| time(&started, name)),
            [2, 20, 10],
            "{line}"
        );
        assert_eq!(time(&started, "shell/1"), 109);
        assert!(mistakes(&started) > 0);
    }
    // 0 makes no sense, so a program never starts without a share.
    let started = Setup::good()
        .usb(1)
        .conf("net.time = 0\nrandom.time = 0")
        .start();
    assert_eq!(FILES.map(|name| time(&started, name)), [2, 20, 10]);
    assert_eq!(mistakes(&started), 2);
}

/// "`….interrupts`", and "interrupt 137" in the table. The rules check that the driver hears it
/// and gets it.
#[test]
fn another_interrupt() {
    for interrupt in [128, 137, 150, 175] {
        let line = format!("virtio-net.interrupts = {interrupt}");
        let mut setup = Setup::good().conf(&line);
        setup.interrupt = interrupt;
        let mut started = setup.start();
        assert!(started.runs(CARD));
        started.end(CARD, PANICKED);
        assert!(started.runs(CARD));
    }
}

/// "A program must have a lower priority than each server that it uses, see the list. A priority
/// that breaks this order does not count."
#[test]
fn priorities() {
    let of = |started: &Started| FILES.map(|name| created(started, name).1);
    assert_eq!(of(&Setup::good().start()), [57, 53, 52]);
    // `random` uses `log`, `net` uses `random` and `clock`, and the driver uses `net` and `pci`.
    for (conf, expected) in [
        ("random.priority = 54", [54, 53, 52]),
        ("net.priority = 55", [57, 55, 52]),
        ("virtio-net.priority = 45", [57, 53, 45]),
        ("random.priority = 58", [57, 53, 52]),
        ("random.priority = 53", [57, 53, 52]),
        ("net.priority = 57", [57, 53, 52]),
        ("net.priority = 56", [57, 53, 52]),
        ("net.priority = 52", [57, 53, 52]),
        ("virtio-net.priority = 53", [57, 53, 52]),
        ("net.priority = 62", [57, 53, 52]),
    ] {
        let started = Setup::good().conf(conf).start();
        assert_eq!(of(&started), expected, "{conf}");
        let is_wrong = expected == [57, 53, 52];
        assert_eq!(
            mistakes(&started) > 0,
            is_wrong,
            "{conf}\n{}",
            started.report()
        );
    }
    // The shells use `net` too, and have 40.
    let started = Setup::good()
        .conf("virtio-net.priority = 30\nnet.priority = 35")
        .start();
    let [_, net, driver] = of(&started);
    assert!(
        net > created(&started, "shell/1").1 && net > driver,
        "{net}, {driver}"
    );
    assert!(mistakes(&started) > 0);
}
