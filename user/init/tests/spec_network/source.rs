//! A processor without a good source of random numbers. "If `random` ends with the code 2, […]
//! `init` stops `net`, stops `virtio-net` and resets its card, and leaves all three stopped until
//! the computer restarts. The log says why. Their shares of the time stay unused."
//!
//! Without random numbers, somebody else could guess the numbers of a connection, and take it
//! over. So this must hold whatever else happens at the same time.

use runtime::start::PANICKED;

use crate::computer::{Act, CRASHES, FILES, HANGS, Setup, Started, USELESS, WORKS, exits};
use crate::ends::{changed, since};
use crate::rules::CARD;

const BAD: Act = exits(USELESS);

fn has_nothing(started: &Started) {
    for name in FILES {
        assert!(!started.runs(name), "{name} runs\n{}", started.report());
    }
}

/// Everybody else ends once, and hours pass. Nothing of the network comes back.
fn stays_so(started: &mut Started) {
    for who in [
        "pci",
        "log",
        "clock",
        "files",
        "pipes",
        "keyboard",
        "screen",
        "terminal/1",
        "shell/2",
        "disk",
        "pci",
    ] {
        started.end(who, PANICKED);
        has_nothing(started);
    }
    started.wait(600_000);
    has_nothing(started);
}

/// At the first start, at once or after a while.
#[test]
fn at_the_start() {
    for is_limited in [false, true] {
        for bad in [
            BAD,
            BAD.late(700),
            Act {
                after: 0,
                serves: true,
                ends: Some((90, USELESS)),
            },
        ] {
            let quiet = Setup::good().limited(is_limited).start();
            let setup = Setup::good().limited(is_limited).random(&[bad]);
            let mut started = setup.start();
            started.wait(2_000);
            has_nothing(&started);
            // "The log says why."
            let extra = started.log().replace(&quiet.log(), "");
            assert!(extra.contains("random"), "{}", started.report());
            stays_so(&mut started);
        }
    }
}

/// "That also goes for a later start after a crash", and the same must be true for any end with
/// this code.
#[test]
fn after_a_while() {
    for is_limited in [false, true] {
        let setup = Setup::good().usb(1).limited(is_limited);
        let mut started = setup.random(&[WORKS, WORKS, BAD]).start();
        started.end("random", PANICKED);
        assert!(FILES.iter().all(|name| started.runs(name)));
        let before = started.numbers();
        let count = started.story().len();
        started.end("random", PANICKED);
        has_nothing(&started);
        assert_eq!(changed(&started, &before), ["net", "random", CARD]);
        let story = since(&started, count);
        assert_eq!(story[..3], ["end random 357", "random", "end random 2"]);
        // The order of the rest is open, apart from what the card needs.
        let place = |word: &str| story.iter().position(|other| other == word);
        assert!(place("stop net").is_some(), "{story:?}");
        let order = ["stop serve", "back", "reset", "end reset 0", "off serve"].map(place);
        assert!(
            order.iter().all(Option::is_some) && order.is_sorted(),
            "{story:?}"
        );
        stays_so(&mut started);
    }
}

/// `net` and the driver do anything meanwhile: they hang, crash or have ended for good.
#[test]
fn whatever_the_others_do() {
    let acts = [
        WORKS,
        HANGS,
        CRASHES,
        exits(0),
        exits(1),
        exits(USELESS),
        WORKS.late(500),
    ];
    let resets = [exits(0), exits(1), HANGS, exits(0).late(5_000)];
    for bad in [BAD, BAD.late(300)] {
        for net in acts {
            for driver in acts {
                for reset in resets {
                    let setup = Setup::good().random(&[bad]).net(&[net]);
                    let mut started = setup.driver(&[driver], &[reset]).start();
                    started.wait(1_000);
                    has_nothing(&started);
                }
            }
        }
    }
}

/// Two of them end at the same time, in any order.
#[test]
fn together_with_another_one() {
    for who in [
        "net", CARD, "pci", "disk", "log", "clock", "files", "keyboard", "usb/1",
    ] {
        // The code 2 has a meaning of its own for each driver, but not for the servers.
        let codes = [PANICKED, USELESS];
        let count = if FILES.contains(&who) { 2 } else { 1 };
        for code in codes.into_iter().take(count) {
            for is_first in [false, true] {
                let mut started = Setup::good().usb(1).start();
                started.pass(60_000);
                let mut ends = [("random", USELESS), (who, code)];
                if is_first {
                    ends.reverse();
                }
                started.end_now(&ends);
                has_nothing(&started);
                stays_so(&mut started);
            }
        }
    }
}

/// At any moment after the end of the driver, so also while the card is being reset.
#[test]
fn during_a_reset() {
    let mut seen = 0;
    for moment in 0..40 {
        let reset = [exits(0).late(3_000)];
        let mut started = Setup::good().driver(&[WORKS], &reset).start();
        started.pass(60_000);
        let now = started.computer.notes.borrow().moments;
        started.add_fault(now + moment * 9, "random", USELESS);
        started.end_now(&[(CARD, PANICKED)]);
        let story = started.story();
        if story.iter().any(|word| word == "end random 2") {
            has_nothing(&started);
            stays_so(&mut started);
            seen += 1;
        }
    }
    // The others come after the reset.
    assert!(seen > 20, "{seen}");
}

/// `pci` can end again and again while the card waits for its reset.
#[test]
fn while_pci_ends_too() {
    for moment in 0..60 {
        let mut started = Setup::good().start();
        started.pass(60_000);
        let now = started.computer.notes.borrow().moments;
        started.add_fault(now + moment, "pci", PANICKED);
        started.add_fault(now + moment + 7, "pci", PANICKED);
        started.end_now(&[("random", USELESS)]);
        has_nothing(&started);
        started.wait(1_000);
        has_nothing(&started);
    }
}

/// "Whatever its state": also if `net` or the driver was left stopped already.
#[test]
fn after_too_many_crashes_of_another_one() {
    for who in ["net", CARD] {
        let mut started = Setup::good().start();
        for _ in 0..5 {
            started.end_now(&[(who, PANICKED)]);
        }
        assert!(!started.runs(who));
        started.end("random", USELESS);
        has_nothing(&started);
        stays_so(&mut started);
    }
}
