//! Several requests at the same time: their places, their order, their times, and what a new
//! client finds.

use disk::Trouble;
use protocol::disk::{Answer, DISK_FAILED, Request};
use protocol::{Argument, Error};
use runtime::root::Mapping;

use crate::error;
use crate::paper::{self, Act};
use crate::world::{CLIENT, Computer, Parts, SECOND, World};

const BLOCK: usize = 4_096;
/// How many bytes a place has.
const PLACE: usize = 16 * BLOCK;

fn read(first: u64, count: u64, place: u64) -> Request {
    Request::BeginRead {
        first,
        count,
        place,
    }
}

fn write(first: u64, count: u64, place: u64) -> Request {
    Request::BeginWrite {
        first,
        count,
        place,
    }
}

fn finish(place: u64) -> Request {
    Request::Finish { place }
}

/// A disk that is ready, and its client with a buffer. `change` can change the world before.
fn start(blocks: usize, change: impl FnOnce(&mut World)) -> (Computer, Mapping) {
    let computer = Computer::with(blocks, change);
    let buffer = computer.open_buffer(CLIENT).unwrap();
    assert!(computer.ask(Request::Size).is_ok());
    (computer, buffer)
}

impl Computer {
    /// Decides what the disk does with the next requests.
    fn plan(&self, acts: impl IntoIterator<Item = Act>) {
        self.world.get().disk.acts.extend(acts);
    }

    /// Asks for something for which the server need not wait.
    fn at_once(&self, request: Request) -> Result<Answer, protocol::Failure> {
        let waiting = self.begin(request);
        waiting.result().expect("the answer comes at once")
    }

    fn now(&self) -> u64 {
        self.world.get().now
    }
}

/// The bytes at this place of the buffer.
fn at(buffer: &Mapping, place: usize, count: usize) -> Vec<u8> {
    let mut bytes = vec![0; count * BLOCK];
    buffer.read((place * PLACE) as u64, &mut bytes).unwrap();
    bytes
}

fn fill(buffer: &Mapping, place: usize, byte: u8) {
    buffer
        .write((place * PLACE) as u64, &[byte; PLACE])
        .unwrap();
}

#[test]
fn eight_reads_run_at_once_and_end_in_any_order() {
    let (computer, buffer) = start(128, |_| {});
    // The first one ends last.
    computer.plan((0..8).map(|place| Act::Work((9 - place) * 100_000)));
    let began = computer.now();
    for place in 0..8 {
        let answer = computer.at_once(read(place * 16, 16, place));
        assert_eq!(answer, Ok(Answer::BeginRead));
    }
    for place in [3, 0, 7, 1, 2, 6, 5, 4] {
        assert_eq!(computer.ask(finish(place)), Ok(Answer::Finish));
        let start = usize::try_from(place).unwrap() * PLACE;
        let bytes = at(&buffer, start / PLACE, 16);
        assert!(computer.world.get().disk.blocks[start..start + PLACE] == bytes);
    }
    let world = computer.world.get();
    assert_eq!(world.disk.most_running, 8);
    // As long as the slowest one, and not as long as all together.
    assert!(world.now - began < 1_000_000);
    drop(world);
    // One Page for the queue, and 32 pieces for the blocks. They are used again.
    assert_eq!(computer.count_device_pages(), 33);
    assert_eq!(computer.ask(read(0, 16, 7)), Ok(Answer::BeginRead));
    assert_eq!(computer.count_device_pages(), 33);
}

#[test]
fn a_small_queue_only_takes_longer() {
    for (queue, size, count) in [
        (4, 1 << 20, 126),
        (8, 4_096, 126),
        (16, 512, 126),
        (64, 512, 8),
    ] {
        let (computer, buffer) = start(128, |world| {
            world.disk.queue_size = queue;
            world.disk.size_limit = size;
            world.disk.count_limit = count;
        });
        for place in 0..8 {
            fill(&buffer, place, 0x80 + place as u8);
            let first = 16 * place as u64;
            let answer = computer.at_once(write(first, 16, place as u64));
            assert_eq!(answer, Ok(Answer::BeginWrite));
        }
        assert_eq!(computer.ask(Request::Flush), Ok(Answer::Flush));
        for place in 0..8 {
            assert_eq!(computer.at_once(finish(place)), Ok(Answer::Finish));
        }
        let world = computer.world.get();
        for (place, bytes) in world.disk.blocks.chunks(PLACE).enumerate() {
            assert!(bytes.iter().all(|byte| *byte == 0x80 + place as u8));
        }
        assert_eq!(world.disk.seen.last(), Some(&(4, 0, 0, 0)));
    }
}

#[test]
fn a_place_is_taken_until_finish() {
    let (computer, _buffer) = start(8, |_| {});
    let argument = |argument| error(Error::InvalidArgument(argument));
    assert_eq!(computer.at_once(finish(0)), error(Error::NotFound));
    for place in [8, 9, u64::MAX] {
        assert_eq!(computer.at_once(finish(place)), argument(Argument::Word1));
        // The number of blocks comes first, and the place before everything else.
        let answer = computer.at_once(read(99, 1, place));
        assert_eq!(answer, argument(Argument::Word3));
        let answer = computer.at_once(read(99, 0, place));
        assert_eq!(answer, argument(Argument::Word2));
    }
    // A request that has not begun takes no place.
    assert_eq!(computer.at_once(read(8, 1, 2)), argument(Argument::Word1));
    assert_eq!(computer.at_once(finish(2)), error(Error::NotFound));

    for act in [Act::Work(100), Act::Result(1)] {
        let has_worked = act == Act::Work(100);
        computer.plan([act]);
        assert_eq!(computer.at_once(read(0, 1, 2)), Ok(Answer::BeginRead));
        for request in [read(1, 1, 2), write(1, 1, 2), read(99, 1, 2)] {
            assert_eq!(computer.at_once(request), error(Error::AlreadyExists));
        }
        computer.pass(1_000);
        // Also when the disk has finished it.
        let answer = computer.at_once(write(1, 1, 2));
        assert_eq!(answer, error(Error::AlreadyExists));
        let expected = if has_worked {
            Ok(Answer::Finish)
        } else {
            error(DISK_FAILED)
        };
        assert_eq!(computer.at_once(finish(2)), expected);
        assert_eq!(computer.at_once(finish(2)), error(Error::NotFound));
    }
}

#[test]
fn finish_and_flush_need_a_buffer() {
    let computer = Computer::new(8);
    assert_eq!(computer.at_once(finish(9)), error(Error::NotAllowed));
    assert_eq!(computer.at_once(Request::Flush), error(Error::NotAllowed));
}

#[test]
fn a_write_takes_its_blocks_at_once() {
    let (computer, buffer) = start(8, |_| {});
    fill(&buffer, 1, 0x11);
    computer.plan([Act::Work(SECOND)]);
    assert_eq!(computer.at_once(write(3, 2, 1)), Ok(Answer::BeginWrite));
    fill(&buffer, 1, 0x22);
    assert_eq!(computer.ask(finish(1)), Ok(Answer::Finish));
    let world = computer.world.get();
    assert!(world.disk.blocks[3 * BLOCK..5 * BLOCK] == [0x11; 2 * BLOCK]);
}

#[test]
fn a_finish_that_gave_up_can_be_asked_again() {
    let (computer, _buffer) = start(8, |_| {});
    computer.plan([Act::Work(SECOND)]);
    computer.at_once(read(0, 1, 0)).unwrap();
    let old = computer.begin(finish(0));
    assert_eq!(old.result(), None);
    // The next message of the same program ends the wait.
    let new = computer.begin(finish(0));
    assert_eq!(old.result(), Some(error(Error::Gone)));
    assert_eq!(computer.wait(&new), Ok(Answer::Finish));

    // The same with a flush. The write itself goes on.
    computer.plan([Act::Work(SECOND), Act::Work(SECOND)]);
    computer.at_once(write(0, 1, 0)).unwrap();
    let flush = computer.begin(Request::Flush);
    assert_eq!(flush.result(), None);
    computer.pass(SECOND + SECOND / 2);
    let new = computer.begin(Request::Flush);
    assert_eq!(flush.result(), Some(error(Error::Gone)));
    assert_eq!(computer.wait(&new), Ok(Answer::Flush));
    assert_eq!(computer.at_once(finish(0)), Ok(Answer::Finish));
}

#[test]
fn a_flush_that_nobody_awaits_still_tells_of_its_failure() {
    let (computer, _buffer) = start(8, |_| {});
    computer.plan([Act::Work(100), Act::Result(1)]);
    computer.at_once(write(0, 1, 0)).unwrap();
    computer.pass(1_000);
    let flush = computer.begin(Request::Flush);
    assert_eq!(flush.result(), None);
    computer.at_once(finish(0)).unwrap();
    computer.pass(1_000);
    assert_eq!(computer.ask(Request::Flush), error(DISK_FAILED));
    assert_eq!(computer.ask(Request::Flush), Ok(Answer::Flush));
}

#[test]
fn flush_waits_for_the_writes_and_not_for_the_reads() {
    let (computer, _buffer) = start(64, |_| {});
    computer.plan([
        Act::Work(3 * SECOND),
        Act::Work(SECOND),
        Act::Work(2 * SECOND),
    ]);
    let began = computer.now();
    computer.at_once(read(0, 1, 0)).unwrap();
    computer.at_once(write(1, 1, 1)).unwrap();
    computer.at_once(write(2, 1, 2)).unwrap();
    assert_eq!(computer.ask(Request::Flush), Ok(Answer::Flush));
    let took = computer.now() - began;
    assert!((2 * SECOND..2 * SECOND + 1_000).contains(&took), "{took}");
    let kinds = computer.world.get().disk.seen.clone();
    let kinds: Vec<_> = kinds.into_iter().map(|(kind, ..)| kind).collect();
    assert_eq!(kinds, [0, 1, 1, 4]);
    // The places stay taken.
    let answer = computer.at_once(read(0, 1, 1));
    assert_eq!(answer, error(Error::AlreadyExists));
    for place in [1, 2, 0] {
        assert_eq!(computer.ask(finish(place)), Ok(Answer::Finish));
    }
}

#[test]
fn flush_covers_every_write_that_has_failed() {
    for is_finished in [false, true] {
        let (computer, _buffer) = start(64, |_| {});
        computer.plan([Act::Work(100), Act::Result(1), Act::Work(100)]);
        for place in 0..3 {
            computer.at_once(write(place, 1, place)).unwrap();
        }
        let answers = [Ok(Answer::Finish), error(DISK_FAILED), Ok(Answer::Finish)];
        if is_finished {
            for (place, answer) in (0..).zip(&answers) {
                assert_eq!(computer.ask(finish(place)), *answer);
            }
        }
        assert_eq!(computer.ask(Request::Flush), error(DISK_FAILED));
        // `finish` says which one it was.
        if !is_finished {
            for (place, answer) in (0..).zip(&answers) {
                assert_eq!(computer.at_once(finish(place)), *answer);
            }
        }
        // The next one counts only for writes that have begun since.
        assert_eq!(computer.ask(Request::Flush), Ok(Answer::Flush));
        computer.at_once(write(1, 1, 1)).unwrap();
        assert_eq!(computer.ask(Request::Flush), Ok(Answer::Flush));
    }
}

#[test]
fn a_read_that_fails_does_not_matter_for_flush() {
    let (computer, _buffer) = start(64, |_| {});
    computer.plan([Act::Work(100), Act::Result(1)]);
    computer.at_once(write(1, 1, 1)).unwrap();
    computer.at_once(read(2, 1, 2)).unwrap();
    assert_eq!(computer.ask(finish(2)), error(DISK_FAILED));
    assert_eq!(computer.ask(Request::Flush), Ok(Answer::Flush));
}

#[test]
fn a_flush_has_five_seconds_of_its_own() {
    let (computer, _buffer) = start(64, |_| {});
    computer.plan([Act::Work(4 * SECOND), Act::Work(4 * SECOND)]);
    computer.at_once(write(1, 1, 1)).unwrap();
    assert_eq!(computer.ask(Request::Flush), Ok(Answer::Flush));

    computer.plan([Act::Work(4 * SECOND), Act::Never]);
    let began = computer.now();
    computer.at_once(write(1, 1, 2)).unwrap();
    assert_eq!(computer.ask(Request::Flush), error(DISK_FAILED));
    let took = computer.now() - began;
    assert!((9 * SECOND..9 * SECOND + 10_000).contains(&took), "{took}");
}

#[test]
fn the_time_counts_from_the_begin_of_each_request() {
    for is_steady in [true, false] {
        let mut parts = Parts::new(64, is_steady, |_| {});
        assert!(parts.disk.ready().is_ok());
        let computer = parts.into_computer();
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        computer.plan([Act::Work(4_500_000), Act::Never, Act::Work(4 * SECOND)]);
        let began = computer.now();
        computer.at_once(read(0, 1, 0)).unwrap();
        computer.pass(SECOND);
        computer.at_once(read(1, 1, 1)).unwrap();
        computer.pass(2 * SECOND);
        computer.at_once(write(2, 1, 2)).unwrap();
        // Nobody has called `finish`, but the server notices it.
        while computer.world.get().reports.is_empty() {
            computer.step();
        }
        let took = computer.now() - began;
        // Without a steady counter, the clock knows only whole seconds.
        let most = if is_steady { 6_010_000 } else { 8_010_000 };
        assert!((6_000_000..most).contains(&took), "{took} {is_steady}");
        assert_eq!(computer.world.get().reports, [Trouble::TimeOut]);
        // The reset ends all that are in progress, and does not change those before.
        assert_eq!(computer.at_once(finish(0)), Ok(Answer::Finish));
        assert_eq!(computer.at_once(finish(1)), error(DISK_FAILED));
        // The answers come before the end of the time only if the disk has finished it.
        if is_steady {
            assert_eq!(computer.at_once(finish(2)), error(DISK_FAILED));
        }
    }
}

#[test]
fn a_new_clock_gives_every_request_the_full_time() {
    for is_steady in [true, false] {
        let mut parts = Parts::new(64, is_steady, |_| {});
        assert!(parts.disk.ready().is_ok());
        let computer = parts.into_computer();
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        let began = computer.now();
        computer.world.get().clock_ends = Some(began + 4 * SECOND);
        computer.world.get().clock_starts = Some(began + 4 * SECOND);
        computer.plan([Act::Work(8_500_000), Act::Never]);
        computer.at_once(read(0, 1, 0)).unwrap();
        computer.pass(3 * SECOND);
        computer.at_once(read(1, 1, 1)).unwrap();
        if is_steady {
            // The counter knows better how long it was, and the alarm is only set again.
            while computer.world.get().reports.is_empty() {
                computer.step();
            }
        } else {
            assert_eq!(computer.ask(finish(0)), Ok(Answer::Finish));
            assert_eq!(computer.ask(finish(1)), error(DISK_FAILED));
        }
    }
}

#[test]
fn when_flush_answers_no_write_is_in_progress() {
    let (computer, _buffer) = start(64, |world| world.disk.reset_takes = 0);
    computer.world.get().disk.reset_takes = 2 * SECOND;
    // It still writes during the reset.
    computer.plan([Act::Never, Act::Work(6 * SECOND)]);
    let began = computer.now();
    computer.at_once(write(1, 1, 1)).unwrap();
    computer.at_once(write(2, 1, 2)).unwrap();
    assert_eq!(computer.ask(Request::Flush), error(DISK_FAILED));
    // Five seconds for the writes, and two for the reset.
    assert!(computer.now() - began >= 7 * SECOND);
    assert_eq!(computer.world.get().disk.due(), None);
}

#[test]
fn a_reset_loses_the_cache() {
    for has_cache in [true, false] {
        let (computer, _buffer) = start(64, |world| {
            if !has_cache {
                world.disk.features &= !paper::FLUSH;
            }
        });
        computer.at_once(write(1, 1, 1)).unwrap();
        assert_eq!(computer.ask(finish(1)), Ok(Answer::Finish));
        // A read brings the reset, so no write has failed.
        computer.plan([Act::Stop]);
        computer.at_once(read(2, 1, 2)).unwrap();
        assert_eq!(computer.ask(finish(2)), error(DISK_FAILED));
        // The disk works again.
        assert!(computer.ask(Request::Size).is_ok());
        let expected = if has_cache {
            error(DISK_FAILED)
        } else {
            Ok(Answer::Flush)
        };
        assert_eq!(computer.ask(Request::Flush), expected);
        assert_eq!(computer.ask(Request::Flush), Ok(Answer::Flush));
    }
}

#[test]
fn a_reset_after_a_flush_loses_nothing() {
    let (computer, _buffer) = start(64, |_| {});
    computer.at_once(write(1, 1, 1)).unwrap();
    assert_eq!(computer.ask(Request::Flush), Ok(Answer::Flush));
    computer.plan([Act::Stop]);
    computer.at_once(read(2, 1, 2)).unwrap();
    assert_eq!(computer.ask(finish(2)), error(DISK_FAILED));
    assert_eq!(computer.ask(Request::Flush), Ok(Answer::Flush));
}

#[test]
fn a_new_client_waits_for_the_writes_of_the_old_one() {
    let (computer, buffer) = start(64, |_| {});
    fill(&buffer, 0, 0x33);
    computer.plan([Act::Work(3 * SECOND), Act::Work(SECOND)]);
    computer.at_once(write(5, 1, 0)).unwrap();
    computer.at_once(read(6, 1, 1)).unwrap();
    let old = computer.begin(finish(0));
    computer.end(CLIENT);
    let began = computer.now();
    let waiting = computer.begin_as(10, Request::Buffer);
    assert_eq!(waiting.result(), None);
    // There is room for one only.
    let third = computer.begin_as(11, Request::Buffer);
    assert_eq!(third.result(), Some(error(Error::LimitReached)));
    let answer = computer.wait(&waiting).unwrap();
    assert!(computer.now() - began >= 2_900_000);
    assert!(computer.world.get().disk.blocks[5 * BLOCK..6 * BLOCK] == [0x33; BLOCK]);
    assert_eq!(old.result(), None);
    let _new = computer.map_buffer(10, answer).unwrap();
    // All places are free.
    for place in 0..8 {
        let answer = computer.ask_as(10, finish(place));
        assert_eq!(answer, error(Error::NotFound));
    }
}

#[test]
fn a_new_client_waits_for_the_end_of_the_reset() {
    let (computer, _buffer) = start(64, |_| {});
    computer.world.get().disk.reset_takes = 2 * SECOND;
    computer.plan([Act::Never]);
    let began = computer.now();
    computer.at_once(write(5, 1, 0)).unwrap();
    computer.end(CLIENT);
    let _new = computer.open_buffer(10).unwrap();
    assert!(computer.now() - began >= 7 * SECOND);
    assert_eq!(computer.world.get().disk.due(), None);
}

#[test]
fn if_the_reset_never_ends_only_the_buffer_is_left() {
    let (computer, _buffer) = start(64, |_| {});
    computer.world.get().disk.reset_takes = 60 * SECOND;
    computer.plan([Act::Never]);
    computer.at_once(write(5, 1, 0)).unwrap();
    computer.end(CLIENT);
    let _new = computer.open_buffer(10).unwrap();
    for request in [read(0, 1, 0), write(0, 1, 0), Request::Flush, Request::Size] {
        assert_eq!(computer.ask_as(10, request), error(DISK_FAILED));
    }
    assert_eq!(computer.ask_as(10, finish(0)), error(Error::NotFound));
    let reports = &computer.world.get().reports;
    assert_eq!(reports[..], [Trouble::TimeOut, Trouble::NoReset]);
}

/// A read that was over before the disk was given up still brings its blocks.
#[test]
fn what_had_ended_before_the_disk_was_given_up_still_counts() {
    let (computer, buffer) = start(64, |_| {});
    computer.world.get().disk.reset_takes = 60 * SECOND;
    let expected = computer.world.get().disk.blocks[3 * BLOCK..5 * BLOCK].to_vec();
    computer.plan([Act::Work(100), Act::Work(100), Act::Result(1), Act::Never]);
    computer.at_once(read(3, 2, 1)).unwrap();
    computer.at_once(write(7, 1, 2)).unwrap();
    computer.at_once(read(8, 1, 3)).unwrap();
    computer.at_once(read(9, 1, 4)).unwrap();
    assert_eq!(computer.ask(finish(4)), error(DISK_FAILED));
    assert_eq!(computer.ask(Request::Size), error(DISK_FAILED));
    let reports = computer.world.get().reports.clone();
    assert_eq!(reports.last(), Some(&Trouble::NoReset));
    assert_eq!(computer.ask(finish(1)), Ok(Answer::Finish));
    assert_eq!(at(&buffer, 1, 2), expected);
    assert_eq!(computer.ask(finish(2)), Ok(Answer::Finish));
    assert_eq!(computer.ask(finish(3)), error(DISK_FAILED));
    assert_eq!(computer.ask(finish(3)), error(Error::NotFound));
}

#[test]
fn a_new_client_can_end_too_or_give_up() {
    let (computer, _buffer) = start(64, |_| {});
    computer.plan([Act::Work(3 * SECOND)]);
    computer.at_once(write(5, 1, 0)).unwrap();
    computer.end(CLIENT);
    let second = computer.begin_as(10, Request::Buffer);
    assert_eq!(second.result(), None);
    computer.end(10);
    let third = computer.begin_as(11, Request::Buffer);
    assert_eq!(third.result(), None);
    // It asks for something else instead, so it is no client.
    let answer = computer.ask_as(11, finish(0));
    assert_eq!(answer, error(Error::NotAllowed));
    assert_eq!(third.result(), Some(error(Error::Gone)));
    let fourth = computer.begin_as(12, Request::Buffer);
    assert!(computer.wait(&fourth).is_ok());
}

#[test]
fn a_client_that_ends_while_it_waits_leaves_a_free_reply() {
    // The program has two Replies, so one that gets lost would stop the server.
    let (computer, _buffer) = start(64, |_| {});
    let mut client = CLIENT;
    for next in 100..120 {
        computer.plan([Act::Work(SECOND)]);
        let answer = computer.ask_as(client, write(5, 1, 0));
        assert_eq!(answer, Ok(Answer::BeginWrite));
        let request = if next % 2 == 0 {
            Request::Flush
        } else {
            finish(0)
        };
        assert_eq!(computer.begin_as(client, request).result(), None);
        computer.end(client);
        let _buffer = computer.open_buffer(next).unwrap();
        client = next;
    }
}

#[test]
fn without_a_clock_requests_still_run_and_time_out() {
    let (computer, buffer) = start(64, |_| {});
    computer.world.end_clock();
    computer.plan([Act::Work(SECOND), Act::Never]);
    computer.at_once(read(3, 1, 3)).unwrap();
    computer.at_once(write(4, 1, 4)).unwrap();
    // The server has gone on by itself until both have ended.
    assert_eq!(computer.world.get().reports, [Trouble::TimeOut]);
    assert_eq!(computer.at_once(finish(3)), Ok(Answer::Finish));
    let bytes = at(&buffer, 3, 1);
    assert!(computer.world.get().disk.blocks[3 * BLOCK..4 * BLOCK] == bytes);
    assert_eq!(computer.at_once(finish(4)), error(DISK_FAILED));
    assert_eq!(computer.at_once(Request::Flush), error(DISK_FAILED));
}

#[test]
fn the_first_flush_of_a_new_client_tells_of_the_old_one() {
    for (acts, expected) in [
        // The write fails, or it works and a reset follows. In the last case, nothing is wrong.
        (vec![Act::Result(1)], error(DISK_FAILED)),
        (vec![Act::Work(100), Act::Stop], error(DISK_FAILED)),
        (vec![Act::Work(100), Act::Work(100)], Ok(Answer::Flush)),
    ] {
        let (computer, _buffer) = start(64, |_| {});
        computer.plan(acts);
        computer.at_once(write(5, 1, 0)).unwrap();
        computer.at_once(read(6, 1, 1)).unwrap();
        computer.end(CLIENT);
        let _new = computer.open_buffer(10).unwrap();
        computer.world.get().disk.acts.clear();
        assert_eq!(computer.ask_as(10, Request::Flush), expected);
        assert_eq!(computer.ask_as(10, Request::Flush), Ok(Answer::Flush));
    }
}

#[test]
fn a_disk_with_another_size_is_given_up() {
    let (computer, _buffer) = start(64, |_| {});
    computer.plan([Act::Stop]);
    computer.at_once(read(0, 1, 0)).unwrap();
    assert_eq!(computer.ask(finish(0)), error(DISK_FAILED));
    computer.world.get().disk.sectors = Some(32 * 8);
    assert_eq!(computer.ask(Request::Size), error(DISK_FAILED));
    // Also if it has the old size again.
    computer.world.get().disk.sectors = None;
    for request in [read(0, 1, 0), write(0, 1, 0), Request::Flush, Request::Size] {
        assert_eq!(computer.ask(request), error(DISK_FAILED));
    }
    assert!(computer.ask(Request::Describe).is_ok());
    assert!(computer.ask(Request::Buffer).is_ok());
    let reports = &computer.world.get().reports;
    assert_eq!(reports[..], [Trouble::Stopped, Trouble::OtherSize]);
}

#[test]
fn a_request_that_ends_in_the_last_moment_has_ended() {
    let (computer, _buffer) = start(64, |_| {});
    // Without its interrupt, the server finds it only when the time is over.
    computer.plan([Act::Silent, Act::Never]);
    computer.at_once(write(1, 1, 1)).unwrap();
    computer.at_once(write(2, 1, 2)).unwrap();
    assert_eq!(computer.ask(finish(2)), error(DISK_FAILED));
    assert_eq!(computer.at_once(finish(1)), Ok(Answer::Finish));
}

/// `cargo test -p disk --features testing`.
#[cfg(feature = "testing")]
mod mischief {
    use super::*;

    #[test]
    fn a_wrong_address_harms_nothing_else() {
        let (computer, buffer) = start(64, |_| {});
        fill(&buffer, 0, 0x44);
        fill(&buffer, 2, 0x55);
        buffer
            .write(
                2 * PLACE as u64 + 5_000,
                b"send the disk to a wrong address",
            )
            .unwrap();
        computer.plan([Act::Work(SECOND)]);
        computer.at_once(write(5, 1, 0)).unwrap();
        computer.at_once(write(8, 2, 2)).unwrap();
        assert_eq!(computer.world.get().disk.blocked, [0x60_0000]);
        assert_eq!(computer.ask(Request::Flush), Ok(Answer::Flush));
        assert_eq!(computer.at_once(finish(0)), Ok(Answer::Finish));
        assert_eq!(computer.at_once(finish(2)), Ok(Answer::Finish));
        let world = computer.world.get();
        assert!(world.disk.blocks[5 * BLOCK..6 * BLOCK] == [0x44; BLOCK]);
        assert!(world.disk.blocks[8 * BLOCK..].starts_with(&[0x55; 4_096 + 904]));
    }

    #[test]
    #[should_panic(expected = "somebody has asked for a crash")]
    fn a_crash_while_the_disk_works() {
        let (computer, buffer) = start(64, |_| {});
        buffer.write(9, b"crash the driver of the disk").unwrap();
        let _ = computer.at_once(write(5, 1, 0));
    }
}
