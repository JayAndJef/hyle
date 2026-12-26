//! What the clients see, also if the stick is gone or hangs.

use std::num::NonZeroU64;

use protocol::disk::{Answer, DISK_FAILED, READ_ONLY, Request};
use protocol::usb_devices::{self as devices, Task};
use protocol::{Argument, Error};

use super::world::{Act, BLOCKS, DRIVER, FILES, Got, SERVED, START, World, block, done, home, run};

const GONE: &str =
    "ERROR stick-disk: the stick with /home is gone. Its files come back after a restart";

/// The version of both protocols.
const SECOND: NonZeroU64 = NonZeroU64::new(2).unwrap();

/// A second file server.
const NEXT_FILES: u64 = 13;

#[test]
fn blocks_come_back() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        let files = world.files();
        files.ask(Request::Size);
        files.write(3, 2, 0, 7);
        // The place can change at once, and the request goes on.
        files.acts.push_back(Act::Put(0, vec![9; 8_192]));
        files.write(BLOCKS - 16, 16, 7, 8);
        files.read(3, 2, 1);
        files.ask(Request::Flush);
        for place in [1, 7, 0] {
            files.finish(place);
        }
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    let size = Answer::Size {
        blocks: BLOCKS,
        is_writable: true,
    };
    assert_eq!(
        world.files().answers(),
        [
            Ok(size),
            Ok(Answer::BeginWrite),
            Ok(Answer::BeginWrite),
            Ok(Answer::BeginRead),
            Ok(Answer::Flush),
            Ok(Answer::Finish),
            Ok(Answer::Finish),
            Ok(Answer::Finish),
        ]
    );
    assert!(world.files().place(1, 8_192) == [7; 8_192]);
    let stored = world.stick().stored.clone().unwrap();
    assert!(block(&stored, 4) == [7; 4_096]);
    assert!(block(&stored, BLOCKS - 1) == [8; 4_096]);
}

#[test]
fn the_order_of_errors() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        world.stick().is_protected = true;
        let files = world.files();
        files.read(BLOCKS, 0, 8);
        files.read(BLOCKS, 17, 8);
        files.read(BLOCKS, 1, 8);
        files.read(BLOCKS, 1, 0);
        files.read(u64::MAX, 2, 0);
        files.write(BLOCKS, 1, 0, 1);
        files.write(0, 1, 0, 1);
        files.finish(8);
        files.finish(0);
        files.read(0, 1, 0);
        files.read(BLOCKS, 1, 0);
        // Nobody else has a buffer.
        let other = world.add(NEXT_FILES);
        other.sleep(10);
        other.ask(Request::Buffer);
        other.read(0, 0, 9);
        other.finish(9);
        other.ask(Request::Flush);
        other.ask(Request::Describe);
        // The file server is no driver, and the driver is no file server.
        world.files().acts.push_back(Act::AskDevices(done(1, 0)));
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    let invalid = |word| Err(Error::InvalidArgument(word));
    let answers = world.files().got[1..].to_vec();
    assert_eq!(
        answers,
        [
            Got::Disk(invalid(Argument::Word2)),
            Got::Disk(invalid(Argument::Word2)),
            Got::Disk(invalid(Argument::Word3)),
            Got::Disk(invalid(Argument::Word1)),
            Got::Disk(invalid(Argument::Word1)),
            Got::Disk(invalid(Argument::Word1)),
            Got::Disk(Err(READ_ONLY)),
            Got::Disk(invalid(Argument::Word1)),
            Got::Disk(Err(Error::NotFound)),
            Got::Disk(Ok(Answer::BeginRead)),
            Got::Disk(Err(Error::AlreadyExists)),
            Got::Devices(Err(Error::NotAllowed)),
        ]
    );
    let other = world.program(NEXT_FILES).got.clone();
    assert_eq!(
        other,
        [
            Got::Disk(Err(Error::LimitReached)),
            Got::Disk(Err(Error::NotAllowed)),
            Got::Disk(Err(Error::NotAllowed)),
            Got::Disk(Err(Error::NotAllowed)),
            Got::Disk(Ok(Answer::Describe { version: SECOND })),
        ]
    );
}

#[test]
fn a_bad_sector_concerns_only_one_request() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        world.stick().bad.insert(64 + 8 * 5);
        let files = world.files();
        for (place, first) in [(0, 5), (1, 6)] {
            files.read(first, 1, place);
            files.finish(place);
        }
        files.write(5, 1, 0, 1);
        files.ask(Request::Flush);
        files.finish(0);
        files.ask(Request::Flush);
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    let answers = world.files().answers();
    assert_eq!(answers[1], Err(DISK_FAILED));
    assert_eq!(answers[3], Ok(Answer::Finish));
    // The first `flush` after a failed write fails, and only that one.
    assert_eq!(
        answers[5..],
        [Err(DISK_FAILED), Err(DISK_FAILED), Ok(Answer::Flush)]
    );
    assert_eq!(world.log.len(), 1);
}

/// Lets something happen while the file server waits, and checks that nothing works afterwards.
fn check_gone(happen: impl FnOnce(&mut World) + 'static) {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        let files = world.files();
        files.write(1, 1, 3, 5);
        files.read(1, 1, 0);
        files.ask(Request::Flush);
        files.sleep(1_000);
        files.read(2, 1, 1);
        files.write(2, 1, 2, 1);
        files.finish(1);
        files.finish(2);
        // This one has ended before.
        files.finish(0);
        for request in [Request::Size, Request::Flush, Request::Buffer] {
            files.ask(request);
        }
        files.read(1, 1, 5);
        files.finish(3);
        files.ask(Request::Describe);
        world.driver().delay = 20;
        world.later(1_500, happen);
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    let answers = world.files().answers();
    assert_eq!(answers[2], Ok(Answer::Flush));
    // The disk works before that, and never again.
    assert_eq!(answers[8..10], [Err(DISK_FAILED), Err(DISK_FAILED)]);
    assert!(matches!(answers[10], Ok(Answer::Buffer(_))));
    assert_eq!(answers[7], Ok(Answer::Finish));
    assert_eq!(
        answers[11..],
        [
            Err(DISK_FAILED),
            Ok(Answer::Finish),
            Ok(Answer::Describe { version: SECOND })
        ]
    );
    assert!(world.files().place(0, 4_096) == [5; 4_096]);
    assert_eq!(world.log[1..], [GONE]);
}

/// Lets the requests hang, so that they wait when the stick goes.
fn hang(world: &mut World) {
    let orders = world.driver().orders;
    world.driver().hangs_after = Some(orders);
}

#[test]
fn nothing_works_after_the_stick_is_gone() {
    // The first requests end within a second. The next ones begin after about 1.3 seconds.
    check_gone(|world| world.driver().pull(1));
    check_gone(|world| world.end(DRIVER));
    check_gone(hang);
    check_gone(|world| world.stick().reasons.push_back((None, 6, 0x28)));
    check_gone(|world| world.stick().no_card = true);
}

#[test]
fn a_stick_that_comes_back_is_not_used() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        world.files().sleep(3_000);
        world.files().ask(Request::Size);
        world.later(500, |world| world.driver().pull(1));
        world.later(500, |world| {
            world.driver().plug(2, home());
        });
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    assert_eq!(world.files().answers(), [Err(DISK_FAILED)]);
    assert!(!world.driver().device(2).is_wanted);
    assert_eq!(world.log[1..], [GONE]);
}

#[test]
fn a_driver_that_hangs() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        let files = world.files();
        files.then(hang);
        files.write(0, 1, 0, 1);
        files.sleep(3_000);
        files.finish(0);
        // Somebody else gets every answer at once meanwhile.
        let other = world.add(NEXT_FILES);
        for _ in 0..30 {
            other.sleep(700);
            other.ask(Request::Describe);
            other.ask(Request::Buffer);
        }
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    assert_eq!(world.files().answers()[1], Err(DISK_FAILED));
    // The driver has 5 seconds more than the 10 of the order.
    let waited = *world.files().waited.last().unwrap();
    assert!((11_000..=15_000).contains(&waited), "{waited}");
    assert!(
        world
            .program(NEXT_FILES)
            .waited
            .iter()
            .all(|time| *time == 0)
    );
    assert_eq!(world.log[1..], [GONE]);
    // The server does not count on this driver any more, so it has no order for it either.
    assert_eq!(world.program(DRIVER).signals, 0);
    assert_eq!(world.driver().device(1).left_with, None);
}

#[test]
fn a_slow_stick_is_given_up_after_20_seconds() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        let files = world.files();
        files.then(|world| world.driver().delay = 4_000);
        for place in 0..8 {
            files.write(place, 1, place, 1);
        }
        files.ask(Request::Flush);
        files.finish(7);
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    assert_eq!(
        world.files().answers()[8..],
        [Err(DISK_FAILED), Err(DISK_FAILED)]
    );
    assert_eq!(world.files().waited[9], 20_000);
    assert_eq!(world.log[1..], [GONE]);
    // The driver hears of that as soon as it is done with the last order.
    assert_eq!(world.driver().device(1).left_with, Some(Task::Forget));
}

#[test]
fn a_new_client_waits_for_the_work_of_the_old_one() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        let files = world.files();
        files.then(|world| world.driver().delay = 100);
        files.write(0, 1, 0, 1);
        files.write(1, 1, 1, 1);
        files.finish(1);
        world.later(400, |world| {
            world.end(FILES);
            let next = world.add(NEXT_FILES);
            next.ask(Request::Buffer);
            next.write(0, 1, 0, 2);
            next.ask(Request::Flush);
        });
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    let next = world.program(NEXT_FILES);
    assert!(next.waited[0] > 0);
    assert_eq!(next.answers(), [Ok(Answer::BeginWrite), Ok(Answer::Flush)]);
    assert!(block(&world.stick().bytes.clone(), 0) == [2; 4_096]);
    assert!(block(&world.stick().bytes.clone(), 1) == [1; 4_096]);
}

#[test]
fn a_failed_write_of_a_client_that_has_ended_is_told_to_the_next() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        world.stick().bad.insert(64);
        world.files().then(|world| world.driver().delay = 100);
        world.files().write(0, 1, 0, 1);
        world.files().ask(Request::Flush);
        world.later(300, |world| {
            world.end(FILES);
            let next = world.add(NEXT_FILES);
            for request in [Request::Buffer, Request::Flush, Request::Flush] {
                next.ask(request);
            }
        });
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    assert_eq!(
        world.program(NEXT_FILES).answers(),
        [Err(DISK_FAILED), Ok(Answer::Flush)]
    );
}

/// The server can hear of the end only after it has tried to answer.
#[test]
fn a_failed_flush_that_nobody_hears_of() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        world.stick().bad.insert(64);
        world.files().write(0, 1, 0, 1);
        world.files().ask(Request::Flush);
        world.at_flush(|world| {
            world.next_files();
            world.files().ask(Request::Flush);
            world.files().ask(Request::Flush);
        });
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    assert_eq!(
        world.files().answers(),
        [Err(DISK_FAILED), Ok(Answer::Flush)]
    );
}

#[test]
fn a_clock_that_starts_again() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        world.files().sleep(1_000);
        world.files().write(0, 1, 0, 1);
        world.files().finish(0);
        world.later(1_000, |world| {
            hang(world);
            world.end_clock();
        });
        world.later(300, World::start_clock);
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    assert_eq!(world.files().answers()[1], Err(DISK_FAILED));
    assert!(world.now - START < 18_000);
}

#[test]
fn drivers_keep_to_the_protocol() {
    let world = World::with(home());
    {
        let mut world = world.borrow_mut();
        let driver = world.add(DRIVER + 5);
        for request in [
            devices::Request::Looked,
            devices::Request::Describe,
            devices::Request::Listen {
                notification: abi::SlotName::own(9),
            },
            devices::Request::Looked,
            devices::Request::Looked,
        ] {
            driver.acts.push_back(Act::AskDevices(request));
        }
        driver.ask(Request::Size);
    }
    assert_eq!(run(&world), SERVED);
    let mut world = world.borrow_mut();
    assert_eq!(
        world.program(DRIVER + 5).got,
        [
            Got::Devices(Err(Error::NotAllowed)),
            Got::Devices(Ok(devices::Answer::Describe { version: SECOND })),
            Got::Devices(Ok(devices::Answer::Listen)),
            Got::Devices(Ok(devices::Answer::Looked)),
            Got::Devices(Err(Error::AlreadyExists)),
            Got::Disk(Err(Error::NotAllowed)),
        ]
    );
}
