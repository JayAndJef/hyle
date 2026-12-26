//! Drivers that end in every way, and what `init` does then.

use crate::computer::{Act, CRASHES, Device, HANGS, Setup, Started, WORKS, exits};

/// The codes with which a driver ends that has crashed. The page `usb.md` lists 0, 1 and 3, and
/// 101 stands for a panic. "Every other end counts as a crash."
const CRASHED: [u64; 6] = [0, 1, 3, 4, 101, u64::MAX];

/// Lets a driver end a minute after everything else, and returns what has happened then.
fn end(started: &mut Started, who: &str, code: u64) -> Vec<String> {
    let before = started.story().len();
    started.end(who, code);
    started.story_since(before)
}

/// The four steps after a crash of the first driver.
fn four_steps(code: u64) -> Vec<String> {
    let end = format!("end 1 {code}");
    let steps = [
        &end, "back 1", "reset 1", "end 1 0", "off", "off", "back 1", "serve 1",
    ];
    steps.map(str::to_owned).to_vec()
}

/// Leaves out whose device is off. `off serve 1` and `off reset 1` can come in any order.
fn shorten(story: &[String]) -> Vec<String> {
    let lines = story.iter();
    lines
        .map(|line| {
            if line.starts_with("off") {
                "off".to_owned()
            } else {
                line.clone()
            }
        })
        .collect()
}

/// "`init` goes through the same four steps for its controller."
#[test]
fn the_four_steps_after_a_crash() {
    for code in CRASHED {
        for is_limited in [false, true] {
            let mut started = Setup::good(2).limited(is_limited).start();
            let others = [
                "usb/2", "disk", "files", "keyboard", "screen", "shell/1", "log",
            ];
            let before = others.map(|name| started.number(name));
            let old = started.number("usb/1");
            for _ in 0..3 {
                let story = end(&mut started, "usb/1", code);
                assert_eq!(shorten(&story), four_steps(code), "{}", started.report());
                assert!(story.contains(&"off serve 1".to_owned()));
                assert!(story.contains(&"off reset 1".to_owned()));
            }
            assert_ne!(started.number("usb/1"), old);
            // "`usb/1` to `usb/8` | Nobody."
            assert_eq!(others.map(|name| started.number(name)), before);
            assert!(started.log().contains("usb/1"));
        }
    }
}

/// "If the reset fails, `init` leaves this driver stopped until the computer restarts, and writes
/// that to the log." Nothing makes it come back, also no new `pci`.
#[test]
fn a_reset_that_fails() {
    let fails: [Act; 7] = [
        exits(1),
        exits(2),
        exits(3),
        CRASHES,
        exits(1).late(9_000),
        HANGS,
        exits(0).late(10_500),
    ];
    for act in fails {
        for is_limited in [false, true] {
            let bad = Device::good().resets(&[act, exits(0)]);
            let setup = Setup::new(&[Device::good(), bad, Device::good()]);
            let mut started = setup.limited(is_limited).start();
            let program = started.number("usb/2");
            let story = end(&mut started, "usb/2", 101);
            assert!(!started.runs("usb/2"), "{act:?}: {}", started.report());
            assert_eq!(story.last().unwrap(), "back 2", "{}", started.report());
            // Without a limit, nobody can say that the RAM is free.
            let root = started.computer.root.server();
            assert_eq!(root.has_device(program), !is_limited);
            drop(root);
            let log = started.log();
            let last: Vec<_> = log.lines().filter(|line| line.contains("usb/2")).collect();
            assert!(last.len() >= 2, "{log}");
            for who in ["pci", "usb/1", "usb/3", "disk", "keyboard"] {
                started.end(who, 101);
                assert!(!started.runs("usb/2"), "{}", started.report());
                assert!(started.runs("usb/1") && started.runs("usb/3"));
            }
        }
    }
}

/// "The reset has 10 seconds instead of 30."
#[test]
fn a_slow_reset() {
    for after in [100, 5_000, 9_800] {
        let slow = Device::good().resets(&[exits(0).late(after)]);
        let mut started = Setup::new(&[slow]).start();
        end(&mut started, "usb/1", 101);
        started.wait(12_000);
        assert!(started.runs("usb/1"), "{after}: {}", started.report());
    }
}

/// "Otherwise a broken controller could use up all the places for drivers, which the disk needs
/// too." Eight controllers fail, and then the disk crashes again and again.
#[test]
fn broken_controllers_leave_the_disk_alone() {
    let broken = Device::good().resets(&[exits(1)]);
    let mut started = Setup::new(&vec![broken; 8]).start();
    for number in 1..=8 {
        started.end(&format!("usb/{number}"), 1);
    }
    for _ in 0..40 {
        started.end("disk", 101);
        assert!(started.runs("disk"), "{}", started.report());
    }
}

/// "If the driver has ended with the code 2, `init` calls `take_back`, leaves it stopped, and
/// writes that to the log […]. It also calls `device_is_off`."
#[test]
fn a_controller_that_usb_cannot_use() {
    for is_limited in [false, true] {
        let other = Device::good().serves(&[exits(2)]);
        let setup = Setup::new(&[Device::good(), other, Device::good()]);
        let mut started = setup.limited(is_limited).start();
        assert!(!started.runs("usb/2") && started.runs("usb/1") && started.runs("usb/3"));
        let story = started.story();
        let about: Vec<_> = story.iter().filter(|line| line.contains(" 2")).collect();
        let expected = ["serve 2", "end 2 2", "back 2", "off serve 2"];
        assert_eq!(about, expected, "{}", started.report());
        assert!(started.log().contains("usb/2"), "{}", started.report());
        // A new `pci` changes nothing, and there is no reset either.
        let before = started.story().len();
        started.end("pci", 101);
        let again = started.story_since(before);
        let runs = |line: &&String| line.ends_with("serve 2") || line.ends_with("reset 2");
        assert_eq!(again.iter().find(runs), None, "{again:?}");
        assert!(!started.runs("usb/2"));
    }
}

/// Later, long after the start, everything is the same.
#[test]
fn code_2_after_a_while() {
    let mut started = Setup::good(1).start();
    let story = end(&mut started, "usb/1", 2);
    assert_eq!(story, ["end 1 2", "back 1", "off serve 1"]);
}

/// "if no earlier driver of this controller has crashed since the last reset that worked": here,
/// one has crashed, but the reset has worked.
#[test]
fn code_2_after_a_crash_and_a_reset() {
    let device = Device::good().serves(&[CRASHES, exits(2)]);
    let started = Setup::new(&[device]).start();
    let story = started.story();
    let last = story.iter().filter(|line| line.contains(" 1"));
    let last: Vec<_> = last.map(String::as_str).collect();
    let tail = ["back 1", "serve 1", "end 1 2", "back 1", "off serve 1"];
    assert!(last.ends_with(&tail), "{}", started.report());
    // Nobody has a place among the drivers any more. The rules have checked that too.
    let offs = story.iter().filter(|line| line.starts_with("off")).count();
    assert_eq!(offs, 3, "{story:?}");
}

/// "If a program crashes 5 times within one minute, `init` leaves it […] stopped, and writes that
/// to the log."
#[test]
fn a_driver_that_crashes_again_and_again() {
    let bad = Device::good().serves(&[CRASHES]);
    let mut started = Setup::new(&[Device::good(), bad]).start();
    assert!(!started.runs("usb/2") && started.runs("usb/1"));
    let serves = |started: &Started| {
        let story = started.story();
        story.iter().filter(|line| *line == "serve 2").count()
    };
    assert_eq!(serves(&started), 5, "{}", started.report());
    for who in ["usb/1", "pci", "files"] {
        started.end(who, 101);
        assert_eq!(serves(&started), 5);
        assert!(started.runs("usb/1") && started.runs("shell/1"));
    }
}

/// Only the crashes of one controller count together.
#[test]
fn each_controller_has_its_own_count() {
    let bad = Device::good().serves(&[CRASHES, CRASHES, CRASHES, WORKS]);
    let started = Setup::new(&vec![bad; 6]).start();
    for number in 1..=6 {
        assert!(started.runs(&format!("usb/{number}")));
    }
}

/// One crash each minute never ends.
#[test]
fn slow_crashes_are_never_too_many() {
    let mut started = Setup::good(1).start();
    for _ in 0..40 {
        started.pass(20_000);
        started.end_now(&[("usb/1", 101)]);
        assert!(started.runs("usb/1"), "{}", started.report());
    }
}

/// "`pci` | `disk` and all `usb`, because nobody can switch their devices off otherwise."
#[test]
fn pci_ends() {
    for is_limited in [false, true] {
        let mut started = Setup::good(3).limited(is_limited).start();
        for _ in 0..3 {
            let story = end(&mut started, "pci", 101);
            for number in 0..=3 {
                // The code of an end comes behind the number.
                let is_own = |line: &&String| line.split(' ').nth(1) == Some(&number.to_string());
                let own: Vec<_> = story.iter().filter(is_own).collect();
                let [stop, back, reset, end, serve] = ["stop", "back", "reset", "end", "serve"]
                    .map(|step| format!("{step} {number}"));
                let expected = [stop, back.clone(), reset, end + " 0", back, serve];
                assert_eq!(own, expected.iter().collect::<Vec<_>>(), "{story:?}");
            }
            let position = |line: &str| story.iter().position(|other| other == line).unwrap();
            // "So it starts `disk` again before everything else, also before `usb`."
            for number in 1..=3 {
                assert!(position("serve 0") < position(&format!("reset {number}")));
            }
        }
        // It is no crash of theirs.
        for _ in 0..4 {
            started.end_now(&[("usb/1", 101)]);
        }
        assert!(started.runs("usb/1"));
    }
}

/// `pci` and drivers end together, so nobody knows which one `init` hears of first.
#[test]
fn pci_ends_together_with_others() {
    let names = ["usb/1", "usb/2", "disk", "files", "keyboard", "log"];
    for first in names {
        for code in [101, 0] {
            for order in [[first, "pci"], ["pci", first]] {
                let mut started = Setup::good(2).start();
                started.pass(60_000);
                started.end_now(&order.map(|who| (who, code)));
                for name in names {
                    assert!(started.runs(name), "{}", started.report());
                }
            }
        }
    }
    // The code 2 can get lost, and then the next driver says it again.
    let other = Device::good().serves(&[WORKS, exits(2)]);
    let mut started = Setup::new(&[other]).start();
    started.pass(60_000);
    started.end_now(&[("usb/1", 2), ("pci", 101)]);
    assert!(!started.runs("usb/1"), "{}", started.report());
}

/// "`keyboard` | `screen`, all terminals, all shells". The drivers for USB are not among them:
/// they connect again by themselves.
#[test]
fn servers_of_the_drivers_end() {
    let mut started = Setup::good(2).start();
    let before = [1, 2].map(|number| started.number(&format!("usb/{number}")));
    for who in [
        "keyboard", "log", "clock", "screen", "files", "disk", "power", "shell/1",
    ] {
        started.end(who, 101);
        let now = [1, 2].map(|number| started.number(&format!("usb/{number}")));
        assert_eq!(now, before, "{who}");
    }
}

/// "So it starts `disk` again before everything else, also before `usb`."
#[test]
fn the_disk_comes_first() {
    for ends in [
        vec![("usb/1", 101), ("disk", 101)],
        vec![("disk", 101), ("usb/2", 1), ("usb/1", 101)],
        vec![("usb/1", 2), ("disk", 101)],
        vec![("files", 101), ("usb/1", 101), ("disk", 101)],
    ] {
        let mut started = Setup::good(2).start();
        started.pass(60_000);
        let before = started.story().len();
        started.end_now(&ends);
        let story = started.story_since(before);
        let position = |line: &str| story.iter().position(|other| other == line);
        let disk = position("serve 0").unwrap();
        for line in ["reset 1", "reset 2", "serve 1", "serve 2"] {
            assert!(position(line).is_none_or(|other| disk < other), "{story:?}");
        }
        assert!(started.runs("disk") && started.runs("shell/1"));
    }
}

/// The disk crashes while `init` waits for the reset of a controller that hangs. Afterwards, both
/// are treated as if they were alone.
#[test]
fn the_disk_crashes_during_a_reset() {
    for (acts, comes_back) in [
        (vec![HANGS], false),
        // "That is no reset that has failed."
        (vec![HANGS, exits(0)], true),
        (vec![exits(0).late(3_000)], true),
    ] {
        let device = Device::good().resets(&acts);
        let mut started = Setup::new(&[device, Device::good()]).start();
        started.pass(60_000);
        let now = started.computer.notes.borrow().moments;
        // At any moment of the first second, and in the middle.
        for distance in [3, 10, 40, 100] {
            started.add_fault(now + distance, "disk", 101);
        }
        started.end_now(&[("usb/1", 101)]);
        started.wait(12_000);
        assert_eq!(started.runs("usb/1"), comes_back, "{}", started.report());
        assert!(started.runs("disk") && started.runs("usb/2") && started.runs("shell/4"));
    }
}

/// Ends of each kind at each moment of the start. The rules check everything.
#[test]
fn ends_at_each_moment_of_the_start() {
    let whole = Setup::good(2).start();
    let moments = whole.computer.notes.borrow().moments;
    assert!(moments > 30, "{moments}");
    drop(whole);
    for (who, code) in [
        ("usb/1", 101),
        ("usb/2", 2),
        ("pci", 101),
        ("disk", 101),
        ("keyboard", 101),
    ] {
        for moment in 0..moments {
            let setup = Setup::good(2).fault(moment, who, code);
            let started = setup.start();
            let is_over = code == 2 && !started.runs(who);
            assert!(started.runs(who) || is_over, "{}", started.report());
        }
    }
}

/// `pci`, the disk or the driver ends at each moment while a controller is reset.
#[test]
fn ends_at_each_moment_of_a_reset() {
    let count = {
        let mut started = Setup::good(2).start();
        started.pass(60_000);
        let before = started.computer.notes.borrow().moments;
        started.end_now(&[("usb/1", 101)]);
        let after = started.computer.notes.borrow().moments;
        after - before
    };
    assert!(count > 4, "{count}");
    for is_limited in [false, true] {
        for (who, code) in [
            ("pci", 101),
            ("disk", 101),
            ("usb/2", 101),
            ("usb/2", 2),
            ("usb/1", 1),
        ] {
            for distance in 0..count {
                let mut started = Setup::good(2).limited(is_limited).start();
                started.pass(60_000);
                let now = started.computer.notes.borrow().moments;
                started.add_fault(now + distance, who, code);
                started.end_now(&[("usb/1", 101)]);
                if who != "usb/1" {
                    assert!(started.runs("usb/1"), "{}", started.report());
                }
                if code != 2 {
                    assert!(started.runs("usb/2"), "{}", started.report());
                }
                assert!(started.runs("pci") && started.runs("disk"));
            }
        }
    }
}
