//! Tests of the disk server on any system. The disk, the clock and the time are on paper.
//!
//! | Module | Has |
//! |---|---|
//! | `paper` | The disk, which checks what the driver does, and can lie |
//! | `world` | Everything around the server. Time passes only when it waits or looks |
//! | `several` | Several requests at the same time |
//! | `random` | Long random sequences of single requests, compared with a model |
//! | `random_places` | The same with several requests in progress |
//!
//! The tests of the disk are here, in the order: what the page promises, a disk that lies, one
//! that cannot be used, time and clocks, the reset at the start.
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test fails by panicking"
)]

mod paper;
mod random;
mod random_places;
mod several;
mod world;

use disk::Trouble;
use protocol::disk::{Answer, DISK_FAILED, READ_ONLY, Request, VERSION};
use protocol::{Argument, Error, Failure};

use paper::Act;
use world::{CLIENT, Computer, Job, Parts, SECOND, World};

fn read(first: u64, count: u64) -> Job {
    Job::Read(first, count)
}

fn write(first: u64, count: u64) -> Job {
    Job::Write(first, count)
}

const FLUSH: Job = Job::Ask(Request::Flush);
const SIZE: Job = Job::Ask(Request::Size);

fn error<T>(error: Error) -> Result<T, Failure> {
    Err(Failure::Error(error))
}

/// A disk whose first request does this. The size is known already.
fn with_act(act: Act) -> Computer {
    let computer = Computer::new(64);
    assert!(computer.ask(Request::Size).is_ok());
    computer.world.get().disk.acts.push_back(act);
    computer
}

#[test]
fn the_example_of_the_page() {
    let computer = Computer::with(262_144 / 16, |world| world.disk.sectors = Some(262_144 * 8));
    let buffer = computer.open_buffer(CLIENT).unwrap();
    assert_eq!(buffer.size(), 128 * 4_096);
    let size = Answer::Size {
        blocks: 262_144,
        is_writable: true,
    };
    assert_eq!(computer.ask(Request::Size), Ok(size));
    buffer.write(0, &[7; 16 * 4_096]).unwrap();
    buffer.write(16 * 4_096, &[8; 16 * 4_096]).unwrap();
    let write = |first, count, place| Request::BeginWrite {
        first,
        count,
        place,
    };
    let finish = |place| Request::Finish { place };
    assert_eq!(computer.ask(write(9_000, 16, 0)), Ok(Answer::BeginWrite));
    assert_eq!(computer.ask(write(9_016, 16, 1)), Ok(Answer::BeginWrite));
    assert_eq!(computer.world.get().disk.most_running, 2);
    assert_eq!(computer.ask(FLUSH), Ok(Answer::Flush));
    assert_eq!(computer.ask(finish(0)), Ok(Answer::Finish));
    assert_eq!(computer.ask(finish(1)), Ok(Answer::Finish));
    buffer
        .write(0, b"The current version begins at block 9000")
        .unwrap();
    assert_eq!(computer.ask(write(0, 1, 0)), Ok(Answer::BeginWrite));
    assert_eq!(computer.ask(FLUSH), Ok(Answer::Flush));
    assert_eq!(computer.ask(finish(0)), Ok(Answer::Finish));

    let world = computer.world.get();
    let block = 9_000 * 4_096;
    assert!(world.disk.blocks[block..block + 16 * 4_096] == [7; 16 * 4_096]);
    assert!(world.disk.blocks[block + 16 * 4_096..block + 32 * 4_096] == [8; 16 * 4_096]);
    assert!(world.disk.blocks.starts_with(b"The current version"));
    let expected = [
        (1, 72_000, 65_536, 4),
        (1, 72_128, 65_536, 4),
        (4, 0, 0, 0),
        (1, 0, 4_096, 1),
        (4, 0, 0, 0),
    ];
    assert_eq!(world.disk.seen, expected);
    assert_eq!(world.reports, []);
}

#[test]
fn describe_and_buffer_do_not_need_the_disk() {
    let computer = Computer::with(4, |world| world.has_pci = false);
    let answer = computer.ask(Request::Describe);
    assert_eq!(answer, Ok(Answer::Describe { version: VERSION }));
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    assert_eq!(computer.world.get().disk.resets, 0);
    assert_eq!(computer.ask(Request::Size), error(DISK_FAILED));
}

#[test]
fn it_reads_and_writes_many_blocks_at_once() {
    let computer = Computer::new(32);
    let buffer = computer.open_buffer(CLIENT).unwrap();
    assert_eq!(computer.ask(read(5, 16)), Ok(Answer::Finish));
    let mut bytes = vec![0; 16 * 4_096];
    buffer.read(0, &mut bytes).unwrap();
    assert!(computer.world.get().disk.blocks[5 * 4_096..][..bytes.len()] == bytes);

    let new: Vec<u8> = (0..16_u8)
        .flat_map(|block| vec![block ^ 0xa5; 4_096])
        .collect();
    buffer.write(0, &new).unwrap();
    assert_eq!(computer.ask(write(16, 16)), Ok(Answer::Finish));
    let world = computer.world.get();
    assert!(world.disk.blocks[16 * 4_096..] == new);
    // Four pieces of RAM, each with four Pages.
    assert_eq!(world.disk.seen, [(0, 40, 65_536, 4), (1, 128, 65_536, 4)]);
}

#[test]
fn it_keeps_to_the_limits_of_the_disk() {
    // The sizes of the queue, of a piece, and how many pieces. Then what comes out.
    let requests = |bytes: &[(u32, usize)]| bytes.to_vec();
    for (queue, size, count, expected) in [
        (256, 1 << 20, 126, requests(&[(20_480, 2)])),
        (4, u32::MAX, u32::MAX, requests(&[(20_480, 2)])),
        // Five blocks in requests of 16 KiB.
        (256, 1 << 20, 1, requests(&[(16_384, 1), (4_096, 1)])),
        (256, 1 << 20, 0, requests(&[(16_384, 1), (4_096, 1)])),
        // No power of 2.
        (7, 9_000, 126, requests(&[(16_384, 2), (4_096, 1)])),
        (256, 4_095, 3, requests(&[(4_096, 2); 5])),
        (256, 512, 8, requests(&[(4_096, 8); 5])),
    ] {
        let computer = Computer::with(8, |world| {
            world.disk.queue_size = queue;
            world.disk.size_limit = size;
            world.disk.count_limit = count;
        });
        let buffer = computer.open_buffer(CLIENT).unwrap();
        assert_eq!(computer.ask(read(2, 5)), Ok(Answer::Finish));
        let world = computer.world.get();
        let mut bytes = vec![0; 5 * 4_096];
        buffer.read(0, &mut bytes).unwrap();
        assert!(world.disk.blocks[2 * 4_096..][..bytes.len()] == bytes);
        let seen = world.disk.seen.iter();
        let seen: Vec<_> = seen
            .map(|(_, _, bytes, pieces)| (*bytes, *pieces))
            .collect();
        assert_eq!(seen, expected, "{queue} {size} {count}");
    }
    // Without the features for limits, a request may have one piece of any size.
    let computer = Computer::with(8, |world| world.disk.features = paper::VERSION_1);
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    assert_eq!(computer.ask(read(0, 8)), Ok(Answer::Finish));
    assert_eq!(
        computer.world.get().disk.seen,
        [(0, 0, 16_384, 1), (0, 32, 16_384, 1)]
    );
}

#[test]
fn errors_count_in_the_order_of_the_page() {
    let argument = |argument| error(Error::InvalidArgument(argument));
    let computer = Computer::with(8, |world| world.has_pci = false);
    for request in [read(9, 0), write(9, 17), FLUSH] {
        assert_eq!(computer.ask(request), error(Error::NotAllowed));
    }
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    for count in [0, 17, u64::MAX] {
        assert_eq!(computer.ask(read(9, count)), argument(Argument::Word2));
        assert_eq!(computer.ask(write(9, count)), argument(Argument::Word2));
    }
    for request in [read(9, 1), write(9, 1), FLUSH, SIZE] {
        assert_eq!(computer.ask(request), error(DISK_FAILED));
    }
    computer.world.get().has_pci = true;
    computer.world.get().disk.features |= paper::READ_ONLY;
    for (first, count) in [(8, 1), (7, 2), (0, 9), (u64::MAX, 1), (u64::MAX - 3, 16)] {
        assert_eq!(computer.ask(read(first, count)), argument(Argument::Word1));
        assert_eq!(computer.ask(write(first, count)), argument(Argument::Word1));
    }
    assert_eq!(computer.ask(write(7, 1)), error(READ_ONLY));
    assert_eq!(computer.ask(read(7, 1)), Ok(Answer::Finish));
    let size = Answer::Size {
        blocks: 8,
        is_writable: false,
    };
    assert_eq!(computer.ask(Request::Size), Ok(size));
}

#[test]
fn the_rest_at_the_end_is_not_used() {
    for (sectors, blocks) in [(0, 0), (7, 0), (8, 1), (23, 2), (u64::MAX, u64::MAX / 8)] {
        let computer = Computer::with(8, |world| world.disk.sectors = Some(sectors));
        let size = Answer::Size {
            blocks,
            is_writable: true,
        };
        assert_eq!(computer.ask(Request::Size), Ok(size));
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        let end = error(Error::InvalidArgument(Argument::Word1));
        assert_eq!(computer.ask(read(blocks, 1)), end);
    }
}

#[test]
fn a_disk_without_a_cache_needs_no_flush() {
    let computer = Computer::with(8, |world| world.disk.features &= !paper::FLUSH);
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    assert_eq!(computer.ask(FLUSH), Ok(Answer::Flush));
    assert_eq!(computer.world.get().disk.seen, []);
}

#[test]
fn there_is_room_for_one_client_and_a_crashed_one_leaves_at_once() {
    let computer = Computer::new(8);
    let _first = computer.open_buffer(CLIENT).unwrap();
    let second = computer.open_buffer(10);
    assert_eq!(second.unwrap_err(), Failure::Error(Error::LimitReached));
    assert_eq!(computer.ask_as(10, read(0, 1)), error(Error::NotAllowed));
    // The server has not got the signal yet.
    computer.end(CLIENT);
    let _second = computer.open_buffer(10).unwrap();
    assert_eq!(computer.ask_as(10, read(0, 1)), Ok(Answer::Finish));
    assert_eq!(computer.watched().iter().filter(|n| **n < 20).count(), 1);
}

#[test]
fn the_end_of_the_client_during_a_request_is_not_lost() {
    let computer = with_act(Act::Never);
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    let start = computer.world.get().now;
    computer.world.get().client_ends = Some(start + SECOND);
    let answer = computer.ask(Request::BeginRead {
        first: 0,
        count: 1,
        place: 0,
    });
    assert_eq!(answer, Ok(Answer::BeginRead));
    let _finish = computer.begin(Request::Finish { place: 0 });
    computer.pass(2 * SECOND);
    // The signal is used up, and nobody sends another one.
    assert_eq!(computer.world.get().bits, 0);
    assert!(!computer.watched().contains(&CLIENT));
    let _second = computer.open_buffer(10).unwrap();
    // The request gets no more time for it, because the clock still runs.
    let took = computer.world.get().now - start;
    assert!((5_000_000..5_020_000).contains(&took), "{took}");
}

#[test]
fn the_end_of_the_client_while_the_disk_gets_ready_is_not_lost() {
    let computer = Computer::with(8, |world| world.disk.reset_takes = 2 * SECOND);
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    let start = computer.world.get().now;
    computer.world.get().client_ends = Some(start + SECOND);
    // The server waits inside of this request, and takes the signal there.
    assert!(computer.ask(SIZE).is_ok());
    assert_eq!(computer.world.get().bits, 0);
    assert!(!computer.watched().contains(&CLIENT));
    let _second = computer.open_buffer(10).unwrap();
}

#[test]
fn an_error_of_the_disk_needs_no_reset() {
    for result in [1, 2] {
        let computer = with_act(Act::Result(result));
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        assert_eq!(computer.ask(read(0, 1)), error(DISK_FAILED));
        assert_eq!(computer.ask(read(0, 1)), Ok(Answer::Finish));
        let world = computer.world.get();
        assert_eq!(
            (world.disk.resets, &world.reports[..]),
            (1, &[Trouble::Error][..])
        );
    }
}

#[test]
fn the_server_believes_no_lie() {
    let one = 4_096;
    for (act, request, trouble) in [
        (Act::Result(3), read(0, 1), Trouble::Nonsense),
        (Act::Result(0xff), write(0, 1), Trouble::Nonsense),
        (Act::Written(one + 2), read(0, 1), Trouble::Nonsense),
        (Act::Written(u32::MAX), read(0, 1), Trouble::Nonsense),
        (Act::Written(2), write(0, 1), Trouble::Nonsense),
        (Act::Written(2), FLUSH, Trouble::Nonsense),
        (Act::Index(1), read(0, 1), Trouble::Nonsense),
        (Act::Index(u16::MAX - 1), write(0, 1), Trouble::Nonsense),
        (Act::First(1), read(0, 1), Trouble::Nonsense),
        (Act::First(u32::MAX), FLUSH, Trouble::Nonsense),
        (Act::Stop, write(0, 16), Trouble::Stopped),
        (Act::Forget, read(0, 1), Trouble::Stopped),
        (Act::Never, read(0, 1), Trouble::TimeOut),
        (Act::Noise, FLUSH, Trouble::TimeOut),
        // It says that some of the bytes are old.
        (Act::Written(one - 1), read(0, 1), Trouble::Error),
        (Act::Written(0), read(0, 1), Trouble::Error),
    ] {
        let computer = with_act(act);
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        assert_eq!(computer.ask(request), error(DISK_FAILED), "{act:?}");
        assert_eq!(computer.world.get().reports, [trouble], "{act:?}");
        // After a reset, it works again, with the same RAM.
        assert!(computer.ask(request).is_ok(), "{act:?}");
        let resets = if trouble == Trouble::Error { 1 } else { 2 };
        assert_eq!(computer.world.get().disk.resets, resets, "{act:?}");
        // One Page for the queue, and four pieces for the only place that is in use.
        let pieces = if matches!(request, Job::Ask(_)) { 0 } else { 4 };
        assert_eq!(computer.count_device_pages(), 1 + pieces);
        assert_eq!(computer.world.get().alarm(), None, "{act:?}");
    }
    // What a disk writes besides the result is only a hint, as long as it is not too much.
    for (written, request) in [(one, read(0, 1)), (0, write(0, 1)), (0, FLUSH)] {
        let computer = with_act(Act::Written(written));
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        assert!(computer.ask(request).is_ok());
    }
}

#[test]
fn the_numbers_of_requests_go_round() {
    let computer = Computer::with(2, |world| world.disk.queue_size = 4);
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    for _ in 0..66_000 {
        assert_eq!(computer.ask(FLUSH), Ok(Answer::Flush));
    }
    assert_eq!(computer.world.get().disk.resets, 1);
}

#[test]
fn a_disk_that_disappears_is_lost() {
    let computer = with_act(Act::Vanish);
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    for _ in 0..3 {
        assert_eq!(computer.ask(read(0, 1)), error(DISK_FAILED));
    }
    let world = computer.world.get();
    assert_eq!(world.reports, [Trouble::Stopped, Trouble::NoReset]);
}

/// Starts with a disk that `change` has changed, and expects this trouble. The next request
/// tries again.
fn expect_trouble(trouble: Trouble, change: impl Fn(&mut World)) {
    let computer = Computer::with(8, &change);
    for _ in 0..2 {
        assert_eq!(computer.ask(Request::Size), error(DISK_FAILED), "{trouble}");
        // The log gets it once.
        assert_eq!(computer.world.get().reports, [trouble]);
    }
    assert!(computer.world.get().disk.seen.is_empty());
}

#[test]
fn a_disk_that_cannot_be_used_is_refused() {
    let features = |features| move |world: &mut World| world.disk.features = features;
    expect_trouble(Trouble::TooOld, features(paper::FLUSH));
    expect_trouble(Trouble::Refused, |world| world.disk.refuses = true);
    expect_trouble(Trouble::GoesAround, |world| world.is_limited = true);
    expect_trouble(Trouble::NoInterrupt, |world| {
        world.disk.refuses_messages = true
    });
    let failure = Failure::Error(protocol::pci::NO_MESSAGES);
    expect_trouble(Trouble::NotSwitchedOn(failure), |world| {
        world.can_switch_on = false
    });
    for size in [0, 1, 3] {
        expect_trouble(Trouble::NoQueue, |world| world.disk.queue_size = size);
    }
    // Too small for a sector, or for a whole block.
    for (size, count) in [(0, 126), (511, 126), (512, 7), (4_095, 1)] {
        expect_trouble(Trouble::NoQueue, |world| {
            world.disk.size_limit = size;
            world.disk.count_limit = count;
        });
    }
    expect_trouble(Trouble::Restless, |world| world.disk.is_restless = true);
    // The register for notifying lies behind its structure, or at an odd place.
    for notify in [(1, 4_096), (u16::MAX, u32::MAX), (1, 4_095), (1, 3)] {
        expect_trouble(Trouble::NoRegisters, |world| {
            world.disk.set_notify(notify.0, notify.1);
        });
    }
}

#[test]
fn a_disk_can_have_its_addresses_translated() {
    for is_limited in [false, true] {
        let computer = Computer::with(8, |world| {
            world.disk.features |= paper::ACCESS_PLATFORM;
            world.is_limited = is_limited;
        });
        assert!(computer.ask(Request::Size).is_ok());
    }
}

/// Changes some bytes in the settings.
fn settings(place: usize, bytes: &'static [u8]) -> impl Fn(&mut World) {
    move |world| world.disk.settings[place..place + bytes.len()].copy_from_slice(bytes)
}

#[test]
fn wrong_settings_lead_nowhere() {
    let missing = Trouble::NoRegisters;
    for (trouble, place, bytes) in [
        // Another maker, and a network card.
        (Trouble::WrongDevice, 0, &[0x86, 0x80][..]),
        (Trouble::WrongDevice, 2, &[0x41, 0x10]),
        // No list, an empty one, and one that goes round in a circle.
        (missing, 6, &[0, 0]),
        (missing, 0x34, &[0]),
        (missing, 0x99, &[0x98]),
        (missing, 0x71, &[0x84]),
        // The common structure: too short a capability, an unknown area, ports, a second
        // half, an odd offset, and too small.
        (missing, 0x52, &[15]),
        (missing, 0x54, &[6]),
        (missing, 0x54, &[0]),
        (missing, 0x54, &[5]),
        (missing, 0x54, &[2]),
        (missing, 0x58, &[2]),
        (missing, 0x5c, &[55, 0]),
        (missing, 0x5c, &[0, 0]),
        // It ends behind the last address.
        (Trouble::Outside, 0x24, &[0xff; 4]),
        (Trouble::Outside, 0x58, &[0, 0, 0, 1]),
        // The structure of the disk, and the one for notifying.
        (missing, 0x7c, &[7, 0]),
        (Trouble::Outside, 0x78, &[0, 0, 0, 0xf0]),
        (missing, 0x73, &[9]),
        (missing, 0x86, &[19]),
        (missing, 0x90, &[1, 0]),
        // The table for messages.
        (Trouble::NoInterrupt, 0x98, &[0x12]),
        (Trouble::NoInterrupt, 0x9c, &[7]),
        (Trouble::NoInterrupt, 0x9c, &[0]),
        (Trouble::Outside, 0x9c, &[1, 0x10]),
    ] {
        expect_trouble(trouble, settings(place, bytes));
    }
}

#[test]
fn the_first_structure_that_can_be_right_counts() {
    // The one that is only for `pci` itself (5) gets a common structure in an unknown area.
    let computer = Computer::with(8, |world| {
        let settings = &mut world.disk.settings;
        settings[0x43] = 1;
        settings[0x44] = 9;
        settings[0x34] = 0x40;
        settings[0x41] = 0x98;
        settings[0x51] = 0;
    });
    assert!(computer.ask(Request::Size).is_ok());
    // Two could be right. The second one leads to other registers.
    let computer = Computer::with(8, |world| {
        let settings = &mut world.disk.settings;
        settings[0x40..0x50].copy_from_slice(&[9, 0, 16, 1, 4, 0, 0, 0, 0, 16, 0, 0, 0, 16, 0, 0]);
    });
    assert!(computer.ask(Request::Size).is_ok());
}

#[test]
fn several_structures_can_share_a_page() {
    // The table for messages lies behind the settings of the disk, in the same Page.
    let computer = Computer::new(8);
    assert!(computer.ask(Request::Size).is_ok());
    let mapped = computer.world.get().mapped.len();
    assert_eq!(mapped, 4);
}

#[test]
fn without_ram_the_next_request_tries_again() {
    let failure = Trouble::NoMemory(Failure::Error(Error::OutOfMemory));
    // For the queue.
    let mut parts = Parts::new(8, true, |_| {});
    parts.refuse_after(0);
    assert_eq!(parts.disk.ready().unwrap_err(), failure);
    assert!(parts.disk.ready().is_ok());
    // For the blocks. What the server has got already is still in use.
    let computer = parts.into_computer();
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    assert_eq!(computer.count_device_pages(), 2);
    computer.refuse_after(3);
    assert_eq!(computer.ask(read(0, 1)), error(DISK_FAILED));
    assert_eq!(computer.world.get().reports, [failure]);
    assert_eq!(computer.ask(read(0, 1)), Ok(Answer::Finish));
    assert_eq!(computer.count_device_pages(), 2 + 5);
}

#[test]
fn the_time_out_is_five_seconds() {
    for is_steady in [true, false] {
        let mut parts = Parts::new(8, is_steady, |_| {});
        assert!(parts.disk.ready().is_ok());
        let computer = parts.into_computer();
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        for has_false_alarms in [false, true] {
            computer.world.get().has_false_alarms = has_false_alarms;
            // Not too early.
            let slow = Act::Work(4_990_000);
            computer.world.get().disk.acts.push_back(slow);
            assert_eq!(computer.ask(read(0, 1)), Ok(Answer::Finish));
            computer.world.get().disk.acts.push_back(Act::Never);
            let before = computer.world.get().now;
            assert_eq!(computer.ask(read(0, 1)), error(DISK_FAILED));
            let took = computer.world.get().now - before;
            // With whole seconds, a false alarm costs up to two more.
            let most = if is_steady || !has_false_alarms {
                5_010_000
            } else {
                7_010_000
            };
            assert!((5_000_000..most).contains(&took), "{took} {is_steady}");
            assert!(computer.ask(Request::Size).is_ok());
        }
    }
}

#[test]
fn an_interrupt_that_gets_lost_costs_only_time() {
    let computer = with_act(Act::Silent);
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    assert_eq!(computer.ask(read(0, 1)), Ok(Answer::Finish));
    assert_eq!(computer.world.get().disk.resets, 1);
}

#[test]
fn an_answer_after_the_time_out_does_no_harm() {
    let computer = with_act(Act::Work(5 * SECOND + 300_000));
    computer.world.get().disk.reset_takes = SECOND;
    let buffer = computer.open_buffer(CLIENT).unwrap();
    let before = vec![0xee; 4_096];
    buffer.write(0, &before).unwrap();
    assert_eq!(computer.ask(read(3, 1)), error(DISK_FAILED));
    // The answer comes during the reset, into the old RAM. The paper disk checks that the driver
    // leaves this RAM alone until the reset is done.
    let started = computer.world.get().now;
    buffer.write(0, &[0x11; 4_096]).unwrap();
    assert_eq!(computer.ask(write(1, 1)), Ok(Answer::Finish));
    assert!(computer.world.get().now >= started + SECOND);
    let world = computer.world.get();
    assert!(world.disk.blocks[4_096..8_192] == [0x11; 4_096]);
    assert_eq!(world.disk.resets, 2);
}

#[test]
fn without_the_end_of_a_reset_nothing_works_any_more() {
    let computer = with_act(Act::Never);
    computer.world.get().disk.reset_takes = 5 * SECOND + 100_000;
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    assert_eq!(computer.ask(read(0, 1)), error(DISK_FAILED));
    let before = computer.world.get().now;
    assert_eq!(computer.ask(read(0, 1)), error(DISK_FAILED));
    let after = computer.world.get().now;
    assert!((5_000_000..5_100_000).contains(&(after - before)));
    // It would be ready now, but nobody uses it any more.
    computer.world.get().now += SECOND;
    for request in [read(0, 1), write(0, 1), FLUSH, SIZE] {
        let before = computer.world.get().now;
        assert_eq!(computer.ask(request), error(DISK_FAILED));
        assert_eq!(computer.world.get().now, before, "it does not wait again");
    }
    let world = computer.world.get();
    assert_eq!(world.reports, [Trouble::TimeOut, Trouble::NoReset]);
}

#[test]
fn a_new_clock_gives_the_full_time_again() {
    for is_steady in [true, false] {
        let mut parts = Parts::new(8, is_steady, |_| {});
        assert!(parts.disk.ready().is_ok());
        let computer = parts.into_computer();
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        let start = computer.world.get().now;
        // The clock ends after 4 seconds, and the next one comes a second later.
        computer.world.get().clock_ends = Some(start + 4 * SECOND);
        computer.world.get().clock_starts = Some(start + 5 * SECOND);
        computer
            .world
            .get()
            .disk
            .acts
            .push_back(Act::Work(9_500_000));
        assert_eq!(computer.ask(read(0, 1)), Ok(Answer::Finish));
        computer.world.get().disk.acts.push_back(Act::Never);
        assert_eq!(computer.ask(read(0, 1)), error(DISK_FAILED));
    }
}

#[test]
fn without_a_clock_the_counter_counts() {
    for is_steady in [true, false] {
        let mut parts = Parts::new(8, is_steady, |_| {});
        parts.world.end_clock();
        assert!(parts.disk.ready().is_ok());
        let computer = parts.into_computer();
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        computer
            .world
            .get()
            .disk
            .acts
            .push_back(Act::Work(4 * SECOND));
        assert_eq!(computer.ask(read(0, 1)), Ok(Answer::Finish));
        computer.world.get().disk.acts.push_back(Act::Never);
        let before = computer.world.get().now;
        assert_eq!(computer.ask(read(0, 1)), error(DISK_FAILED));
        let took = computer.world.get().now - before;
        assert!((4_990_000..5_100_000).contains(&took), "{took}");
        assert!(computer.world.get().alarms.is_empty());
        // As soon as there is one again, it sleeps.
        computer.world.start_clock();
        assert_eq!(computer.ask(read(0, 1)), Ok(Answer::Finish));
        assert!(!computer.world.get().alarms.is_empty());
    }
}

#[test]
fn a_clock_that_ends_between_two_requests_is_replaced() {
    let computer = Computer::new(8);
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    for _ in 0..90 {
        assert_eq!(computer.ask(read(0, 1)), Ok(Answer::Finish));
        computer.world.end_clock();
        computer.world.start_clock();
    }
    // The server forgets the old ones: the client and the last clock are left.
    assert_eq!(computer.ask(read(0, 1)), Ok(Answer::Finish));
    assert_eq!(computer.watched().len(), 2);
}

#[test]
fn a_disk_that_interrupts_all_the_time_cannot_outlast_a_broken_clock() {
    let computer = with_act(Act::Noise);
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    computer.world.get().is_broken = true;
    assert_eq!(computer.ask(read(0, 1)), error(DISK_FAILED));
}

#[test]
fn an_alarm_ends_with_its_request() {
    let computer = Computer::new(8);
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    assert_eq!(computer.ask(read(0, 1)), Ok(Answer::Finish));
    let world = computer.world.get();
    assert_eq!((world.alarm(), world.alarms.last()), (None, Some(&0)));
}

#[test]
fn it_can_only_reset_the_disk() {
    for takes in [0, SECOND, 4_900_000] {
        let mut parts = Parts::new(8, true, |world| world.disk.reset_takes = takes);
        parts.listen();
        assert_eq!(parts.disk.reset(), Ok(()));
        let world = parts.world.get();
        assert_eq!((world.disk.resets, world.disk.is_on), (1, false));
        assert_eq!(world.mapped.len(), 1, "only the common structure");
        drop(world);
        assert_eq!(parts.into_computer().count_device_pages(), 0);
    }
    // Neither the features nor an interrupt matter.
    let mut parts = Parts::new(8, true, |world| {
        world.disk.features = 0;
        world.disk.queue_size = 0;
        world.disk.settings[0x98] = 0;
    });
    parts.listen();
    assert_eq!(parts.disk.reset(), Ok(()));

    let mut parts = Parts::new(8, true, |world| world.disk.reset_takes = 6 * SECOND);
    parts.listen();
    let result = parts.disk.reset();
    assert_eq!(result, Err(Trouble::NoReset));
    assert_eq!(parts.world.get().reports, [Trouble::NoReset]);
}
