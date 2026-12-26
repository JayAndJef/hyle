//! Every order goes wrong once, and somebody changes the card at every command.

use protocol::disk::{Answer, DISK_FAILED, READ_ONLY, Request};

use super::gpt::{DISK, LINUX, OWN};
use super::paper::{Cache, Misstep, Part, Wrong};
use super::world::{BLOCKS, SERVED, UNSTORED, World, block, home, other, right, run, stick_with};

/// Writes three blocks, stores them, writes the first one again, and stores that. If the stick
/// loses its cache with each reset, and `flush` says that everything is stored, it must be.
/// Returns the answers to both `flush`, and how many lines are in the log.
fn check(prepare: impl FnOnce(&mut World)) -> ([bool; 2], usize) {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        world.driver().device(1).loses_cache = true;
        let files = world.files();
        for place in 0..3 {
            files.write(place, 1, place, 1);
        }
        files.ask(Request::Flush);
        files.then(|world| {
            if let Some(stored) = world.after_flush() {
                assert!((0..3).all(|number| block(&stored, number) == [1; 4_096]));
            }
        });
        for place in 0..3 {
            files.finish(place);
        }
        files.write(0, 1, 0, 2);
        files.ask(Request::Flush);
        files.then(|world| {
            if let Some(stored) = world.after_flush() {
                assert!(block(&stored, 0) == [2; 4_096]);
            }
        });
        prepare(&mut world);
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    let answers = world.files().answers();
    let flushes = [answers[3], answers[8]].map(|answer| answer == Ok(Answer::Flush));
    (flushes, world.log.len())
}

/// How many orders and commands there are until the server offers `disk`, and until the end.
fn count() -> ([usize; 2], [usize; 2]) {
    let world = World::with(home());
    run(&world);
    let mut world = world.borrow_mut();
    let start = (world.stick().orders, world.stick().commands.len());
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        for place in 0..3 {
            world.files().write(place, 1, place, 1);
        }
        world.files().ask(Request::Flush);
        world.files().write(0, 1, 3, 2);
        world.files().ask(Request::Flush);
    }
    run(&world);
    let mut world = world.borrow_mut();
    let end = (world.stick().orders, world.stick().commands.len());
    ([start.0, end.0], [start.1, end.1])
}

#[test]
fn every_order_fails_once() {
    let ([start, end], _) = count();
    assert!(end - start > 15);
    for order in start..end + 3 {
        for misstep in [
            Misstep::Line,
            Misstep::TooLong,
            Misstep::Refuses,
            Misstep::Short(5),
            Misstep::ShortSecretly(5),
            Misstep::Status(Wrong::Signature),
            Misstep::Status(Wrong::Number),
            Misstep::Status(Wrong::Length(4)),
            Misstep::Status(Wrong::Code(2)),
        ] {
            let ([_, _], lines) = check(|world| {
                world.stick().missteps.insert(order, misstep);
            });
            // One such error is no reason to give the stick up.
            assert_eq!(lines, 1, "{order} {misstep:?}");
        }
    }
}

#[test]
fn every_command_meets_a_reset() {
    let (_, [start, end]) = count();
    for command in start..end + 2 {
        // Also with other codes of the sense key 6, such as "the parameters have changed", and with
        // errors about an earlier command.
        for (form, key, code) in [
            (0x70, 6, 0x29),
            (0x70, 6, 0x2a),
            (0x70, 6, 0x3f),
            (0x71, 3, 0x0c),
            (0x73, 3, 0x0c),
            (0x71, 6, 0x2a),
        ] {
            let (flushes, lines) = check(|world| {
                world.stick().reasons_at.insert(command, (key, code));
                world.stick().forms_at.insert(command, form);
            });
            assert_eq!(lines, 1, "{command}");
            // The commands are three writes, the cache, a write, and the cache again. With 0x29,
            // the command is repeated, so it matters only if something is in the cache. After an
            // error about an earlier command, the next `flush` always fails.
            let is_harmless = code == 0x29 && [start, start + 4].contains(&command);
            let has_worked = flushes == [true, true];
            assert_eq!(
                has_worked,
                is_harmless || command >= end,
                "{command} {form:#x} {code:#x}"
            );
        }
    }
}

#[test]
fn two_failures_in_a_row_end_everything() {
    let ([start, _], _) = count();
    let ([first, _], lines) = check(|world| {
        // The second one comes when the table is read again, or in the repeated command.
        for order in start..start + 40 {
            world.stick().missteps.insert(order, Misstep::Line);
        }
    });
    assert!(!first);
    assert_eq!(lines, 2);
}

/// Changes the card at every command. The reader says only that somebody has reset it.
#[test]
fn another_card_gets_no_write() {
    let (_, [start, end]) = count();
    let mut moved = right();
    moved.entries[0].first += 8;
    let mut renamed = right();
    renamed.entries[0].id = LINUX;
    let mut shorter = right();
    shorter.entries[0].last -= 8;
    let cards = [
        other(),
        stick_with(&moved),
        stick_with(&renamed),
        stick_with(&shorter),
    ];
    for command in start..end {
        // If the partition is named, only the comparison notices another number of the disk.
        let wanted = [format!("boot-disk={DISK}"), format!("partition={OWN}")];
        for (card, wanted) in cards
            .iter()
            .flat_map(|card| wanted.iter().map(move |id| (card, id)))
        {
            let bytes = card.bytes.clone();
            let ([_, second], lines) = check(|world| {
                world.settings = format!("drivers=1 {wanted}");
                world.driver().delay = 3;
                world.later(0, move |world| change_at(world, command, bytes));
            });
            assert_eq!((second, lines), (false, 2), "{command}");
        }
    }
}

/// Changes the card between two commands, as soon as the stick has got so many.
fn change_at(world: &mut World, command: usize, mut bytes: Vec<u8>) {
    let stick = world.stick();
    if stick.commands.len() < command || stick.parts.last() != Some(&Part::Status) {
        return world.later(1, move |world| change_at(world, command, bytes));
    }
    bytes.resize(stick.bytes.len(), 0);
    stick.bytes = bytes;
    let next = stick.commands.len();
    stick.reasons_at.insert(next, (6, 0x29));
    world.driver().device(1).loses_cache = false;
    forbid_writes(world);
}

/// Forbids every write as soon as the reader has said that something has happened.
fn forbid_writes(world: &mut World) {
    let stick = world.stick();
    if stick.reasons_at.is_empty() {
        stick.writable = 0..0;
    } else {
        world.later(1, forbid_writes);
    }
}

/// The commands and answers of a server, from a certain moment on.
struct Later {
    commands: Vec<u8>,
    answers: Vec<Result<Answer, protocol::Error>>,
    lines: usize,
}

/// Writes a block. Then something happens to the stick, which loses its cache and says this at the
/// next command: a read, which comes before two `flush`.
fn check_loss(form: u8, key: u8, code: u8) -> Later {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        let files = world.files();
        files.write(0, 1, 0, 7);
        files.finish(0);
        files.then(move |world| {
            let stick = world.stick();
            stick.bytes = stick.stored.clone().unwrap();
            stick.commands.clear();
            stick.reasons_at.insert(0, (key, code));
            stick.forms_at.insert(0, form);
        });
        files.read(1, 1, 1);
        files.finish(1);
        files.ask(Request::Flush);
        files.ask(Request::Flush);
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    let commands = &world.stick().commands;
    let commands = commands.iter().map(|command| command[0]).collect();
    Later {
        commands,
        answers: world.files().answers()[3..].to_vec(),
        lines: world.log.len(),
    }
}

/// The commands with which the server reads the table again.
const TABLE: [u8; 10] = [0x28; 10];

#[test]
fn an_error_about_an_earlier_command_is_the_loss_of_a_write() {
    for (form, key, code) in [
        (0x71, 3, 0x0c),
        (0x73, 3, 0x0c),
        (0x71, 5, 0x21),
        (0x71, 4, 0),
        (0x71, 6, 0x2a),
    ] {
        let later = check_loss(form, key, code);
        // The read has nothing to do with it, and is repeated.
        let failed = Err(DISK_FAILED);
        assert_eq!(
            later.answers,
            [Ok(Answer::Finish), failed, Ok(Answer::Flush)],
            "{form:#x} {key}"
        );
        // The reason, the table, the read, and the cache twice.
        let expected = [&[0x28, 3][..], &TABLE, &[0x28, 0x35, 0x35]].concat();
        assert_eq!(later.commands, expected);
        assert_eq!(later.lines, 1);
    }
}

/// Something happens to a stick after a `flush` that has worked. Returns whether the next ones work.
fn after_a_flush(cache: Cache, reason: Option<(u8, u8, u8)>, is_bad: bool) -> Vec<bool> {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        world.stick().cache = cache;
        if is_bad {
            world.stick().bad.insert(64 + 8 * 5);
        }
        let files = world.files();
        files.write(0, 1, 0, 7);
        files.finish(0);
        files.ask(Request::Flush);
        // These change nothing. If the write fails, `flush` says so.
        files.ask(Request::Flush);
        files.write(5, 1, 0, 1);
        files.finish(0);
        files.ask(Request::Flush);
        for _ in 0..2 {
            files.then(move |world| {
                let stick = world.stick();
                let next = stick.commands.len();
                if let Some((form, key, code)) = reason {
                    stick.reasons_at.insert(next, (key, code));
                    stick.forms_at.insert(next, form);
                }
            });
            files.read(1, 1, 1);
            files.finish(1);
            files.ask(Request::Flush);
            files.ask(Request::Flush);
        }
    }
    assert_eq!(run(&world), SERVED);
    let answers = world.borrow_mut().files().answers();
    let flushes = answers
        .iter()
        .filter(|answer| !matches!(answer, Ok(Answer::BeginRead | Answer::BeginWrite)));
    let flushes: Vec<_> = flushes.map(Result::is_ok).collect();
    assert_eq!(flushes[..5], [true, true, true, !is_bad, !is_bad]);
    // Without the reads.
    let [_, first, second, _, third, fourth] = flushes[5..] else {
        panic!("{flushes:?}");
    };
    vec![first, second, third, fourth]
}

#[test]
fn a_loss_after_a_flush_that_has_worked() {
    let (late, restarted) = (Some((0x71, 3, 0x0c)), Some((0x70, 6, 0x29)));
    for is_bad in [false, true] {
        let after = |cache, reason| after_a_flush(cache, reason, is_bad);
        for cache in [Cache::Stores, Cache::Unknown, Cache::Refuses] {
            // Each error about an earlier command counts, but only once.
            assert_eq!(after(cache, late), [false, true, false, true], "{cache:?}");
            assert_eq!(after(cache, None), [true; 4]);
        }
        // What the cache has stored survives a restart. Without the command, that is nothing, and
        // the first failure says so for all writes until then.
        assert_eq!(after(Cache::Stores, restarted), [true; 4]);
        let expected = [false, true, true, true];
        assert_eq!(after(Cache::Unknown, restarted), expected);
        assert_eq!(after(Cache::Hangs, restarted), expected);
    }
}

#[test]
fn a_question_for_the_reason_that_fails() {
    // The stick needs a reset then, and nobody knows how the read has ended.
    for misstep in [Misstep::Refuses, Misstep::Line, Misstep::TooLong] {
        let world = World::with(home());
        {
            let mut world = world.borrow_mut();
            let files = world.files();
            files.then(move |world| {
                let stick = world.stick();
                stick.reasons_at.insert(stick.commands.len(), (3, 0x11));
                // The command, its data, clearing the endpoint, the status, and then the question.
                stick.missteps.insert(stick.orders + 4, misstep);
            });
            files.read(1, 1, 1);
            files.finish(1);
            files.ask(Request::Flush);
        }
        assert_eq!(run(&world), SERVED);
        let mut world = world.borrow_mut();
        assert_eq!(world.stick().missteps.len(), 0);
        assert_eq!(world.stick().resets, 1, "{misstep:?}");
        let expected = [Ok(Answer::BeginRead), Ok(Answer::Finish), Ok(Answer::Flush)];
        assert_eq!(world.files().answers(), expected, "{misstep:?}");
    }
}

#[test]
fn a_reason_that_nobody_can_read_can_be_the_loss_of_a_write() {
    // The form 0x72 is another one than Hyle has asked for.
    for form in [0, 0x72] {
        let later = check_loss(form, 3, 0x11);
        let failed = Err(DISK_FAILED);
        assert_eq!(later.answers, [failed, failed, Ok(Answer::Flush)]);
        let expected = [&[0x28, 3][..], &TABLE, &[0x35, 0x35]].concat();
        assert_eq!(later.commands, expected);
        assert_eq!(later.lines, 1);
    }
}

#[test]
fn another_card_is_the_end_in_every_form() {
    for (form, key, code) in [
        (0x70, 6, 0x28),
        (0x71, 6, 0x28),
        (0x73, 6, 0x28),
        (0x71, 2, 0x3a),
    ] {
        let later = check_loss(form, key, code);
        assert_eq!(later.answers, [Err(DISK_FAILED); 3]);
        assert_eq!((later.commands, later.lines), (vec![0x28, 3], 2));
    }
}

#[test]
fn one_command_is_repeated_8_times_at_most() {
    for (form, key, code) in [(0x70, 6, 0x29), (0x71, 3, 0x0c)] {
        for (times, has_worked) in [(8, true), (9, false)] {
            let world = World::with(home());
            {
                let mut world = world.borrow_mut();
                let files = world.files();
                files.then(move |world| {
                    let stick = world.stick();
                    stick.commands.clear();
                    for round in 0..times {
                        // The write, the reason, and the table.
                        stick.reasons_at.insert(round * 12, (key, code));
                        stick.forms_at.insert(round * 12, form);
                    }
                });
                files.write(0, 1, 0, 7);
                files.finish(0);
                files.read(0, 1, 0);
            }
            assert_eq!(run(&world), SERVED);
            let mut world = world.borrow_mut();
            let answers = world.files().answers();
            assert_eq!(answers[1] == Ok(Answer::Finish), has_worked, "{form:#x}");
            // Only this request has failed.
            assert_eq!(answers[2], Ok(Answer::BeginRead));
            assert_eq!(world.stick().count(0x2a), 9);
            assert_eq!(world.log.len(), 1);
        }
    }
}

#[test]
fn a_stick_that_becomes_protected() {
    for form in [0x70, 0x71] {
        let world = World::with(home());
        {
            let mut world = world.borrow_mut();
            let files = world.files();
            files.then(move |world| {
                let stick = world.stick();
                let next = stick.commands.len();
                stick.reasons_at.insert(next, (7, 0x27));
                stick.forms_at.insert(next, form);
            });
            files.write(0, 1, 0, 7);
            files.finish(0);
            files.ask(Request::Size);
            files.write(0, 1, 0, 7);
            files.read(0, 1, 0);
            files.finish(0);
        }
        assert_eq!(run(&world), SERVED);
        let mut world = world.borrow_mut();
        let size = Answer::Size {
            blocks: BLOCKS,
            is_writable: false,
        };
        assert_eq!(
            world.files().answers()[1..],
            [
                Err(DISK_FAILED),
                Ok(size),
                Err(READ_ONLY),
                Ok(Answer::BeginRead),
                Ok(Answer::Finish)
            ]
        );
        assert_eq!(world.stick().count(0x2a), 1);
    }
}

#[test]
fn sticks_without_the_command_for_the_cache() {
    // The stick shows before the first request what it can do. So no `flush` fails.
    for cache in [
        Cache::Unknown,
        Cache::Hangs,
        Cache::Refuses,
        Cache::LosesStep(2),
    ] {
        let world = World::with(home());
        {
            let mut world = world.borrow_mut();
            // However long the search takes.
            world.driver().never_looks = true;
            world.later(15_000, |world| world.driver().never_looks = false);
            world.stick().cache = cache;
            let files = world.files();
            for byte in [1, 2] {
                files.write(0, 1, 0, byte);
                files.ask(Request::Flush);
                files.then(move |world| {
                    let contents = world.after_flush().unwrap();
                    assert!(block(&contents, 0) == [byte; 4_096]);
                });
                files.finish(0);
            }
        }
        assert_eq!(run(&world), SERVED);
        let mut world = world.borrow_mut();
        let answers = world.files().answers();
        let expected = [
            Ok(Answer::BeginWrite),
            Ok(Answer::Flush),
            Ok(Answer::Finish),
        ];
        assert_eq!(answers, [expected, expected].concat(), "{cache:?}");
        assert_eq!(world.log[1..], [UNSTORED]);
    }
}

#[test]
fn a_cache_that_has_worked_must_go_on_working() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        let files = world.files();
        files.ask(Request::Flush);
        files.then(|world| world.stick().cache = Cache::Hangs);
        files.ask(Request::Flush);
        files.ask(Request::Size);
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    assert_eq!(
        world.files().answers(),
        [Ok(Answer::Flush), Err(DISK_FAILED), Err(DISK_FAILED)]
    );
    assert_eq!(world.stick().count(0x35), 4);
}

/// `docs/design/stick-disk.md` shows these commands and answers.
#[test]
fn the_example_of_the_design_page_is_true() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        let files = world.files();
        files.write(2, 1, 0, 1);
        files.finish(0);
        files.then(|world| {
            // The command, its data, and then the status.
            let stick = world.stick();
            stick.missteps.insert(stick.orders + 2, Misstep::TooLong);
            stick.commands.clear();
        });
        files.write(3, 1, 1, 1);
        files.finish(1);
        files.ask(Request::Flush);
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    let commands = world.stick().commands.iter();
    let commands: Vec<_> = commands
        .map(|command| (command[0], command[5], command[8]))
        .collect();
    // The list is read twice: once for its checksum, and once for its entries.
    let list = [2, 10, 18, 26].map(|first| (0x28, first, 8));
    let table = [&[(0x28, 0, 1), (0x28, 1, 1)][..], &list, &list].concat();
    let expected = [&[(0x2a, 88, 8)][..], &table, &[(0x2a, 88, 8), (0x35, 0, 0)]];
    assert_eq!(commands, expected.concat());
    assert_eq!(world.stick().resets, 1);
    assert_eq!(
        world.files().answers()[3..],
        [Ok(Answer::Finish), Err(DISK_FAILED)]
    );
}
