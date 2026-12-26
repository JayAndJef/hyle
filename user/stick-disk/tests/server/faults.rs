//! Every order goes wrong once, and somebody changes the card at every command.

use std::cell::RefCell;
use std::rc::Rc;

use protocol::disk::{Answer, DISK_FAILED, Request};

use super::gpt::{DISK, LINUX, OWN};
use super::paper::{Cache, Misstep, Part, Wrong};
use super::world::{SERVED, World, block, home, other, right, run, stick_with};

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
        // Also with other codes of the sense key 6, such as "the parameters have changed".
        for code in [0x29, 0x2a, 0x3f] {
            let (flushes, lines) = check(|world| {
                world.stick().reasons_at.insert(command, (6, code));
            });
            assert_eq!(lines, 1, "{command}");
            // The commands are three writes, the cache, a write, and the cache again. With 0x29,
            // the command is repeated, so it matters only if something is in the cache.
            let is_harmless = code == 0x29 && [start, start + 4].contains(&command);
            let has_worked = flushes == [true, true];
            assert_eq!(
                has_worked,
                is_harmless || command >= end,
                "{command} {code:#x}"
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

#[test]
fn sticks_without_the_command_for_the_cache() {
    // The stick shows before the first request what it can do. So no `flush` fails.
    for cache in [
        Cache::Unknown,
        Cache::Hangs,
        Cache::Refuses,
        Cache::LosesStep(2),
    ] {
        let (flushes, lines) = check_cache(cache);
        assert_eq!((flushes, lines), ([true, true], 1), "{cache:?}");
    }
}

#[test]
fn a_late_search_leaves_the_first_command_for_the_cache_to_flush() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        world.driver().never_looks = true;
        world.later(10_500, |world| {
            assert_eq!(world.stick().count(0x35), 0);
            world.driver().never_looks = false;
        });
    }
    let (flushes, lines) = check_flushes(&world, Cache::Hangs);
    // The stick needs a reset after the first write.
    assert_eq!((flushes, lines), ([false, true], 1));
}

fn check_cache(cache: Cache) -> ([bool; 2], usize) {
    check_flushes(&World::with(home()), cache)
}

/// Writes and stores the same block twice. Returns whether each `flush` has worked, and how many
/// lines are in the log. The stick gets only one command for the cache.
fn check_flushes(world: &Rc<RefCell<World>>, cache: Cache) -> ([bool; 2], usize) {
    {
        let mut world = world.borrow_mut();
        world.stick().cache = cache;
        let files = world.files();
        for byte in [1, 2] {
            files.write(0, 1, 0, byte);
            files.ask(Request::Flush);
            files.finish(0);
        }
    }
    assert_eq!(run(world), SERVED);
    let mut world = world.borrow_mut();
    assert_eq!(world.stick().count(0x35), 1);
    let answers = world.files().answers();
    assert!(
        [2, 5]
            .iter()
            .all(|place| answers[*place] == Ok(Answer::Finish))
    );
    let flushes = [answers[1], answers[4]].map(|answer| answer == Ok(Answer::Flush));
    (flushes, world.log.len())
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
