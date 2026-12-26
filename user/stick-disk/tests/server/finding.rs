//! The search for the stick. Each line of the tables in `docs/spec/stick-disk.md` has a test.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::OnceLock;

use partitions::Wanted;
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::disk::{Answer, READ_ONLY, Request};
use protocol::usb_devices::Task;
use stick_disk::{End, Settings, Useless};

use super::gpt::{DISK, LINUX, OWN};
use super::paper::{Cache, Misstep, Stick, Way, Wrong};
use super::world::{
    BLOCKS, DRIVER, SERVED, START, UNSTORED, World, block, home, other, right, run, sized_stick,
    stick_with,
};

const HOME: &str = "stick-disk: /home is on the stick 0781:5567, 1 MiB";
const NONE: &str = "stick-disk: no stick has a partition for /home";
const TWO: &str = "WARN stick-disk: two sticks fit, so Hyle uses none of them for /home";
const UNREADABLE: &str =
    "WARN stick-disk: the stick 0781:5567 cannot be read, so Hyle uses none for /home";
const DRIVERS: &str =
    "WARN stick-disk: a driver for USB does not answer, so Hyle uses no stick for /home";
const NOT_USED: &str = "WARN stick-disk: Hyle does not use the stick 0781:5567 for /home: ";

/// Runs the server with these sticks at one driver, and returns how it ends, and its log.
fn find(sticks: impl IntoIterator<Item = Stick>) -> (End, Vec<String>) {
    let world = World::new();
    for (number, stick) in (1..).zip(sticks) {
        world.borrow_mut().driver().plug(number, stick);
    }
    let end = run(&world);
    let log = world.borrow().log.clone();
    (end, log)
}

/// Does the same, and expects that no stick is used.
fn find_none(sticks: impl IntoIterator<Item = Stick>) -> Vec<String> {
    let (end, log) = find(sticks);
    assert_eq!((end, end.code()), (End::NoStick, 2));
    log
}

#[test]
fn the_right_stick_is_used_and_the_others_are_passed_on() {
    let world = World::new();
    {
        let mut world = world.borrow_mut();
        world.driver().plug(1, home());
        world.driver().plug(2, other());
        world
            .driver()
            .plug(3, Stick::new(vec![0; 51_200], 512, 0..0));
        // Afterwards, it wants no other, not even a copy.
        world.later(3_000, |world| {
            world.driver().plug(4, home());
        });
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    assert_eq!(world.log, [HOME]);
    let left = [1, 2, 3].map(|number| world.driver().device(number).left_with);
    assert_eq!(left, [None, Some(Task::PassOn), Some(Task::PassOn)]);
    assert!(!world.driver().device(4).is_wanted);
    assert_eq!(world.driver().device(4).stick.orders, 0);
}

#[test]
fn a_partition_can_be_named() {
    let world = World::with(home());
    world.borrow_mut().settings = format!("drivers=1 partition={OWN}");
    assert_eq!(run(&world), SERVED);
    let world = World::with(home());
    world.borrow_mut().settings = format!("drivers=1 partition={LINUX}");
    assert_eq!(run(&world), End::NoStick);
    assert_eq!(world.borrow().log, [NONE]);
}

#[test]
fn large_sectors_and_a_protected_stick() {
    let gpt = super::gpt::Gpt::new(64, 64 + 255);
    let mut stick = sized_stick(&gpt, 4_096);
    stick.is_protected = true;
    let (end, log) = find([stick]);
    assert_eq!(end, SERVED);
    assert_eq!(log, [format!("{HOME}, only for reading")]);
}

#[test]
fn no_stick_fits() {
    assert_eq!(find_none([]), [NONE]);
    assert_eq!(find_none([other()]), [NONE]);
    let mut printer = home();
    printer.inquiry[0] = 2;
    assert_eq!(find_none([printer]), [NONE]);
    let mut odd = home();
    odd.capacity = Some([0, 0, 16, 0, 0, 0, 2, 8]);
    assert_eq!(find_none([odd]), [NONE]);
}

#[test]
fn a_reader_without_a_card_does_not_fit() {
    let world = World::new();
    {
        let mut world = world.borrow_mut();
        let mut reader = home();
        reader.no_card = true;
        world.driver().plug(1, reader);
        world.driver().plug(2, home());
    }
    assert_eq!(run(&world), SERVED);
    let offered = world.borrow().offered.unwrap() - START;
    assert!((2_000..3_000).contains(&offered), "{offered}");
}

#[test]
fn a_stick_that_takes_a_moment_is_used() {
    let mut stick = home();
    stick.not_ready = 20;
    assert_eq!(find([stick]).0, SERVED);
}

#[test]
fn several_fit() {
    assert_eq!(find_none([home(), home()]), [TWO]);
}

#[test]
fn an_unknown_stick_spoils_everything() {
    let mut broken = home();
    broken.bad.insert(1);
    let log = find_none([broken, home()]);
    assert_eq!(log, [UNREADABLE]);
    // Also one that hangs. The look at it ends after 5 seconds.
    let world = World::new();
    {
        let mut world = world.borrow_mut();
        world.driver().plug(1, home());
        world.driver().hangs_after = Some(3);
    }
    assert_eq!(run(&world), End::NoStick);
    let world = world.borrow();
    assert_eq!(
        (world.now - START, &*world.log),
        (5_000, &[UNREADABLE.into()][..])
    );
}

#[test]
fn an_answer_without_the_kind_of_device_is_unknown() {
    // It could be a copy.
    for misstep in [Misstep::ShortSecretly(0), Misstep::Short(0)] {
        let mut silent = home();
        silent.missteps.insert(1, misstep);
        assert_eq!(find_none([silent, home()]), [UNREADABLE]);
    }
}

#[test]
fn an_answer_that_contradicts_its_status_is_unknown() {
    // These are the number of sectors and their size, which would be a reason not to use the stick.
    let mut odd = home();
    odd.capacity = Some([0, 0, 16, 0, 0, 0, 2, 8]);
    let world = World::with(odd);
    run(&world);
    // The last command was this question. Its last order is for the status.
    let last = world.borrow_mut().stick().orders - 1;
    assert_eq!(world.borrow_mut().stick().commands.last().unwrap()[0], 0x25);
    for missing in [1, 7, 8, 9, u32::MAX] {
        let mut odd = home();
        odd.capacity = Some([0, 0, 16, 0, 0, 0, 2, 8]);
        let misstep = Misstep::Status(Wrong::Missing(missing));
        odd.missteps.insert(last, misstep);
        assert_eq!(find_none([odd, home()]), [UNREADABLE], "{missing}");
    }
    // It is no disk, but sends less than it says. The third order is for the status.
    for (count, end) in [(5, SERVED), (4, End::NoStick)] {
        let mut printer = home();
        printer.inquiry[0] = 2;
        printer.missteps.insert(1, Misstep::ShortSecretly(count));
        let missing = Misstep::Status(Wrong::Missing(31));
        printer.missteps.insert(2, missing);
        let world = World::new();
        world.borrow_mut().driver().plug(1, printer);
        world.borrow_mut().driver().plug(2, home());
        assert_eq!(run(&world), end);
    }
    // A reader without a card, whose reasons do not count.
    let mut reader = home();
    reader.no_card = true;
    for order in 3..1_000 {
        let misstep = Misstep::Status(Wrong::Missing(3));
        reader.missteps.insert(order, misstep);
    }
    assert_eq!(find_none([reader, home()]), [UNREADABLE]);
    // One that also counts wrong for a complete answer to INQUIRY always does so.
    let mut stick = home();
    stick.always_missing = 5;
    assert_eq!(find([stick]).0, SERVED);
}

#[test]
fn there_is_room_for_32_sticks() {
    let sticks = |count| std::iter::once(home()).chain((1..count).map(|_| other()));
    assert_eq!(find(sticks(32)), (SERVED, vec![HOME.to_owned()]));
    // Nobody looks at the last one.
    let log = find_none(sticks(33));
    assert_eq!(log, [UNREADABLE.replace("5567", "5587")]);
}

#[test]
fn errors_on_the_line_get_one_more_attempt() {
    for order in 0..60 {
        for misstep in [Misstep::Line, Misstep::TooLong, Misstep::Short(3)] {
            let mut stick = home();
            stick.missteps.insert(order, misstep);
            let (end, log) = find([stick]);
            assert!(matches!(end, SERVED | End::NoStick), "{order} {log:?}");
            if misstep == Misstep::Line {
                assert_eq!(end, SERVED, "{order} {log:?}");
            }
        }
    }
}

#[test]
fn a_reset_during_the_search_does_not_matter() {
    let world = World::with(home());
    run(&world);
    let commands = world.borrow_mut().stick().commands.len();
    for command in 0..commands {
        let mut stick = home();
        stick.reasons_at.insert(command, (6, 0x29));
        let (end, log) = find([stick]);
        assert_eq!((end, &*log), (SERVED, &[HOME.into()][..]), "{command}");
    }
}

/// Returns how many commands and orders the stick gets before the command for its cache.
fn before_the_cache() -> (usize, usize) {
    // Each world keeps some memory for ever, so one has to be enough.
    static BEFORE: OnceLock<(usize, usize)> = OnceLock::new();
    *BEFORE.get_or_init(|| {
        let world = World::with(home());
        run(&world);
        let mut world = world.borrow_mut();
        let stick = world.stick();
        assert_eq!(stick.commands.last().unwrap()[0], 0x35);
        // This command has no data.
        (stick.commands.len() - 1, stick.orders - 2)
    })
}

/// What the server has found out about the command for the cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Knows {
    /// The stick knows it.
    Yes,
    /// The same, and it can only be read.
    OnlyRead,
    /// It does not know it.
    No,
    /// Nobody knows, so no stick is used.
    Nobody,
}

/// Lets a stick do something at the command for its cache. `prepare` gets the numbers of this
/// command and of its first order. Returns what the server has found out, how many attempts there
/// were until then, and how often the stick was reset.
///
/// If the stick is used, this also checks that both `flush` work, and that the blocks are stored.
fn at_the_cache(prepare: impl FnOnce(&mut Stick, usize, usize)) -> (Knows, usize, usize) {
    let (command, order) = before_the_cache();
    let world = World::with(home());
    let before = Rc::new(Cell::new((0, 0)));
    {
        let mut world = world.borrow_mut();
        prepare(world.stick(), command, order);
        let before = Rc::clone(&before);
        let files = world.files();
        files.then(move |world| {
            let stick = world.stick();
            before.set((stick.cache_orders, stick.resets));
            stick.at_cache.clear();
        });
        for byte in [7, 8] {
            files.write(0, 1, 0, byte);
            files.ask(Request::Flush);
            files.then(move |world| {
                let contents = world.after_flush().unwrap();
                if !world.files().answers().contains(&Err(READ_ONLY)) {
                    assert!(block(&contents, 0) == [byte; 4_096]);
                }
            });
            files.finish(0);
        }
    }
    let end = run(&world);
    let mut world = world.borrow_mut();
    let (attempts, resets) = before.get();
    if end == End::NoStick {
        assert_eq!(world.log, [UNREADABLE]);
        let stick = world.stick();
        return (Knows::Nobody, stick.cache_orders, stick.resets);
    }
    assert_eq!(end, SERVED);
    if world.log == [HOME] {
        return (Knows::Yes, attempts, resets);
    }
    if world.log == [format!("{HOME}, only for reading")] {
        return (Knows::OnlyRead, attempts, resets);
    }
    assert_eq!(world.log, [HOME, UNSTORED]);
    (Knows::No, attempts, resets)
}

#[test]
fn the_cache_is_tested_before_the_offer() {
    for (cache, expected) in [
        (Cache::Stores, (Knows::Yes, 1, 0)),
        (Cache::Unknown, (Knows::No, 1, 0)),
        (Cache::Refuses, (Knows::No, 2, 2)),
        (Cache::LosesStep(2), (Knows::No, 2, 2)),
        (Cache::Hangs, (Knows::No, 2, 2)),
    ] {
        let found = at_the_cache(|stick, _, _| stick.cache = cache);
        assert_eq!(found, expected, "{cache:?}");
    }
}

#[test]
fn one_error_at_the_cache_says_nothing() {
    for misstep in [Misstep::Line, Misstep::TooLong] {
        // The command itself, and its status.
        for place in [0, 1] {
            let found = at_the_cache(|stick, _, order| {
                stick.missteps.insert(order + place, misstep);
            });
            assert_eq!(found, (Knows::Yes, 2, 1), "{misstep:?} {place}");
        }
    }
    let twice = at_the_cache(|stick, command, order| {
        stick.missteps.insert(order, Misstep::Line);
        // The second attempt fails too, after the reset and the table.
        let next = orders_after_a_reset(command, order);
        stick.missteps.insert(next, Misstep::Line);
    });
    assert_eq!(twice, (Knows::Nobody, 2, 2));
}

/// Returns the number of the first order of the second attempt, if the first one has failed at the
/// order `order`.
fn orders_after_a_reset(command: usize, order: usize) -> usize {
    let world = World::with(home());
    world
        .borrow_mut()
        .stick()
        .missteps
        .insert(order, Misstep::Line);
    run(&world);
    let mut world = world.borrow_mut();
    let stick = world.stick();
    assert!(stick.commands.len() > command);
    assert_eq!(stick.commands.last().unwrap()[0], 0x35);
    stick.orders - 2
}

#[test]
fn a_stick_that_is_busy_for_long_is_unknown() {
    // It does not answer to reading either.
    let found = at_the_cache(|stick, _, order| {
        stick.missteps.insert(order, Misstep::TooLong);
        for order in order + 2..order + 100 {
            stick.missteps.insert(order, Misstep::TooLong);
        }
    });
    assert_eq!(found, (Knows::Nobody, 1, 1));
}

/// The lines of the table in `docs/spec/stick-disk.md`, with one for each reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    Works,
    Protected,
    Unknown,
    Refuses,
    Silent,
    Restarted,
    Changed,
    Earlier,
    Damaged,
    Unexplained,
    Else,
}

/// Every way to each line of the table. The orders are the command, the status, and then the command
/// REQUEST SENSE, its data and its status.
fn ways() -> Vec<(Line, Way)> {
    let missteps = |line, missteps: &[(usize, Misstep)]| {
        let missteps = missteps.to_vec();
        (
            line,
            Way {
                missteps,
                reason: None,
            },
        )
    };
    let says = |line, form, key, code| {
        let reason = Some((form, key, code));
        (
            line,
            Way {
                missteps: vec![],
                reason,
            },
        )
    };
    let asked = |place, misstep| {
        let reason = Some((0x70, 5, 0x20));
        (
            Line::Unexplained,
            Way {
                missteps: vec![(place, misstep)],
                reason,
            },
        )
    };
    let wrong = Misstep::Status;
    vec![
        missteps(Line::Works, &[]),
        says(Line::Protected, 0x70, 7, 0x27),
        says(Line::Unknown, 0x70, 5, 0x20),
        missteps(Line::Refuses, &[(0, Misstep::Refuses)]),
        missteps(Line::Refuses, &[(0, Misstep::Short(10))]),
        missteps(Line::Refuses, &[(1, wrong(Wrong::Code(2)))]),
        // The status, and once more after its endpoint was cleared.
        missteps(
            Line::Refuses,
            &[(1, Misstep::Refuses), (3, Misstep::Refuses)],
        ),
        missteps(Line::Silent, &[(0, Misstep::TooLong)]),
        missteps(Line::Silent, &[(1, Misstep::TooLong)]),
        says(Line::Restarted, 0x70, 6, 0x29),
        says(Line::Changed, 0x70, 6, 0x2a),
        says(Line::Changed, 0x70, 6, 0x3f),
        says(Line::Earlier, 0x71, 3, 0x0c),
        says(Line::Earlier, 0x73, 3, 0x0c),
        // The earlier command is meant, so this one can be known.
        says(Line::Earlier, 0x71, 5, 0x20),
        missteps(Line::Damaged, &[(0, Misstep::Line)]),
        missteps(Line::Damaged, &[(1, Misstep::Line)]),
        missteps(Line::Damaged, &[(1, wrong(Wrong::Number))]),
        missteps(Line::Damaged, &[(1, wrong(Wrong::Length(4)))]),
        // The reason would be that it does not know the command, but nobody hears of it.
        asked(2, Misstep::Refuses),
        asked(2, Misstep::Line),
        asked(2, Misstep::TooLong),
        asked(3, Misstep::Refuses),
        asked(3, Misstep::ShortSecretly(0)),
        asked(4, Misstep::TooLong),
        asked(4, wrong(Wrong::Code(1))),
        asked(4, wrong(Wrong::Code(2))),
        says(Line::Unexplained, 0x70, 0, 0),
        says(Line::Unexplained, 0x72, 5, 0x20),
        says(Line::Unexplained, 0, 0, 0),
        says(Line::Else, 0x70, 3, 0x0c),
        says(Line::Else, 0x70, 2, 0x04),
        says(Line::Else, 0x70, 6, 0x28),
        says(Line::Else, 0x71, 6, 0x28),
        says(Line::Else, 0x70, 2, 0x3a),
    ]
}

/// Returns what the table says about these lines after each other, and how many attempts that takes.
/// Afterwards, the command works.
fn expected(lines: &[Line]) -> (Knows, usize) {
    for (index, line) in lines.iter().enumerate() {
        let is_again = lines[..index].contains(line);
        let result = match line {
            Line::Works => Knows::Yes,
            Line::Protected => Knows::OnlyRead,
            Line::Unknown => Knows::No,
            Line::Refuses | Line::Silent if is_again => Knows::No,
            Line::Else => Knows::Nobody,
            _ if is_again => Knows::Nobody,
            _ => continue,
        };
        return (result, index + 1);
    }
    (Knows::Yes, lines.len() + 1)
}

/// Lets the stick go these ways, and compares the result with the table.
fn check_ways(ways: &[(Line, Way)]) {
    let lines: Vec<_> = ways.iter().map(|(line, _)| *line).collect();
    let (knows, attempts, _) = at_the_cache(|stick, _, _| {
        stick.at_cache = ways.iter().map(|(_, way)| way.clone()).collect();
    });
    assert_eq!((knows, attempts), expected(&lines), "{ways:?}");
}

#[test]
fn every_line_of_the_table_for_the_cache_and_all_pairs() {
    for first in ways() {
        check_ways(std::slice::from_ref(&first));
        // All ways to the same line, and one to each other line. More would need much memory.
        let mut seen = Vec::new();
        for second in ways() {
            let is_new = !seen.contains(&second.0);
            seen.push(second.0);
            if is_new || first.0 == second.0 {
                check_ways(&[first.clone(), second]);
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn many_lines_of_the_table_after_each_other(
        // Most ways end the search, so these are only the others.
        ways in vec(select(ways().split_off(3)), 2..12),
    ) {
        check_ways(&ways);
    }
}

#[test]
fn protection_that_shows_only_at_the_cache() {
    for form in [0x70, 0x71] {
        let world = World::with(home());
        {
            let mut world = world.borrow_mut();
            let stick = world.stick();
            let (command, _) = before_the_cache();
            stick.reasons_at.insert(command, (7, 0x27));
            stick.forms_at.insert(command, form);
            let files = world.files();
            files.ask(Request::Size);
            files.write(0, 1, 0, 7);
            files.ask(Request::Flush);
        }
        assert_eq!(run(&world), SERVED);
        let mut world = world.borrow_mut();
        assert_eq!(world.log, [format!("{HOME}, only for reading")]);
        let size = Answer::Size {
            blocks: BLOCKS,
            is_writable: false,
        };
        assert_eq!(
            world.files().answers(),
            [Ok(size), Err(READ_ONLY), Ok(Answer::Flush)]
        );
    }
}

#[test]
fn the_cache_has_10_seconds_of_its_own() {
    // The search ends as late as possible.
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        world.driver().never_looks = true;
        world.stick().cache = Cache::Hangs;
        world.later(19_900, |world| {
            assert_eq!(world.stick().count(0x35), 0);
            world.driver().never_looks = false;
        });
    }
    assert_eq!(run(&world), SERVED);
    let offered = world.borrow().offered.unwrap() - START;
    assert!((25_900..26_200).contains(&offered), "{offered}");
    assert_eq!(world.borrow().log, [HOME, UNSTORED]);

    // Every order takes long, and then the command hangs.
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        world.stick().cache = Cache::Hangs;
        world.driver().never_looks = true;
        world.later(8_000, |world| {
            world.driver().delay = 500;
            world.driver().never_looks = false;
        });
    }
    assert_eq!(run(&world), End::NoStick);
    assert_eq!(world.borrow().now - START, 18_000);
    assert_eq!(world.borrow().log, [UNREADABLE]);
}

#[test]
fn a_stick_that_is_gone_before_the_offer() {
    let (_, before) = before_the_cache();
    // Pulled out, another card, and a driver that hangs. No client ever sees such a stick.
    for trouble in 0..4 {
        let world = World::with(home());
        {
            let mut world = world.borrow_mut();
            let stick = world.stick();
            match trouble {
                0 => stick.gone_at = Some(before),
                1 => stick.reasons.push_back((Some(0x35), 6, 0x28)),
                2 => {
                    // The reset fails too.
                    stick.missteps.insert(before, Misstep::TooLong);
                    stick.missteps.insert(before + 1, Misstep::Line);
                }
                _ => world.driver().hangs_after = Some(before),
            }
        }
        assert_eq!(run(&world), End::NoStick, "{trouble}");
        let world = world.borrow();
        assert_eq!(
            (world.offered, &*world.log),
            (None, &[UNREADABLE.into()][..])
        );
        assert!(world.now - START < 10_000);
    }
}

#[test]
fn settings_of_no_use() {
    let read = |words: &str| Settings::read(words.split(' '), |_| {}).map_err(Useless::end);
    let id = format!("partition={OWN}");
    for words in ["drivers=1", "drivers=1 partition=5", "drivers=1 boot-disk="] {
        assert_eq!(read(words), Err(End::NoStick), "{words}");
    }
    assert_eq!(
        read(&format!("drivers=1 {id} boot-disk=x")),
        Err(End::NoStick)
    );
    for drivers in ["", "drivers=0", "drivers=9", "drivers=+1", "drivers="] {
        assert_eq!(read(&format!("{id} {drivers}")), Err(End::CannotStart));
    }
    let both = read(&format!("drivers=8 {id} boot-disk={DISK}")).unwrap();
    assert_eq!((both.drivers, both.wanted), (8, Wanted::Partition(OWN)));
}

#[test]
fn the_right_number_with_a_wrong_table() {
    let mut gpt = right();
    gpt.entries.push(gpt.entries[0]);
    let log = find_none([stick_with(&gpt)]);
    let reason = "several partitions have the type of Hyle";
    assert_eq!(log, [format!("{NOT_USED}{reason}"), NONE.into()]);

    // The header names the disk, but the list is damaged.
    let mut stick = home();
    stick.bytes[1_024 + 200] ^= 1;
    let log = find_none([stick]);
    assert_eq!(
        log,
        [
            format!("{NOT_USED}the list of partitions is damaged"),
            NONE.into()
        ]
    );
}

#[test]
fn a_stick_that_is_too_large_does_not_fit() {
    let mut stick = home();
    stick.capacity = Some([0xff, 0xff, 0xff, 0xff, 0, 0, 2, 0]);
    let log = find_none([stick]);
    assert_eq!(
        log,
        [format!("{NOT_USED}it has more than 2 TiB"), NONE.into()]
    );
    let mut stick = other();
    stick.capacity = Some([0xff, 0xff, 0xff, 0xff, 0, 0, 2, 0]);
    assert_eq!(find([home(), stick]).0, SERVED);
}

#[test]
fn a_driver_that_does_not_look() {
    let world = World::with(home());
    world.borrow_mut().driver().never_looks = true;
    assert_eq!(run(&world), End::NoStick);
    let world = world.borrow();
    assert_eq!(
        (world.now - START, &*world.log),
        (20_000, &[DRIVERS.into()][..])
    );

    // One of two is missing.
    let world = World::with(home());
    world.borrow_mut().settings = format!("drivers=2 boot-disk={DISK}");
    assert_eq!(run(&world), End::NoStick);
    assert_eq!(world.borrow().log, [DRIVERS]);
}

#[test]
fn two_drivers() {
    let world = World::with(other());
    {
        let mut world = world.borrow_mut();
        world.settings = format!("drivers=2 boot-disk={DISK}");
        world.add_driver(DRIVER + 1).plug(1, home());
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    assert_eq!(world.log, [HOME]);
    let left = world.driver().device(1).left_with;
    assert_eq!(left, Some(Task::PassOn));
}

/// Checks that the log says why no stick is used, if that is so: one is unknown.
fn check_unknown(log: &[String], end: End) {
    assert_eq!(log.contains(&UNREADABLE.to_owned()), end == End::NoStick);
}

#[test]
fn a_driver_that_ends() {
    // It has not looked yet. The other one is in the middle of an order that hangs.
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        world.settings = format!("drivers=2 boot-disk={DISK}");
        world.driver().hangs_after = Some(5);
        world.add_driver(DRIVER + 1).never_looks = true;
        world.later(700, |world| world.end(DRIVER + 1));
    }
    assert_eq!(run(&world), End::NoStick);
    assert_eq!(world.borrow().now - START, 700);
    assert!(world.borrow().log.contains(&DRIVERS.to_owned()));

    // It has looked. What counts is whether its stick could have been the right one.
    for (stick, end) in [(other(), SERVED), (home(), End::NoStick)] {
        let world = World::with(stick);
        {
            let mut world = world.borrow_mut();
            world.settings = format!("drivers=2 boot-disk={DISK}");
            world.later(700, |world| world.end(DRIVER));
            world.later(300, |world| {
                world.add_driver(DRIVER + 1).plug(1, home());
            });
        }
        assert_eq!(run(&world), end);
        check_unknown(&world.borrow().log, end);
    }
}

#[test]
fn a_stick_that_is_pulled_out() {
    for (stick, end) in [(other(), SERVED), (home(), End::NoStick)] {
        let world = World::with(stick);
        {
            let mut world = world.borrow_mut();
            world.driver().never_looks = true;
            world.later(700, |world| world.driver().pull(1));
            world.later(300, |world| {
                world.driver().plug(2, home());
                world.driver().never_looks = false;
            });
        }
        assert_eq!(run(&world), end);
        check_unknown(&world.borrow().log, end);
    }
}

#[test]
fn a_refused_offer_and_the_time_for_everything() {
    let world = World::with(home());
    world.borrow_mut().refuses_offer = true;
    let end = run(&world);
    assert_eq!((end, end.code()), (End::CannotStart, 3));

    // Six readers without a card, each with an order that takes long.
    let world = World::new();
    {
        let mut world = world.borrow_mut();
        world.driver().delay = 600;
        for number in 1..=6 {
            world.driver().plug(number, home());
        }
    }
    assert_eq!(run(&world), End::NoStick);
    let elapsed = world.borrow().now - START;
    assert!((19_900..=20_000).contains(&elapsed), "{elapsed}");
}
