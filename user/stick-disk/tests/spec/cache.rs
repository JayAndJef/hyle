//! "Before it offers `disk`, it finds out whether the chosen stick knows SYNCHRONIZE CACHE."

use protocol::disk::READ_ONLY;
use stick_disk::End;

use crate::driver::{Driver, Handle};
use crate::files::Files;
use crate::finding::{UNKNOWN, home, photos};
use crate::stick::*;
use crate::world::{MS, Over, boot_disk, run_with};

const NEVER_STORED: &str =
    "WARN stick-disk: the stick does not say when files are stored, so a power cut can damage them";

/// Starts with a stick, whose driver says after so many thousandths of a second that it has looked.
/// If the stick is chosen, everything must work.
fn start(look: u64, change: impl FnOnce(&mut Stick)) -> (Over, Handle) {
    run(look, change, true)
}

/// The same, for a stick that can perhaps only be read.
fn run(look: u64, change: impl FnOnce(&mut Stick), is_writable: bool) -> (Over, Handle) {
    let (sender, receiver) = std::sync::mpsc::channel();
    let over = run_with(boot_disk(), 1, |world| {
        let driver = Driver::new(&world, 51);
        let mut stick = home(world.judge());
        change(&mut stick);
        let stick = driver.plug(stick);
        sender.send(stick.clone()).unwrap();
        async move {
            world.sleep_until(look).await;
            driver.look();
            let files = Files::start(&world, &stick).await;
            if !is_writable {
                assert_eq!(files.size().await, Ok((100, false)));
                assert_eq!(files.write(0, 1).await, Err(READ_ONLY));
                files.read(0, 16).await.unwrap();
                return files.flush().await.unwrap();
            }
            for _ in 0..3 {
                files.assert_works().await;
            }
        }
    });
    (over, receiver.recv().unwrap())
}

/// Returns how many commands for the cache a stick has got before the service was there, and after.
fn syncs(over: &Over, stick: &Handle) -> (usize, usize) {
    let offered = over.world.judge().offered().expect("it is not chosen");
    let stick = stick.borrow();
    let all = stick
        .commands
        .iter()
        .filter(|command| command.code == SYNCHRONIZE);
    let (before, after): (Vec<_>, Vec<_>) = all.partition(|command| command.at <= offered);
    (before.len(), after.len())
}

/// When the service was there, in thousandths of a second.
fn offered(over: &Over) -> u64 {
    over.world.judge().offered().expect("it is not chosen") / MS
}

/// "Carries it out: it knows the command." And this "is never left out".
#[test]
fn it_always_asks_first() {
    for look in [0, 9_500, 10_500, 19_800] {
        let (over, stick) = start(look, |_| {});
        assert_eq!(syncs(&over, &stick), (1, 3), "{look}");
        assert_eq!(over.world.count_lines("WARN"), 0);
        assert!(offered(&over) < look + 100);
    }
}

/// "Says that it does not know it: never gets it again. Refuses it in a way that needs a reset,
/// without saying why: recovers, reads the table again, and tries once more."
#[test]
fn a_stick_that_does_not_know_the_command() {
    for (cache, attempts, resets) in [(Cache::Unknown, 1, 0), (Cache::Refuses, 2, 2)] {
        for look in [0, 19_800] {
            let (over, stick) = start(look, |stick| stick.cache = cache);
            assert_eq!(syncs(&over, &stick), (attempts, 0), "{cache:?}");
            assert_eq!(stick.borrow().resets.len(), resets, "{cache:?}");
            over.world.assert_line(NEVER_STORED);
        }
    }
}

/// One attempt that is refused shows nothing.
#[test]
fn a_stick_that_refuses_the_command_once() {
    let (over, stick) = start(0, |stick| {
        stick.fail(SYNCHRONIZE, 0, 1, Trouble::RefuseCommand);
    });
    assert_eq!(syncs(&over, &stick), (2, 3));
    assert_eq!(over.world.count_lines(NEVER_STORED), 0);
}

/// What can happen to the question for the reason.
const NO_REASONS: [Trouble; 9] = [
    Trouble::RefuseCommand,
    Trouble::Line(Part::Command),
    Trouble::Line(Part::Data),
    Trouble::Line(Part::Status),
    Trouble::Lost(Part::Status),
    Trouble::Hang(Part::Command),
    Trouble::Hang(Part::Status),
    Trouble::WrongNumber,
    Trouble::Fail((4, 0x44)),
];

/// "Reports a failure, and then does not say what it was: this shows nothing about the command."
#[test]
fn a_question_for_the_reason_that_fails() {
    for trouble in NO_REASONS {
        // The stick has a cache, and says something wrong once.
        let (over, stick) = start(0, |stick| {
            stick.fail(SYNCHRONIZE, 0, 1, Trouble::Fail(UNKNOWN_COMMAND));
            stick.fail(REQUEST_SENSE, 0, 1, trouble);
        });
        assert_eq!(syncs(&over, &stick), (2, 3), "{trouble:?}");
        assert_eq!(over.world.count_lines(NEVER_STORED), 0, "{trouble:?}");

        // It really does not know the command, and says so at the second attempt.
        let (over, stick) = start(0, |stick| {
            stick.cache = Cache::Unknown;
            stick.fail(REQUEST_SENSE, 0, 1, trouble);
        });
        assert_eq!(syncs(&over, &stick), (2, 0), "{trouble:?}");
        over.world.assert_line(NEVER_STORED);

        // "If the same comes again, the stick counts as unknown."
        let (over, stick) = start(0, |stick| {
            stick.cache = Cache::Unknown;
            stick.fail(REQUEST_SENSE, 0, 1_000, trouble);
        });
        assert_unused(&over, &format!("{trouble:?}"));
        assert_eq!(over.world.count_lines(NEVER_STORED), 0, "{trouble:?}");
        assert_eq!(stick.borrow().count(SYNCHRONIZE), 2, "{trouble:?}");
    }
}

/// An answer to the question that is too short, or that says nothing, is no reason either.
#[test]
fn a_reason_that_says_nothing() {
    for trouble in [Trouble::Less(18), Trouble::Less(17), Trouble::Less(16)] {
        for times in [1, 1_000] {
            let (over, stick) = start(0, |stick| {
                stick.fail(SYNCHRONIZE, 0, times, Trouble::Fail(UNKNOWN_COMMAND));
                stick.fail(REQUEST_SENSE, 0, times, trouble);
            });
            assert_eq!(over.world.count_lines(NEVER_STORED), 0, "{trouble:?}");
            if times == 1 {
                // It has a second attempt, and that one works.
                assert_eq!(over.end, None, "{trouble:?}");
                assert!(stick.borrow().count(SYNCHRONIZE) >= 2, "{trouble:?}");
            } else {
                // "If the same comes again, the stick counts as unknown."
                assert_unused(&over, &format!("{trouble:?}"));
                assert_eq!(stick.borrow().count(SYNCHRONIZE), 2, "{trouble:?}");
            }
        }
    }
}

/// "Does not answer within 3 seconds: recovers, reads the table again, and tries once more. If the
/// second attempt ends in the same way, the stick does not know the command."
#[test]
fn a_stick_that_hangs_at_the_command() {
    for look in [0, 19_800] {
        let (over, stick) = start(look, |stick| stick.cache = Cache::Hangs);
        assert_eq!(syncs(&over, &stick), (2, 0));
        over.world.assert_line(NEVER_STORED);
        let time = offered(&over) - look;
        assert!((5_900..6_300).contains(&time), "{time}");
        assert!(
            stick.borrow().count(READ) > 6,
            "it has not read the table again"
        );
    }
}

/// Both sides of the 3 seconds. A stick that is only slow once keeps its command.
#[test]
fn a_stick_that_is_slow_once() {
    for (time, count) in [(2_800, 1), (3_200, 2)] {
        for part in [Part::Command, Part::Status] {
            let (over, stick) = start(0, |stick| {
                stick.fail(SYNCHRONIZE, 0, 1, Trouble::Slow(part, time));
            });
            assert_eq!(syncs(&over, &stick), (count, 3), "{time}");
            assert_eq!(over.world.count_lines(NEVER_STORED), 0);
        }
    }
}

/// "Says with the sense key 6 that it has started again, or that something else has changed: the
/// same, once." The stick checks that the table is read again in between.
#[test]
fn a_stick_that_has_started_again() {
    for sense in [RESTARTED, OTHER_ATTENTION] {
        let (over, stick) = start(0, |stick| {
            stick.fail(SYNCHRONIZE, 0, 1, Trouble::Fail(sense));
        });
        assert_eq!(syncs(&over, &stick), (2, 3), "{sense:x?}");
        assert_eq!(over.world.count_lines(NEVER_STORED), 0);
    }
}

/// "Says that it is protected against writing: it knows the command, and can only be read."
#[test]
fn a_protected_stick_knows_the_command() {
    let (over, stick) = run(
        0,
        |stick| {
            stick.fail(SYNCHRONIZE, 0, 1, Trouble::Fail(PROTECTED));
        },
        false,
    );
    assert_eq!(over.end, None);
    assert_eq!(over.world.count_lines(NEVER_STORED), 0);
    over.world
        .assert_line("stick-disk: /home is on the stick 0781:5567, 0 MiB, only for reading");
    assert_eq!(stick.borrow().count(WRITE), 0);
}

/// Every reason for a second attempt. Each one is what a stick says or does at SYNCHRONIZE CACHE,
/// and perhaps at the question that comes after it.
type Reason = (&'static str, Trouble, Option<Trouble>);

const REASONS: [Reason; 7] = [
    ("refused", Trouble::RefuseCommand, None),
    ("silent", Trouble::Hang(Part::Status), None),
    ("started again", Trouble::Fail(RESTARTED), None),
    ("something else", Trouble::Fail(OTHER_ATTENTION), None),
    ("earlier", Trouble::Deferred(0x71, (3, 0x0c)), None),
    ("damaged", Trouble::Line(Part::Status), None),
    (
        "no reason",
        Trouble::Fail((3, 0x0c)),
        Some(Trouble::RefuseCommand),
    ),
];

/// Starts with a stick that has a cache, and at which these things happen one after the other.
fn start_with(reasons: &[Reason]) -> (Over, Handle) {
    start(0, |stick| {
        // Two of the reasons can show that it does not know the command. Then it must not have one.
        let shows = |name: &str| reasons.iter().filter(|reason| reason.0 == name).count() > 1;
        if shows("refused") || shows("silent") {
            stick.cache = Cache::Unknown;
        }
        let mut questions = 0;
        for (number, (_, trouble, question)) in reasons.iter().enumerate() {
            stick.fail(SYNCHRONIZE, number, 1, *trouble);
            if let Some(question) = question {
                stick.fail(REQUEST_SENSE, questions, 1, *question);
            }
            let asks = matches!(trouble, Trouble::Fail(_) | Trouble::Deferred(..));
            questions += usize::from(asks);
        }
    })
}

/// "Each of these reasons has a second attempt of its own."
#[test]
fn every_reason_has_its_own_second_attempt() {
    let check = |reasons: &[Reason]| {
        let (over, stick) = start_with(reasons);
        let expected = (reasons.len() + 1, 3);
        assert_eq!(syncs(&over, &stick), expected, "{reasons:?}");
        assert_eq!(over.world.count_lines(NEVER_STORED), 0, "{reasons:?}");
    };
    check(&REASONS);
    for first in REASONS {
        check(&[first]);
        for second in REASONS.into_iter().filter(|second| second.0 != first.0) {
            check(&[first, second]);
        }
    }
}

/// "If the same comes again", there is no third attempt, also not if something else has happened in
/// between.
#[test]
fn the_same_reason_twice_is_enough() {
    for reason in REASONS {
        for other in [None, REASONS.into_iter().find(|other| other.0 != reason.0)] {
            let mut reasons = Vec::from([reason]);
            reasons.extend(other);
            reasons.push(reason);
            let (over, stick) = start_with(&reasons);
            let attempts = stick.borrow().count(SYNCHRONIZE);
            assert_eq!(attempts, reasons.len(), "{reasons:?}");
            if matches!(reason.0, "refused" | "silent") {
                over.world.assert_line(NEVER_STORED);
            } else {
                assert_unused(&over, reason.0);
                assert_eq!(over.world.count_lines(NEVER_STORED), 0, "{reasons:?}");
            }
        }
    }
}

fn assert_unused(over: &Over, what: &str) {
    assert_eq!(over.end, Some(End::NoStick), "{what}");
    over.world.assert_line(UNKNOWN);
}

/// "Says something else: it counts as unknown, and no stick is used."
#[test]
fn a_stick_that_cannot_store_anything() {
    for sense in [(3, 0x0c), (4, 0x44), (0xb, 0), (1, 0)] {
        let (over, _) = start(0, |stick| {
            stick.fail(SYNCHRONIZE, 0, 1_000, Trouble::Fail(sense));
        });
        assert_unused(&over, &format!("{sense:x?}"));
    }
}

/// Twice in a row, sense key 6 is no answer to the question. Whatever happens, the server must not
/// say that the stick does not know the command: it has a cache, and could lose files.
#[test]
fn a_stick_that_has_a_cache_is_never_said_to_have_none() {
    let troubles = [
        Trouble::Fail(RESTARTED),
        Trouble::Fail(OTHER_ATTENTION),
        Trouble::Line(Part::Command),
        Trouble::Line(Part::Status),
        Trouble::Lost(Part::Status),
        Trouble::Deferred(0x71, (3, 0x0c)),
        Trouble::Deferred(0x73, UNKNOWN_COMMAND),
        Trouble::Fail(NOT_READY_YET),
        Trouble::Fail(CARD_CHANGED),
        Trouble::Fail(NO_CARD),
    ];
    for trouble in troubles {
        for times in [1, 2, 1_000] {
            // `start` checks every promise of `flush` if the stick is chosen.
            let (over, stick) = start(0, |stick| stick.fail(SYNCHRONIZE, 0, times, trouble));
            let lines = over.world.count_lines(NEVER_STORED);
            assert_eq!(lines, 0, "{trouble:?} {times} times");
            if times == 1_000 {
                assert_unused(&over, &format!("{trouble:?}"));
            }
            let count = stick.borrow().count(SYNCHRONIZE);
            println!(
                "{trouble:?} {times} times: {:?}, {count} attempts",
                over.end
            );
        }
    }
}

/// "A stick that is only busy does not answer to reading either, and then counts as unknown."
#[test]
fn a_busy_stick_is_unknown() {
    for look in [0, 19_800] {
        let (over, stick) = start(look, |stick| {
            stick.fail(SYNCHRONIZE, 0, 1, Trouble::Hang(Part::Status));
            stick.fail(READ_TABLE, 0, 1_000, Trouble::Hang(Part::Data));
        });
        assert_unused(&over, "busy");
        assert_eq!(stick.borrow().count(SYNCHRONIZE), 1);
        assert!(over.at < (look + 10_100) * MS, "{}", over.at);
    }
}

/// "This has 10 seconds in addition to the 20. If they are over, no stick is used." From both
/// sides: 3 seconds without an answer, a slow table, and then the second attempt.
#[test]
fn all_of_this_has_ten_seconds() {
    for look in [0, 19_800] {
        for (table, is_ok) in [(4_000, true), (8_000, false)] {
            let (over, _) = start(look, |stick| {
                stick.fail(SYNCHRONIZE, 0, 1, Trouble::Hang(Part::Status));
                stick.fail(SYNCHRONIZE, 1, 1, Trouble::Slow(Part::Status, 2_500));
                stick.fail(READ_TABLE, 0, 1, Trouble::Slow(Part::Data, table));
            });
            assert_eq!(over.end.is_none(), is_ok, "{look} {table}");
            if !is_ok {
                assert!(over.at < (look + 10_100) * MS, "{}", over.at);
            }
        }
    }
}

/// The recovery fails, or the table is another one afterwards.
#[test]
fn a_stick_that_is_lost_while_it_is_asked() {
    let (over, _) = start(0, |stick| {
        stick.fail(SYNCHRONIZE, 0, 1, Trouble::Hang(Part::Status));
        stick.can_reset = false;
    });
    assert_eq!(over.end, Some(End::NoStick));
    let (over, _) = start(0, |stick| {
        stick.fail(SYNCHRONIZE, 0, 1, Trouble::Hang(Part::Status));
        let mut image = crate::image::Image::new(512);
        image.home().first += 8;
        stick.swap_later(image.build());
    });
    assert_eq!(over.end, Some(End::NoStick));
}

/// Somebody pulls the stick out while it is asked, or its driver ends. Other sticks wait meanwhile.
#[test]
fn a_stick_that_leaves_while_it_is_asked() {
    for is_pulled in [false, true] {
        let over = run_with(boot_disk(), 1, |world| {
            let driver = Driver::new(&world, 51);
            driver.plug(photos(world.judge()));
            let mut stick = home(world.judge());
            stick.fail(SYNCHRONIZE, 0, 1, Trouble::Slow(Part::Status, 2_000));
            let stick = driver.plug(stick);
            driver.look();
            async move {
                world.sleep(1_000).await;
                if is_pulled {
                    driver.pull(&stick);
                } else {
                    driver.end();
                }
                world.offered().await;
            }
        });
        assert_eq!(over.end, Some(End::NoStick));
        assert!(over.at < 1_100 * MS, "{}", over.at);
    }
}
