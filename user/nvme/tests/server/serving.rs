//! The commands of a disk that is ready, and what happens if one goes wrong.

use nvme::{Outcome, Trouble};
use partitions::{Id, Reason};
use protocol::disk::{Answer, DISK_FAILED, READ_ONLY, Request};
use protocol::{Argument, Error, Failure};

use crate::gpt::LINUX;
use crate::paper::{Act, PaperDisk};
use crate::world::{CLIENT, Case, Computer, Job, Parts, SECOND, World};

const FLUSH: Job = Job::Ask(Request::Flush);
const SIZE: Job = Job::Ask(Request::Size);
const FINISHED: Result<Answer, Failure> = Ok(Answer::Finish);
const FAILED: Result<Answer, Failure> = Err(Failure::Error(DISK_FAILED));

/// A server that has begun its service.
fn serve(blocks: u64, change: impl FnOnce(&mut World)) -> Computer {
    let mut parts = Parts::new(blocks, true, change);
    assert_eq!(parts.start(), Outcome::Serve);
    parts.into_computer()
}

const fn begin_read(first: u64, count: u64, place: u64) -> Request {
    Request::BeginRead {
        first,
        count,
        place,
    }
}

const fn begin_write(first: u64, count: u64, place: u64) -> Request {
    Request::BeginWrite {
        first,
        count,
        place,
    }
}

#[test]
fn the_example_of_the_page() {
    // The same numbers as in `docs/spec/partitions.md` and `docs/design/nvme.md`.
    let computer = serve(1, |world| {
        world.disk.resize(900_000_768, 908_389_375, 1_000_000_000);
        world.disk.controller[77] = 2;
    });
    let buffer = computer.open_buffer(CLIENT).unwrap();
    let size = Answer::Size {
        blocks: 1_048_576,
        is_writable: true,
    };
    assert_eq!(computer.ask(SIZE), Ok(size));
    buffer.write(0, &[7; 6 * 4_096]).unwrap();
    assert_eq!(computer.ask(Job::Write(10, 1)), FINISHED);
    assert_eq!(computer.ask(Job::Write(100, 6)), FINISHED);
    let outside = Err(Error::InvalidArgument(Argument::Word1).into());
    assert_eq!(computer.ask(Job::Write(1_048_576, 1)), outside);
    assert_eq!(computer.ask(Job::Write(u64::MAX, 1)), outside);
    assert_eq!(computer.ask(Job::Write(1_048_575, 2)), outside);
    let world = computer.world.get();
    let expected = [(900_000_848, 8), (900_001_568, 32), (900_001_600, 16)];
    assert_eq!(world.disk.writes(), expected);
    assert!(world.disk.block(105) == [7; 4_096]);
    assert_eq!(world.reports, []);
}

#[test]
fn blocks_arrive_where_they_should() {
    let computer = serve(40, |_| {});
    let buffer = computer.open_buffer(CLIENT).unwrap();
    // One address, two addresses, and lists.
    for count in [1, 2, 3, 5, 16] {
        assert_eq!(computer.ask(Job::Read(7, count)), FINISHED);
        for number in 0..count {
            let mut bytes = vec![0; 4_096];
            buffer.read(number * 4_096, &mut bytes).unwrap();
            assert!(bytes == computer.world.get().disk.block(7 + number));
        }
        let new: Vec<_> = (0..count)
            .flat_map(|block| vec![(block + count) as u8; 4_096])
            .collect();
        buffer.write(0, &new).unwrap();
        assert_eq!(computer.ask(Job::Write(20, count)), FINISHED);
        let world = computer.world.get();
        let blocks: Vec<_> = (20..20 + count)
            .flat_map(|number| world.disk.block(number))
            .collect();
        assert!(blocks == new);
    }
}

#[test]
fn a_disk_can_limit_a_command() {
    // MDTS, and how many blocks come at once.
    for (limit, most) in [(0, 16), (1, 2), (2, 4), (3, 8), (4, 16), (5, 16), (255, 16)] {
        let computer = serve(16, |world| world.disk.controller[77] = limit);
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        assert_eq!(computer.ask(Job::Read(0, 15)), FINISHED);
        let world = computer.world.get();
        let first = world.disk.borders.unwrap().0;
        let expected: Vec<_> = (0..15_u64)
            .step_by(most)
            .map(|block| (first + 8 * block, 8 * (15 - block).min(most as u64)))
            .collect();
        assert_eq!(world.disk.reads(), expected);
    }
}

#[test]
fn it_works_on_all_places_at_once() {
    // How many entries a queue has, and how many commands it can hold.
    for (entries, most) in [(65_536, 8), (9, 8), (8, 7), (3, 2), (2, 1)] {
        let computer = serve(200, |world| {
            world.disk.capabilities = world.disk.capabilities & !0xffff | (entries - 1);
        });
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        for round in 0..30 {
            for place in 0..8 {
                // The later ones are faster.
                let time = Act::Work(1_000 - 100 * place);
                computer.world.get().disk.acts.push_back(time);
                let request = if round % 2 == 0 {
                    begin_read(place * 16, 16, place)
                } else {
                    begin_write(place * 16, 16, place)
                };
                assert!(computer.ask(request).is_ok());
            }
            for place in 0..8 {
                assert_eq!(computer.ask(Request::Finish { place }), FINISHED);
            }
        }
        let world = computer.world.get();
        assert_eq!(world.disk.most_running, most);
        assert_eq!(world.disk.resets, 0);
        assert_eq!(world.reports, []);
    }
}

#[test]
fn a_disk_that_takes_commands_slowly_is_not_overrun() {
    // Three entries, and the disk works on a single command. So the entries are free late.
    let computer = serve(200, |world| {
        world.disk.capabilities = world.disk.capabilities & !0xffff | 2;
        world.disk.width = 1;
    });
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    for _ in 0..20 {
        for place in 0..8 {
            assert!(computer.ask(begin_write(place, 1, place)).is_ok());
        }
        assert_eq!(computer.ask(FLUSH), Ok(Answer::Flush));
        for place in 0..8 {
            assert_eq!(computer.ask(Request::Finish { place }), FINISHED);
        }
    }
    assert_eq!(computer.world.get().reports, []);
}

#[test]
fn flush_is_only_for_a_cache() {
    for (cache, expected) in [(0, 0), (6, 0), (1, 1), (7, 1)] {
        let computer = serve(8, |world| world.disk.controller[525] = cache);
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        assert_eq!(computer.ask(Job::Write(0, 1)), FINISHED);
        assert_eq!(computer.ask(FLUSH), Ok(Answer::Flush));
        let world = computer.world.get();
        let flushes = world.disk.seen.iter();
        let flushes = flushes.filter(|seen| (seen.queue, seen.opcode) == (1, 0));
        assert_eq!(flushes.count(), expected);
    }
}

#[test]
fn a_protected_disk_is_only_read() {
    let computer = serve(8, |world| {
        world.disk.namespaces.get_mut(&1).unwrap()[99] = 1;
    });
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    let size = |is_writable| {
        Ok(Answer::Size {
            blocks: 8,
            is_writable,
        })
    };
    assert_eq!(computer.ask(SIZE), size(false));
    assert_eq!(computer.ask(Job::Read(0, 8)), FINISHED);
    let refused = Err(Failure::Error(READ_ONLY));
    assert_eq!(computer.ask(Job::Write(0, 1)), refused);
    // After a reset, it can be another way round.
    computer.world.get().disk.namespaces.get_mut(&1).unwrap()[99] = 0;
    computer.world.get().disk.acts.push_back(Act::Stop);
    assert_eq!(computer.ask(Job::Read(0, 1)), FAILED);
    assert_eq!(computer.ask(SIZE), size(true));
    assert_eq!(computer.ask(Job::Write(0, 1)), FINISHED);
}

#[test]
fn the_rest_behind_the_last_block_is_not_used() {
    let computer = serve(8, |world| {
        world.disk.table.entries[0].last -= 1;
        world.disk.write_table();
        let (first, last) = world.disk.borders.unwrap();
        world.disk.borders = Some((first, last - 1));
    });
    let size = Answer::Size {
        blocks: 7,
        is_writable: true,
    };
    assert_eq!(computer.ask(SIZE), Ok(size));
}

#[test]
fn an_error_is_only_for_its_command() {
    let computer = serve(64, |world| world.disk.controller[77] = 2);
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    // The first read has four commands, and the second of them fails.
    let acts = [Act::Work(100), Act::Work(100), Act::Status(2, 0x81)];
    computer.world.get().disk.acts = acts.into();
    assert!(computer.ask(begin_read(0, 16, 0)).is_ok());
    assert!(computer.ask(begin_read(16, 8, 1)).is_ok());
    assert_eq!(computer.ask(Request::Finish { place: 0 }), FAILED);
    assert_eq!(computer.ask(Request::Finish { place: 1 }), FINISHED);
    let world = computer.world.get();
    assert_eq!(world.disk.resets, 0);
    assert_eq!(
        world.disk.reads().len(),
        4,
        "the rest of the first one is not sent"
    );
    let trouble = Trouble::Error {
        kind: 2,
        code: 0x81,
    };
    assert_eq!(world.reports, [trouble]);
}

#[test]
fn after_every_doubt_there_is_a_reset() {
    let acts = [
        (Act::Id(0x8000), Trouble::Nonsense),
        (Act::Id(1), Trouble::Nonsense),
        (Act::Queue(1), Trouble::Nonsense),
        (Act::Head(63), Trouble::Nonsense),
        (Act::Head(0x100), Trouble::Nonsense),
        (Act::Phase, Trouble::TimeOut),
        (Act::Never, Trouble::TimeOut),
        (Act::Work(6 * SECOND), Trouble::TimeOut),
        (Act::Stop, Trouble::Stopped),
        (Act::Forget, Trouble::Stopped),
    ];
    for (act, trouble) in acts {
        let computer = serve(64, |world| world.disk.reset_takes = 10_000);
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        computer.world.get().disk.acts = [act].into();
        assert_eq!(computer.ask(Job::Read(0, 16)), FAILED);
        assert_eq!(computer.world.get().reports, [trouble]);
        assert_eq!(computer.ask(Job::Read(0, 16)), FINISHED, "{act:?}");
        assert_eq!(computer.world.get().disk.starts, 2);
        // The driver uses the same RAM again. The other piece is that of the place.
        assert_eq!(computer.count_device_pages(), 2 + 4);
    }
}

#[test]
fn an_answer_that_comes_twice_is_no_answer() {
    let computer = serve(64, |_| {});
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    computer.world.get().disk.acts = [Act::Twice, Act::Work(SECOND)].into();
    assert!(computer.ask(begin_read(0, 1, 0)).is_ok());
    assert!(computer.ask(begin_read(1, 1, 1)).is_ok());
    assert_eq!(computer.ask(Request::Finish { place: 0 }), FINISHED);
    assert_eq!(computer.ask(Request::Finish { place: 1 }), FAILED);
    assert_eq!(computer.world.get().reports, [Trouble::Nonsense]);
}

#[test]
fn a_disk_that_is_gone_stays_gone() {
    let computer = serve(64, |_| {});
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    computer.world.get().disk.acts = [Act::Vanish].into();
    for _ in 0..3 {
        assert_eq!(computer.ask(Job::Write(0, 1)), FAILED);
    }
    assert_eq!(computer.world.get().reports, [Trouble::Gone]);
}

/// Lets the disk be reset with another content, and returns the server.
fn change_behind(change: impl FnOnce(&mut PaperDisk)) -> Computer {
    let computer = serve(16, |_| {});
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    assert_eq!(computer.ask(Job::Write(0, 1)), FINISHED);
    computer.world.get().disk.acts = [Act::Stop].into();
    assert_eq!(computer.ask(Job::Read(0, 1)), FAILED);
    change(&mut computer.world.get().disk);
    computer
}

#[test]
fn another_table_after_a_reset_ends_everything() {
    let changes: [Case<PaperDisk>; 9] = [
        (Trouble::Changed, |disk| {
            disk.table.disk = Id::from_bytes([3; 16])
        }),
        (Trouble::Changed, |disk| disk.table.entries[0].first += 8),
        (Trouble::Changed, |disk| disk.table.entries[0].last -= 8),
        // The same size, somewhere else.
        (Trouble::Changed, |disk| {
            disk.table.entries.truncate(1);
            disk.table.entries[0].first += 8;
            disk.table.entries[0].last += 8;
        }),
        (Trouble::NoPartition(Reason::NotFound), |disk| {
            disk.table.entries[0].id = LINUX;
        }),
        (Trouble::NoPartition(Reason::NotMarked), |disk| {
            disk.table.entries[0].kind = LINUX;
        }),
        (Trouble::NoPartition(Reason::Shared), |disk| {
            disk.table.entries[1].last += 1;
        }),
        (Trouble::Changed, |disk| {
            let own = disk.namespaces.remove(&1).unwrap();
            disk.namespaces.insert(2, own);
        }),
        (Trouble::NoNamespace, |disk| disk.namespaces.clear()),
    ];
    for (trouble, change) in changes {
        let computer = change_behind(|disk| {
            change(disk);
            disk.write_table();
            // From now on, every write is wrong.
            disk.borders = None;
        });
        for _ in 0..3 {
            assert_eq!(computer.ask(SIZE), FAILED);
            assert_eq!(computer.ask(Job::Write(0, 1)), FAILED);
        }
        let world = computer.world.get();
        assert_eq!(world.disk.starts, 2, "it tries only once");
        assert_eq!(world.reports[..2], [Trouble::Stopped, trouble]);
    }
}

#[test]
fn a_table_that_cannot_be_read_is_read_again() {
    let acts = [
        Act::Never,
        Act::Status(2, 0x81),
        Act::Stop,
        Act::Id(0x100),
        Act::Work(7 * SECOND),
    ];
    for act in acts {
        let computer = change_behind(|disk| disk.table_acts = [Act::Work(9), act].into());
        assert_eq!(computer.ask(Job::Write(0, 1)), FAILED);
        assert_eq!(computer.ask(Job::Write(0, 1)), FINISHED);
        assert_eq!(computer.world.get().disk.starts, 3);
    }
}

#[test]
fn a_write_fails_if_the_disk_loses_its_cache() {
    let computer = change_behind(|_| {});
    assert_eq!(computer.ask(FLUSH), FAILED);
    assert_eq!(computer.ask(FLUSH), Ok(Answer::Flush));
}

#[test]
fn a_clock_is_not_necessary() {
    let mut parts = Parts::new(8, false, |_| {});
    parts.world.end_clock();
    assert_eq!(parts.start(), Outcome::Serve);
    let computer = parts.into_computer();
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    assert_eq!(computer.ask(Job::Write(0, 8)), FINISHED);
}
