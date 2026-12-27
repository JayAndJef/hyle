//! One or two ends at every single moment, and a refusal of each request.

use protocol::programs::Request;
use runtime::start::PANICKED;

use crate::computer::{CRASHES, FILES, Setup, Started, USELESS, WORKS, exits};

/// Everybody who can end.
const ALL: [&str; 17] = [
    "random",
    "net",
    "virtio-net",
    "pci",
    "disk",
    "usb/1",
    "stick",
    "log",
    "clock",
    "files",
    "pipes",
    "power",
    "keyboard",
    "screen",
    "terminal/1",
    "shell/1",
    "shell/4",
];

fn setup() -> Setup {
    Setup::good().usb(1)
}

fn moments(started: &Started) -> usize {
    started.computer.notes.borrow().moments
}

/// The first moment at which one of the network runs, and the last one of the start.
fn network() -> (usize, usize) {
    // Without a card, everything happens in the same way until then.
    let without = moments(&Setup::without_card().usb(1).start());
    (without.saturating_sub(12), moments(&setup().start()) + 1)
}

/// Whoever ends at whatever moment of the start: the rules say who must run then.
#[test]
fn one_end_during_the_start() {
    let (first, last) = network();
    for who in ALL {
        for moment in 0..=last {
            // The early ones are the business of other tests.
            if moment % 7 == 0 || moment >= first {
                setup().fault(moment, who, PANICKED).start();
            }
        }
    }
}

/// `random` says at every moment that it has no source, while somebody else crashes.
#[test]
fn no_source_and_another_end() {
    let (first, last) = network();
    for (at, who) in ALL.iter().enumerate().skip(1) {
        for moment in (first..=last + 6).step_by(2) {
            for distance in [0, 1, 2, 3, 5] {
                if (moment / 2 + distance + at) % 3 > 0 {
                    continue;
                }
                let setup = setup().fault(moment, "random", USELESS);
                let mut started = setup.fault(moment + distance, who, PANICKED).start();
                started.wait(1_000);
                // The first plan can be too late, if everything was done before.
                let is_bad = started.story().iter().any(|word| word == "end random 2");
                let count = FILES.iter().filter(|name| started.runs(name)).count();
                assert!(!is_bad || count == 0, "{}", started.report());
            }
        }
    }
}

/// The same after a crash of the driver, and while its card is being reset.
#[test]
fn an_end_while_the_card_is_reset() {
    for who in ALL {
        for moment in 0..24 {
            let mut started = setup().driver(&[WORKS], &[exits(0).late(40)]).start();
            started.pass(120_000);
            started.add_fault(moments(&started) + moment, who, PANICKED);
            started.end_now(&[("virtio-net", PANICKED)]);
            // If the reset itself crashes, it has failed.
            let is_there = started.runs("virtio-net") || who == "virtio-net";
            assert!(is_there, "{}", started.report());
        }
    }
}

/// "What fails here is only written to the log." The root program refuses one request of `init`
/// for the network, such as for want of RAM. The shells run all the same, `init` comes to rest,
/// and no program is left that was created and never begins.
#[test]
fn a_request_that_is_refused() {
    let good = setup().start();
    let begins = good.requests(|request| matches!(request, Request::Begin { .. }));
    // The last three are those of the network.
    let first = begins[begins.len() - 4] + 1;
    let last = begins[begins.len() - 1];
    let lines = good.log().lines().count();
    let requests = good.refusable().into_iter();
    for request in requests.filter(|request| (first..=last).contains(request)) {
        let mut setup = setup();
        setup.refused = Some(request);
        let mut started = setup.start();
        for shell in 1..=4 {
            assert!(started.runs(&format!("shell/{shell}")), "{request}");
        }
        let missing = FILES.iter().filter(|name| !started.runs(name)).count();
        let is_silent = started.log().lines().count() == lines;
        assert!(
            missing == 0 || !is_silent,
            "{request}\n{}",
            started.report()
        );
        // One that is missing does not take the others with it.
        assert!(
            missing <= 1,
            "{request}: {missing} are missing\n{}",
            started.report()
        );
        started.wait(60_000);
        started.end("shell/1", PANICKED);
        assert!(started.runs("shell/1"));
    }
}

/// The same while the card is being replaced.
#[test]
fn a_refusal_after_a_crash() {
    let good = setup().driver(&[CRASHES, WORKS], &[exits(0)]).start();
    let begins = good.requests(|request| matches!(request, Request::Begin { .. }));
    let first = begins[begins.len() - 3] + 1;
    let last = begins[begins.len() - 1];
    let requests = good.refusable().into_iter();
    for request in requests.filter(|request| (first..=last).contains(request)) {
        let mut setup = setup().driver(&[CRASHES, WORKS], &[exits(0)]);
        setup.refused = Some(request);
        let mut started = setup.start();
        for name in ["shell/1", "shell/4", "random", "net"] {
            assert!(started.runs(name), "{request}\n{}", started.report());
        }
        started.wait(60_000);
        started.end("shell/1", PANICKED);
        assert!(started.runs("shell/1"));
    }
}
