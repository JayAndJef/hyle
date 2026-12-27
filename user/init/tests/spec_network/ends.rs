//! `random`, `net`, the driver and those on whom it depends end in every way.

use std::collections::BTreeMap;

use protocol::ProgramNumber;
use runtime::start::PANICKED;

use crate::computer::{Act, CRASHES, FILES, HANGS, Setup, Started, USELESS, WORKS, exits};
use crate::rules::CARD;

/// How a driver that has crashed is replaced: the four steps "after the end of `disk`".
pub const REPLACED: [&str; 7] = [
    "back",
    "reset",
    "end reset 0",
    "off serve",
    "off reset",
    "back",
    "serve",
];

/// What has happened since `count` words, without those of other programs. The order in which
/// `init` calls `device_is_off` for several drivers is open.
pub fn since(started: &Started, count: usize) -> Vec<String> {
    let mut story = started.story().split_off(count);
    story.retain(|word| {
        let words = [
            "random", "net", "serve", "reset", "back", "shell", "terminal", "screen",
        ];
        words.iter().any(|other| word.contains(other))
    });
    for part in story.chunk_by_mut(|one, two| one.starts_with("off") && two.starts_with("off")) {
        part.sort_unstable_by(|one, two| two.cmp(one));
    }
    story
}

/// Who has another number than before, or does not run any more.
pub fn changed(started: &Started, before: &BTreeMap<String, ProgramNumber>) -> Vec<String> {
    let now = started.numbers();
    let changed = before
        .iter()
        .filter(|(name, number)| now.get(*name) != Some(number));
    changed.map(|(name, _)| name.clone()).collect()
}

/// Ends one program, and returns what follows and who is another one now.
fn after(started: &mut Started, who: &str, code: u64) -> (Vec<String>, Vec<String>) {
    let before = started.numbers();
    let count = started.story().len();
    started.end(who, code);
    (since(started, count), changed(started, &before))
}

/// The words of [`REPLACED`], after this one.
fn replaced(first: &str) -> Vec<String> {
    let words = std::iter::once(first).chain(REPLACED);
    words.map(str::to_owned).collect()
}

/// "`random` | Nobody", "`net` | Nobody. The shells go on, and `virtio-net` connects again".
#[test]
fn a_server_that_crashes_takes_nobody_with_it() {
    let mut started = Setup::good().usb(1).start();
    for who in ["random", "net", "net", "random"] {
        for code in [PANICKED, 2 + 256 * 14] {
            let (story, changed) = after(&mut started, who, code);
            assert_eq!(story, [format!("end {who} {code}"), who.to_owned()]);
            assert_eq!(changed, [who]);
        }
    }
}

/// "`virtio-net` | Nobody", and "`init` goes through the same four steps for its […] card".
/// "Every other end counts as a crash."
#[test]
fn a_driver_that_ends() {
    for is_limited in [false, true] {
        for code in [0, 1, 3, PANICKED, 2 + 256 * 14] {
            let mut started = Setup::good().usb(1).limited(is_limited).start();
            for _ in 0..3 {
                let (story, changed) = after(&mut started, CARD, code);
                assert_eq!(story, replaced(&format!("end serve {code}")));
                assert_eq!(changed, [CARD]);
            }
        }
    }
}

/// "If the driver has ended with the code 2, `init` calls `take_back`, leaves it stopped, and
/// writes that to the log […]. It also calls `device_is_off`".
#[test]
fn a_driver_that_cannot_use_its_card() {
    for is_limited in [false, true] {
        let mut started = Setup::good().limited(is_limited).start();
        let lines = started.log().lines().count();
        let (mut story, changed) = after(&mut started, CARD, USELESS);
        story.sort_unstable();
        assert_eq!(story, ["back", "end serve 2", "off serve"]);
        assert_eq!(changed, [CARD]);
        assert!(started.log().lines().count() > lines);
        // Neither time nor the end of others brings it back.
        for who in ["pci", "net", "random", "disk", "log", "files"] {
            started.end(who, PANICKED);
            assert!(!started.runs(CARD), "{}", started.report());
        }
        // At once, during the start.
        let setup = Setup::good().limited(is_limited);
        let started = setup.driver(&[exits(USELESS)], &[exits(0)]).start();
        assert!(!started.runs(CARD) && started.runs("net") && started.runs("random"));
        // After a crash and a reset that has worked.
        let setup = Setup::good().limited(is_limited);
        let acts = [CRASHES, exits(USELESS)];
        let started = setup.driver(&acts, &[exits(0)]).start();
        assert!(!started.runs(CARD), "{}", started.report());
    }
}

/// "The reset has 10 seconds instead of 30. If the reset fails, `init` leaves this driver stopped
/// until the computer restarts, and writes that to the log."
#[test]
fn a_reset_that_fails() {
    for is_limited in [false, true] {
        for reset in [
            exits(1),
            exits(USELESS),
            exits(3),
            CRASHES,
            HANGS,
            WORKS,
            exits(0).late(10_500),
        ] {
            let setup = Setup::good().limited(is_limited);
            let mut started = setup.driver(&[WORKS], &[reset]).start();
            let lines = started.log().lines().count();
            let before = started.numbers();
            started.end(CARD, PANICKED);
            assert_eq!(changed(&started, &before), [CARD]);
            assert!(!started.runs(CARD), "{}", started.report());
            assert!(started.log().lines().count() > lines);
            // The RAM stays unused if the card can still write there. The rules check the rest.
            let count = started
                .story()
                .iter()
                .filter(|word| word.starts_with("off"))
                .count();
            assert_eq!(
                count,
                if is_limited { 2 } else { 0 },
                "{}",
                started.report()
            );
            for who in ["pci", "net", "random"] {
                started.end(who, PANICKED);
                assert!(!started.runs(CARD), "{}", started.report());
            }
        }
    }
}

/// One that needs nearly 10 seconds has not failed.
#[test]
fn a_reset_that_is_slow() {
    let reset = [exits(0).late(9_900)];
    let mut started = Setup::good().driver(&[WORKS], &reset).start();
    for _ in 0..6 {
        started.end(CARD, PANICKED);
        assert!(started.runs(CARD), "{}", started.report());
    }
}

/// "`pci` | `disk`, `virtio-net` and all `usb`". `net` and `random` go on.
#[test]
fn pci_ends() {
    for has_disk in [false, true] {
        let mut setup = Setup::good().usb(1);
        setup.disk = setup.disk.filter(|_| has_disk);
        let mut started = setup.start();
        for _ in 0..3 {
            let (story, mut changed) = after(&mut started, "pci", PANICKED);
            assert_eq!(story, replaced("stop serve"), "{}", started.report());
            changed.retain(|name| name != "disk");
            assert_eq!(changed, ["pci", "usb/1", CARD]);
        }
    }
}

/// The table names the network in no other line, so everybody else can end without it, and also
/// the servers that it uses: "Nobody. Clients connect again at their next request".
#[test]
fn others_do_not_take_the_network_with_them() {
    let mut started = Setup::good().usb(1).start();
    for who in [
        "log",
        "clock",
        "power",
        "disk",
        "usb/1",
        "stick",
        "files",
        "pipes",
        "keyboard",
        "screen",
        "terminal/2",
        "shell/3",
    ] {
        let (_, changed) = after(&mut started, who, PANICKED);
        assert!(changed.iter().any(|name| name == who));
        let ours = changed.iter().find(|name| FILES.contains(&name.as_str()));
        assert_eq!(ours, None, "{who}: {}", started.report());
    }
}

/// "If a program crashes 5 times within one minute, `init` leaves it […] stopped, and writes that
/// to the log. […] Of `random`, `net` and `virtio-net`, only the one that crashes is left stopped,
/// and the shells go on."
#[test]
fn five_crashes_within_a_minute() {
    for who in FILES {
        let mut started = Setup::good().usb(1).start();
        let before = started.numbers();
        for count in 1..=5 {
            assert!(started.runs(who), "{count}");
            started.wait(10_000);
            started.end_now(&[(who, PANICKED)]);
        }
        assert!(!started.runs(who), "{}", started.report());
        assert_eq!(changed(&started, &before), [who]);
        let log = started.log().lines().last().unwrap().to_owned();
        assert!(log.contains(who), "{log}");
        // It stays so.
        for other in ["log", "pci", "files", "clock"] {
            started.end(other, PANICKED);
            assert!(!started.runs(who), "{}", started.report());
        }
    }
}

/// Four in a minute are not enough, also if that goes on for ever.
#[test]
fn four_crashes_within_a_minute() {
    for who in FILES {
        let mut started = Setup::good().start();
        for _ in 0..12 {
            started.pass(15_100);
            started.end_now(&[(who, PANICKED)]);
            assert!(started.runs(who), "{}", started.report());
        }
    }
}

/// One that crashes whenever it starts comes to rest, and costs the others nothing.
#[test]
fn one_that_always_crashes() {
    let without = Setup::without_card().start().computer.now();
    let good = [WORKS];
    let broken = [CRASHES];
    for bits in 1..8 {
        let acts = |bit: u32| -> &[Act] { if bits >> bit & 1 == 1 { &broken } else { &good } };
        let setup = Setup::good().random(acts(0)).net(acts(1));
        let mut started = setup.driver(acts(2), &[exits(0)]).start();
        for (bit, who) in (0..).zip(FILES) {
            assert_eq!(
                started.runs(who),
                bits >> bit & 1 == 0,
                "{}",
                started.report()
            );
        }
        let time = started.computer.now() - without;
        assert!(time < 1_000, "{time}");
        let before = started.numbers();
        started.wait(180_000);
        assert_eq!(started.numbers(), before);
    }
}

/// One that ends with 0 or 1 as soon as it runs must not keep `init` busy for ever either. If it
/// did, nobody else would be started again.
#[test]
fn one_that_always_ends_quietly() {
    for code in [0, 1, 3] {
        for who in ["random", "net", CARD] {
            let quiet = [exits(code)];
            let setup = Setup::good();
            let setup = match who {
                "random" => setup.random(&quiet),
                "net" => setup.net(&quiet),
                _ => setup.driver(&quiet, &[exits(0)]),
            };
            let started = setup.start();
            assert!(!started.runs(who), "{}", started.report());
        }
    }
}

/// "If `disk` or `pci` ends while a controller is being reset, `init` stops this reset, starts
/// `pci` and `disk` first, and then resets the controller again, with the full 10 seconds."
#[test]
fn others_end_during_a_reset() {
    for who in ["disk", "pci"] {
        let mut seen = 0;
        for moment in 0..60 {
            let resets = [exits(0).late(9_800)];
            let mut started = Setup::good().driver(&[WORKS], &resets).start();
            started.pass(60_000);
            let now = started.computer.notes.borrow().moments;
            started.add_fault(now + moment * 25, who, PANICKED);
            let count = started.story().len();
            started.end_now(&[(CARD, PANICKED)]);
            assert!(started.runs(CARD), "{}", started.report());
            let story = since(&started, count);
            seen += usize::from(story.iter().any(|word| word == "stop reset"));
        }
        assert!(seen > 10, "{who}: {seen}");
    }
}

/// "If the reset fails, `init` leaves this driver stopped until the computer restarts, and writes
/// that to the log." If `init` has heard of the code 1, a `pci` that ends right after that is no
/// reason to try again: it did not end "while a controller is being reset". The rules check that.
#[test]
fn pci_ends_after_a_reset_that_has_failed() {
    for files in 0..12 {
        for pci in 0..40 {
            // Another reset would work. So whoever tries it starts the driver again.
            let resets = [exits(1), exits(0)];
            let mut started = Setup::good().driver(&[WORKS], &resets).start();
            started.pass(60_000);
            let now = started.computer.notes.borrow().moments;
            // `init` then has to start `files` and the shells too, so there is some time between
            // the two ends.
            started.add_fault(now + files, "files", PANICKED);
            started.add_fault(now + pci, "pci", PANICKED);
            started.end_now(&[(CARD, PANICKED)]);
        }
    }
}

/// Each reset frees "the places for drivers", of which the root program has 32. So a driver that
/// crashes now and then, or a `pci` that does, can go on doing that for ever.
#[test]
fn many_crashes_over_the_years() {
    for is_limited in [false, true] {
        let mut started = Setup::good().usb(1).limited(is_limited).start();
        for count in 0..40 {
            for who in [CARD, "pci"] {
                started.end(who, PANICKED);
                assert!(started.runs(CARD), "{count}: {}", started.report());
            }
        }
    }
}
