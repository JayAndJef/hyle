//! `random` for Unix programs: "`random` also runs without a card, and with `network = no`, if the
//! archive has `usr/`, because Unix programs need it." And who gets the time and the memory then.
//!
//! The rules check in every test who may use what, and who runs.

use protocol::Name;
use protocol::programs::{Answer, Request};
use runtime::start::PANICKED;

use crate::computer::{Act, CRASHES, FILES, HANGS, LIMIT, Setup, Started, USELESS, WORKS, exits};
use crate::ends::{changed, since};
use crate::settings::{memory, time, without};
use crate::usr::need;

/// Computers whose card Hyle does not use, but with Unix programs, and with the file `random`.
fn with_random() -> Vec<Setup> {
    let setups = without().into_iter().map(Setup::unix);
    setups.filter(Setup::wants_random).collect()
}

/// What `init` cannot give away: 80 Pages that count for every program itself, and 1,000 that it
/// keeps.
pub const OWN: u64 = 80 + 1_000;

/// What the programs have that run in every computer, as in `system.conf`: `log`, `clock`, `pci`,
/// `disk`, `keyboard`, `power`, `screen`, `pipes`, and four terminals.
pub const ALWAYS: u64 = 500 + 500 + 500 + 800 + 500 + 500 + 1_500 + 2_000 + 4 * 2_368;

/// Whoever must run here does, and gets what the pages say.
#[track_caller]
fn check(started: &Started, usb: usize, has_card: bool, runs_random: bool) {
    let report = started.report();
    for name in FILES {
        let is_wanted = has_card || name == "random" && runs_random;
        assert_eq!(started.runs(name), is_wanted, "{name}\n{report}");
    }
    // "each one has 8 more without a USB controller […], and 8 more without a network card […].
    // Without both, that is 125. If `random` runs without a network card, they have only 7 more
    // instead of 8."
    let more = match (has_card, runs_random) {
        (true, _) => 0,
        (false, true) => 7,
        (false, false) => 8,
    };
    let shell = if usb == 0 { 117 } else { 109 } + more;
    // "what belongs to `random`, `net` and `virtio-net` is set aside only with a network card that
    // Hyle uses (for `random` also with Unix programs), and what belongs to `usb` and `stick` only
    // with such a USB controller."
    let mut left = LIMIT - OWN - ALWAYS;
    left -= if usb == 0 { 0 } else { 2_800 + 1_200 };
    left -= match (has_card, runs_random) {
        (true, _) => 500 + 2_700 + 400,
        (false, true) => 500,
        (false, false) => 0,
    };
    assert_eq!(memory(started, "files"), left / 3, "{report}");
    for number in 1..=4 {
        let name = format!("shell/{number}");
        assert_eq!(time(started, &name), shell, "{name}\n{report}");
        assert_eq!(memory(started, &name), left / 6, "{name}\n{report}");
    }
    if runs_random || has_card {
        assert_eq!(time(started, "random"), 2);
        assert_eq!(memory(started, "random"), 500);
    }
}

/// With and without a card, a USB controller and Unix programs, in all mixtures.
#[test]
fn who_gets_what() {
    for usb in 0..=1 {
        for has_unix in [false, true] {
            let unix = |setup: Setup| if has_unix { setup.unix() } else { setup };
            let started = unix(Setup::good().usb(usb)).start();
            check(&started, usb, true, true);
            for setup in without() {
                // The page does not say whose the memory is then, see below.
                if setup.missing.contains(&"random") && has_unix {
                    continue;
                }
                let started = unix(setup.usb(usb)).start();
                check(&started, usb, false, has_unix);
            }
        }
    }
}

/// Without the file `random`, nobody runs, so "If `random` runs" is not so, and the shells have 8
/// more.
#[test]
fn without_its_file() {
    for usb in 0..=1 {
        for card in [Setup::good(), Setup::without_card()] {
            let mut setup = card.usb(usb).unix();
            setup.missing = vec!["random"];
            let mut started = setup.start();
            started.wait(120_000);
            for name in FILES {
                assert!(!started.runs(name), "{name}");
            }
            let expected = if usb == 0 { 125 } else { 117 };
            for number in 1..=4 {
                let share = time(&started, &format!("shell/{number}"));
                assert_eq!(share, expected, "{}", started.report());
            }
        }
    }
}

/// "If `init` starts no network, the log says why, in one line at the start." `random` changes
/// nothing about that.
#[test]
fn the_reason_is_the_same() {
    let why = |started: &Started| {
        let log = started.log();
        let lines = log
            .lines()
            .filter(|line| line.contains("there is no network"));
        lines.map(str::to_owned).collect::<Vec<_>>()
    };
    for setup in without() {
        let before = why(&setup.clone().start());
        assert_eq!(before.len(), 1);
        let after = setup.unix().start();
        assert_eq!(why(&after), before, "{}", after.report());
    }
}

/// "Without a screen, `init` […] starts neither […] terminals or shells, and nothing for the
/// network." So there is nobody who could ask `random`.
#[test]
fn without_a_screen() {
    for setup in [Setup::good(), Setup::without_card()] {
        let mut setup = setup.unix();
        setup.has_screen = false;
        let started = setup.start();
        for name in FILES {
            assert!(!started.runs(name), "{name}\n{}", started.report());
        }
        // Nobody can look, but `files` has less for other files, so `/usr` is there.
        let left = |started: &Started| {
            let room = started.computer.room(started.number("files"));
            room.limit + room.tmp
        };
        let setup = started.computer.notes.borrow().setup.clone();
        let mut without = setup.clone();
        without.entries.clear();
        let less = left(&without.start()) - left(&started);
        assert_eq!(less, need(&setup, "usr/"));
    }
}

/// Without the area with the settings of the devices there is no card, and `random` runs.
#[test]
fn without_pci() {
    let mut setup = Setup::good().unix();
    setup.has_area = false;
    setup.disk = None;
    let started = setup.start();
    assert!(started.runs("random"), "{}", started.report());
    assert!(!started.runs("net"));
}

/// Only names that begin with `usr/` count.
#[test]
fn what_counts_as_a_unix_program() {
    for name in ["usr", "usr-bin/awk", "user/bin/awk", "bin/usr/awk", "Usr/a"] {
        let started = Setup::without_card().file(name, 9).start();
        assert!(!started.runs("random"), "{name}\n{}", started.report());
    }
    for setup in [
        Setup::without_card().file("usr/a", 0),
        Setup::without_card().link("usr/a", "nowhere"),
    ] {
        assert!(setup.start().runs("random"));
    }
}

/// "As soon as the shells have started, `init` starts `random` […], and waits for none of them".
#[test]
fn nobody_waits_for_it() {
    let without = Setup::without_card().start().computer.now();
    for setup in with_random() {
        for act in [WORKS, HANGS, WORKS.late(200_000)] {
            let mut started = setup.clone().random(&[act]).start();
            assert_eq!(started.computer.now(), without, "{}", started.report());
            let story = started.story();
            let begins = |word: &&String| word.starts_with("shell/") || *word == "random";
            let begins: Vec<_> = story.iter().filter(begins).collect();
            let expected = ["shell/1", "shell/2", "shell/3", "shell/4", "random"];
            assert_eq!(begins, expected);
            let before = started.numbers();
            started.wait(300_000);
            assert_eq!(started.numbers(), before, "{}", started.report());
        }
    }
}

/// "`random` | Nobody, unless its code is 2."
#[test]
fn a_crash_ends_nobody_else() {
    for setup in with_random() {
        let mut started = setup.usb(1).start();
        for code in [PANICKED, 0, 1, 3, PANICKED] {
            let before = started.numbers();
            let count = started.story().len();
            started.end("random", code);
            assert_eq!(changed(&started, &before), ["random"]);
            let expected = [format!("end random {code}"), "random".to_owned()];
            assert_eq!(since(&started, count), expected);
            check(&started, 1, false, true);
        }
    }
}

/// "Of `random`, `net` and `virtio-net`, only the one that crashes is left stopped, and the shells
/// go on. For these three, every end counts as a crash, apart from the code 2".
#[test]
fn five_crashes_within_a_minute() {
    for code in [PANICKED, 0, 1] {
        for setup in with_random() {
            let mut started = setup.start();
            started.pass(60_000);
            for count in 1..=5 {
                let mut before = started.numbers();
                started.end_now(&[("random", code)]);
                assert_eq!(started.runs("random"), count < 5, "{}", started.report());
                before.remove("random");
                let mut after = started.numbers();
                after.remove("random");
                assert_eq!(after, before);
                started.pass(10_000);
            }
            started.wait(300_000);
            started.end("files", PANICKED);
            assert!(!started.runs("random"), "{}", started.report());
        }
    }
    let mut started = Setup::without_card().unix().random(&[CRASHES]).start();
    started.wait(60_000);
    assert!(!started.runs("random") && started.runs("shell/1"));
}

/// "the processor has no good source of random numbers. Then `init` stops `net`, stops `virtio-net`
/// […], and leaves all three stopped until the computer restarts. The log says why. Their shares of
/// the time stay unused." Without a card, nobody else runs who could end.
#[test]
fn without_a_source() {
    let bad = Act {
        after: 0,
        serves: true,
        ends: Some((90, USELESS)),
    };
    for setup in with_random() {
        let quiet = setup.clone().start();
        for bad in [exits(USELESS), exits(USELESS).late(700), bad] {
            for usb in 0..=1 {
                let mut started = setup.clone().usb(usb).random(&[bad]).start();
                let mut before = started.numbers();
                before.remove("random");
                started.wait(2_000);
                assert_eq!(started.numbers(), before, "{}", started.report());
                let log = started.log();
                let mut lines = log.lines();
                let says_why = lines.any(|line| {
                    line.contains("random") && !quiet.log().lines().any(|other| other == line)
                });
                assert!(says_why, "{}", started.report());
                // Everybody else ends once, and it never comes back.
                for who in ["files", "pci", "log", "keyboard", "shell/3", "terminal/2"] {
                    started.end(who, PANICKED);
                    assert!(!started.runs("random"), "{}", started.report());
                }
                started.wait(300_000);
                assert!(!started.runs("random"));
                let expected = if usb == 0 { 124 } else { 116 };
                assert_eq!(time(&started, "shell/3"), expected);
            }
        }
    }
}

/// The same after a crash, and later.
#[test]
fn without_a_source_later() {
    for setup in with_random() {
        let mut started = setup.random(&[WORKS, WORKS, exits(USELESS)]).start();
        started.end("random", PANICKED);
        assert!(started.runs("random"));
        let before = started.numbers();
        started.end("random", PANICKED);
        assert_eq!(changed(&started, &before), ["random"]);
        started.end("shell/1", PANICKED);
        assert!(!started.runs("random"), "{}", started.report());
    }
}

/// Whoever else ends, `random` goes on, also at every moment of the start.
#[test]
fn whoever_else_ends() {
    let all = [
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
    let setup = || Setup::without_card().usb(1).unix();
    let last = setup().start().computer.notes.borrow().moments;
    for who in all {
        let mut started = setup().start();
        let number = started.number("random");
        started.end(who, PANICKED);
        assert_eq!(started.number("random"), number, "{who}");
        for moment in (0..=last + 2).step_by(3) {
            let started = setup().fault(moment, who, PANICKED).start();
            assert!(started.runs("random"), "{who}\n{}", started.report());
        }
    }
    for moment in 0..=last + 2 {
        for code in [PANICKED, USELESS] {
            setup().fault(moment, "random", code).start();
        }
    }
}

/// With other amounts, "the four shells share its part". What `random` needs is no part of that.
#[test]
fn other_amounts() {
    let conf = "shell.time = 100\nrandom.time = 4\nnet.time = 54\nvirtio-net.time = 10\n\
                files.memory = 1/4\nshell.memory = 1/8\nrandom.memory = 1000\nnet.memory = 3000\n\
                virtio-net.memory = 600";
    let with = Setup::good().usb(1).unix().conf(conf).start();
    let usual = Setup::without_card().usb(1).conf(conf).start();
    assert_eq!(time(&with, "shell/1"), 100);
    assert_eq!(time(&usual, "shell/1"), 117);
    for setup in with_random() {
        let started = setup.usb(1).conf(conf).start();
        assert_eq!(time(&started, "random"), 4);
        assert_eq!(memory(&started, "random"), 1_000);
        // (54 + 10) / 4
        assert_eq!(time(&started, "shell/2"), 116, "{}", started.report());
        // A quarter and an eighth of 3,600, and of 1,000.
        for (name, more, less) in [("files", 900, 250), ("shell/4", 450, 125)] {
            assert_eq!(memory(&started, name) - memory(&with, name), more);
            assert_eq!(memory(&usual, name) - memory(&started, name), less);
        }
    }
}

/// "Who may use it: […] `net`, the shells, and the Unix programs that a shell starts."
#[test]
fn who_may_ask_it() {
    for setup in [
        Setup::good().usb(1).unix(),
        Setup::without_card().usb(1).unix(),
    ] {
        let started = setup.start();
        for name in started.numbers().keys() {
            let request = Request::MayConnect {
                program: started.number(name).get(),
                name: Name::new("random").unwrap(),
            };
            let is_allowed = name.starts_with("shell/") || name == "net";
            // `random` itself has to be allowed to offer the name.
            if name != "random" {
                let answer = started.ask("random", request);
                assert_eq!(answer, Answer::MayConnect { is_allowed }, "{name}");
            }
            if name.starts_with("shell/") {
                started.connect(name, "random");
            }
        }
    }
}

/// "It also gives it `inspect` and `copies`": before it runs, and to every new shell. The rules
/// check that nobody else gets them.
#[test]
fn what_each_shell_gets() {
    let mut started = Setup::good().usb(1).unix().start();
    for round in 0..3 {
        for number in 1..=4 {
            let shell = started.number(&format!("shell/{number}")).get();
            let place = |fits: &dyn Fn(&Request) -> bool| {
                let found = started.requests(fits);
                assert!(!found.is_empty(), "{round} {}", started.report());
                found[0]
            };
            let is_begin = |request: &Request| matches!(request, Request::Begin { program, .. } if *program == shell);
            let begin = place(&is_begin);
            let inspect = place(&|request| *request == Request::AllowInspect { program: shell });
            let copies = place(&|request| *request == Request::AllowCopies { program: shell });
            assert!(inspect < begin && copies < begin);
        }
        for who in ["shell/1", "terminal/2", "files"] {
            started.end(who, PANICKED);
        }
    }
}
