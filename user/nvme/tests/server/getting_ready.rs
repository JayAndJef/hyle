//! What the program does before it offers its service: which disks and partitions it uses, the
//! reset, and the times.

use nvme::{Mistake, Number, Outcome, Settings, Trouble};
use partitions::{HYLE, Id, Reason, Wanted};
use protocol::pci::NO_MESSAGES;
use protocol::{Error, Failure};

use crate::gpt::{DISK, Entry, LINUX, OWN};
use crate::paper::{Act, FATAL, IS_SHUT_DOWN, OTHER_AREA, PaperDisk, READY, REGISTERS, Where};
use crate::world::{CLIENT, Case, Job, Parts, SECOND, World};
use protocol::disk::Answer;

/// CC as this driver has it, while the disk is switched on.
const SWITCHED_ON: u32 = 1 | 6 << 16 | 4 << 20;

/// Does what the program does, with a disk that `change` has changed. Returns the outcome, what
/// the log has got, and the rest.
fn start(change: impl FnOnce(&mut World)) -> (Outcome, Vec<Trouble>, Parts) {
    let mut parts = Parts::new(16, true, change);
    let outcome = parts.start();
    let reports = parts.world.get().reports.clone();
    (outcome, reports, parts)
}

fn look(world: &mut World) {
    world.settings.look = true;
}

/// Checks that the program finds this trouble, once with `look=yes` and once without. Returns
/// whether the disk is off afterwards.
#[track_caller]
fn check(outcome: Outcome, trouble: Trouble, change: impl Fn(&mut World)) -> bool {
    let mut is_off = Vec::new();
    for is_look in [true, false] {
        let (found, reports, parts) = start(|world| {
            world.settings.look = is_look;
            change(world);
        });
        assert_eq!((found, &reports[..]), (outcome, &[trouble][..]));
        let world = parts.world.get();
        assert_eq!(world.disk.writes(), []);
        is_off.push(world.disk.is_off());
    }
    assert_eq!(is_off[0], is_off[1]);
    is_off[0]
}

/// The same for a disk that certainly has nothing for Hyle. It must be off afterwards.
#[track_caller]
fn is_unusable(trouble: Trouble, change: impl Fn(&mut World)) {
    assert!(check(Outcome::Unusable, trouble, change));
}

#[test]
fn it_serves_a_disk_with_a_partition() {
    let (outcome, reports, parts) = start(|_| {});
    assert_eq!((outcome, outcome.code()), (Outcome::Serve, None));
    assert_eq!(reports, []);
    let disk = &parts.world.get().disk;
    assert_eq!((disk.resets, disk.starts), (0, 1));
    let commands: Vec<_> = disk.seen.iter().map(|s| (s.queue, s.opcode)).collect();
    // Three descriptions, the number of queues, the two queues, and then only reads.
    assert_eq!(
        commands[..6],
        [(0, 6), (0, 6), (0, 6), (0, 9), (0, 5), (0, 1)]
    );
    assert!(commands[6..].iter().all(|command| *command == (1, 2)));
}

#[test]
fn it_only_looks() {
    let (outcome, reports, mut parts) = start(look);
    assert_eq!((outcome, outcome.code()), (Outcome::Done, Some(0)));
    assert_eq!(reports, []);
    let world = parts.world.get();
    let disk = &world.disk;
    assert!(disk.is_off());
    assert_eq!((disk.resets, disk.starts), (1, 1));
    drop(world);
    // Even if somebody went on, nobody could write.
    assert!(!parts.disk.ready().unwrap().is_writable);
}

#[test]
fn it_only_resets() {
    // `reset=yes` wins, and does not need anything else.
    let (outcome, reports, mut parts) = start(|world| {
        world.disk.leave(SWITCHED_ON, READY, None);
        world.settings.reset = true;
        world.settings.look = true;
        world.settings.partition = Number::Wrong;
        world.switch_on = Err(Error::NotAllowed.into());
        world.disk.capabilities &= !(1 << 37);
    });
    assert_eq!((outcome, outcome.code()), (Outcome::Done, Some(0)));
    assert_eq!(reports, []);
    {
        let world = parts.world.get();
        assert!(world.disk.is_off() && !world.disk.is_on);
        assert_eq!((world.disk.resets, world.disk.starts), (1, 0));
        assert_eq!(
            world.mapped.iter().copied().collect::<Vec<_>>(),
            [REGISTERS]
        );
    }
    assert_eq!(parts.disk.reset(), Ok(()));
    assert_eq!(parts.into_computer().count_device_pages(), 0);
}

#[test]
fn a_disk_that_cannot_be_reset_is_reported() {
    let failing: [Case<World>; 5] = [
        (Trouble::NoReset, |world| {
            world.disk.leave(SWITCHED_ON, READY, None);
            world.disk.reset_takes = 9 * SECOND;
        }),
        // It never becomes ready.
        (Trouble::NoReset, |world| {
            world.disk.leave(SWITCHED_ON, 0, None)
        }),
        // It is off, but has failed before. Nobody knows whether it still uses RAM.
        (Trouble::NoReset, |world| world.disk.leave(0, FATAL, None)),
        (Trouble::Gone, |world| world.disk.is_gone = true),
        (Trouble::NoSettings, |world| world.has_pci = false),
    ];
    for (trouble, change) in failing {
        let (outcome, reports, _) = start(|world| {
            world.settings.reset = true;
            change(world);
        });
        assert_eq!((outcome, outcome.code()), (Outcome::NoAnswer, Some(1)));
        assert_eq!(reports, [trouble]);
    }
}

#[test]
fn a_reset_works_in_every_state() {
    // CC, CSTS, when it goes on, and whether it needs a reset.
    let states = [
        (0, 0, None, 0),
        // The firmware has used other queues, or an earlier driver has crashed.
        (SWITCHED_ON, READY, None, 1),
        (1, READY, None, 1),
        // It is still being switched on, for almost a second.
        (SWITCHED_ON, 0, Some(SECOND), 1),
        // It has failed, with or without having been ready.
        (SWITCHED_ON, FATAL, None, 1),
        (SWITCHED_ON, READY | FATAL, None, 1),
        // It is still being switched off.
        (6 << 16 | 4 << 20, READY, Some(SECOND), 0),
        // It has shut down, and is on or off.
        (SWITCHED_ON | 1 << 14, READY | IS_SHUT_DOWN, None, 1),
        (SWITCHED_ON | 1 << 14, IS_SHUT_DOWN, None, 1),
        (6 << 16 | 4 << 20 | 1 << 14, IS_SHUT_DOWN, None, 0),
        (6 << 16 | 4 << 20 | 1 << 14, 0, None, 0),
    ];
    for (configuration, status, change, resets) in states {
        let leave = |world: &mut World| world.disk.leave(configuration, status, change);
        let (outcome, reports, parts) = start(|world| {
            leave(world);
            world.settings.reset = true;
        });
        assert_eq!((outcome, reports), (Outcome::Done, vec![]));
        let is_off = parts.world.get().disk.is_off();
        assert!(is_off, "{configuration:#x} {status:#x}");
        assert_eq!(parts.world.get().disk.resets, resets);

        let (outcome, reports, parts) = start(leave);
        assert_eq!((outcome, reports), (Outcome::Serve, vec![]));
        assert_eq!(parts.world.get().disk.resets, resets);
    }
}

#[test]
fn a_disk_that_fails_to_start_can_be_reset() {
    for is_sticky in [false, true] {
        let (outcome, reports, mut parts) = start(|world| {
            world.disk.fails_to_start = true;
            world.disk.is_sticky = is_sticky;
        });
        assert_eq!(
            (outcome, reports),
            (Outcome::NoAnswer, vec![Trouble::Stopped])
        );
        parts.world.get().disk.fails_to_start = false;
        // It was never ready. So if it still reports the error, nobody knows whether it is off.
        assert_eq!(parts.disk.ready().is_ok(), !is_sticky);
    }
    // Here it was.
    let (outcome, _, _) = start(|world| {
        world.disk.leave(SWITCHED_ON, READY | FATAL, None);
        world.disk.is_sticky = true;
        world.settings.reset = true;
    });
    assert_eq!(outcome, Outcome::Done);
}

#[test]
fn it_keeps_to_the_times_of_the_disk() {
    // CAP.TO in halves of a second, how long switching off and on takes, and whether that is in
    // time. Below 5 seconds and above 20 seconds, the limits of the server count.
    let times = [
        (0, 0, 4_900, true),
        (0, 2_000, 2_900, true),
        (0, 0, 5_100, false),
        (0, 3_000, 2_100, false),
        (14, 6_900, 6_900, true),
        (14, 0, 14_100, false),
        (255, 9_000, 10_900, true),
        (255, 0, 20_100, false),
    ];
    for (limit, off, on, is_in_time) in times {
        let (outcome, reports, parts) = start(|world| {
            world.disk.capabilities &= !(0xff << 24);
            world.disk.capabilities |= limit << 24;
            world.disk.leave(SWITCHED_ON, READY, None);
            world.disk.reset_takes = off * 1_000;
            world.disk.start_takes = on * 1_000;
        });
        if is_in_time {
            assert_eq!((outcome, reports), (Outcome::Serve, vec![]));
        } else {
            let expected = (Outcome::NoAnswer, vec![Trouble::TimeOut]);
            assert_eq!((outcome, reports), expected);
            assert!(parts.world.get().now < 21 * SECOND);
        }
    }
}

#[test]
fn a_newer_disk_has_another_register_for_its_time() {
    for (modes, is_in_time) in [(0, false), (1, true), (2, true), (3, true)] {
        let (outcome, _, _) = start(|world| {
            world.disk.version = 0x0002_0000;
            world.disk.capabilities &= !(0xff << 24);
            world.disk.capabilities |= 2 << 24 | modes << 59;
            // CRIMT, and CRWMT: 9 seconds.
            world.disk.ready_times = 1 << 16 | 18;
            world.disk.start_takes = 8 * SECOND;
        });
        assert_eq!(outcome == Outcome::Serve, is_in_time);
    }
}

/// "For both together, `nvme` has 25 seconds."
#[test]
fn a_reset_alone_can_wait_longer() {
    for (on, off, outcome) in [
        (15, 9, Outcome::Done),
        (9, 15, Outcome::Done),
        (16, 10, Outcome::NoAnswer),
        (26, 0, Outcome::NoAnswer),
    ] {
        let (found, _, parts) = start(|world| {
            world.disk.capabilities |= 255 << 24;
            // An earlier driver has just switched it on.
            world.disk.leave(SWITCHED_ON, 0, Some(on * SECOND));
            world.disk.reset_takes = off * SECOND;
            world.settings.reset = true;
        });
        assert_eq!(found, outcome, "{on} and {off} seconds");
        assert!(parts.world.get().now <= 26 * SECOND);
    }
}

#[test]
fn the_last_reset_is_short() {
    let slow = |world: &mut World| {
        world.disk.capabilities |= 255 << 24;
        world.disk.start_takes = 19 * SECOND;
        world.disk.reset_takes = 100 * SECOND;
    };
    for (is_found, trouble) in [(true, None), (false, Some(Trouble::NoNamespace))] {
        let (outcome, reports, parts) = start(|world| {
            slow(world);
            look(world);
            if !is_found {
                world.disk.namespaces.clear();
            }
        });
        // `docs/spec/disk.md`: 25 seconds for everything.
        assert!(parts.world.get().now <= 25 * SECOND);
        assert_eq!(outcome, Outcome::NoAnswer);
        let expected: Vec<_> = trouble.into_iter().chain([Trouble::NoReset]).collect();
        assert_eq!(reports, expected);
    }
}

#[test]
fn disks_that_it_cannot_use() {
    let capabilities: [Case<u64>; 3] = [
        (Trouble::NoCommandSet, |bits| *bits &= !(1 << 37)),
        (Trouble::LargePages, |bits| *bits |= 1 << 48),
        (Trouble::NoQueue, |bits| *bits &= !0xffff),
    ];
    for (trouble, change) in capabilities {
        is_unusable(trouble, |world| {
            change(&mut world.disk.capabilities);
        });
    }
    // CNTRLTYPE, SQES and CQES.
    for (place, value, trouble) in [
        (111, 2, Trouble::NoDisk),
        (111, 3, Trouble::NoDisk),
        (512, 0x77, Trouble::OtherEntries),
        (512, 0x55, Trouble::OtherEntries),
        (513, 0x55, Trouble::OtherEntries),
        (513, 0x33, Trouble::OtherEntries),
    ] {
        is_unusable(trouble, |world| world.disk.controller[place] = value);
    }
    is_unusable(Trouble::NoNamespace, |world| world.disk.namespaces.clear());
    is_unusable(Trouble::NoNamespace, |world| {
        // It is on the list, and not active.
        world.disk.namespaces.insert(1, vec![0; 4_096]);
    });
    // The size of a sector as a power of 2, additional bytes, checks, and a format that does not
    // exist.
    for (place, value) in [
        (134, 0),
        (134, 8),
        (134, 10),
        (134, 13),
        (134, 200),
        (132, 8),
        (133, 1),
        (29, 1),
        (26, 0),
        (26, 3),
        (26, 15),
    ] {
        is_unusable(Trouble::WrongFormat, |world| {
            world.disk.namespaces.get_mut(&1).unwrap()[place] = value;
        });
    }
}

#[test]
fn an_older_or_newer_description_works_too() {
    // Version 1.0 has fewer fields. Larger entries of queues are possible, but not used.
    let changes: [fn(&mut PaperDisk); 5] = [
        |disk| disk.controller[111] = 0,
        |disk| disk.controller[512] = 0x86,
        |disk| disk.controller[513] = 0x74,
        |disk| disk.version = 0x0001_0000,
        // 40 formats. The one in use is number 33.
        |disk| {
            let namespace = disk.namespaces.get_mut(&1).unwrap();
            namespace[25] = 9;
            namespace[82] = 30;
            namespace[26] = 1 | 0b10 << 5;
            namespace[132..136].copy_from_slice(&[0, 0, 12, 0]);
            namespace[128 + 33 * 4..][..4].copy_from_slice(&[0, 0, 9, 0]);
        },
    ];
    for change in changes {
        let (outcome, reports, _) = start(|world| change(&mut world.disk));
        assert_eq!((outcome, reports), (Outcome::Serve, vec![]));
    }
    // With up to 16 formats, the same bits mean nothing.
    let (outcome, _, _) = start(|world| {
        world.disk.namespaces.get_mut(&1).unwrap()[26] = 1 | 0b111 << 4;
    });
    assert_eq!(outcome, Outcome::Serve);
}

#[test]
fn it_uses_the_lowest_namespace() {
    let (outcome, _, parts) = start(|world| {
        let own = world.disk.namespaces.remove(&1).unwrap();
        world.disk.namespaces.insert(3, own);
        world.disk.namespaces.insert(7, vec![0xff; 4_096]);
    });
    assert_eq!(outcome, Outcome::Serve);
    let computer = parts.into_computer();
    let _buffer = computer.open_buffer(CLIENT).unwrap();
    // The disk on paper checks the number.
    assert_eq!(computer.ask(Job::Write(0, 16)), Ok(Answer::Finish));

    // If the disk refuses the list, only number 1 can be the lowest for certain.
    let refused = Act::Status(0, 2);
    let trouble = Trouble::Error { kind: 0, code: 2 };
    let refuse = |world: &mut World| world.disk.admin_acts = [Act::Work(9), refused].into();
    assert_eq!(start(refuse).0, Outcome::Serve);
    let is_off = check(Outcome::NoAnswer, trouble, |world| {
        refuse(world);
        let own = world.disk.namespaces.remove(&1).unwrap();
        world.disk.namespaces.insert(3, own);
    });
    assert!(!is_off);
    // There is no such number.
    check(Outcome::NoAnswer, Trouble::Nonsense, |world| {
        world.disk.list = Some(vec![9]);
    });
}

#[test]
fn it_needs_a_partition_that_is_meant() {
    let reason = |reason| Trouble::NoPartition(reason);
    is_unusable(Trouble::NothingNamed, |world| {
        world.settings.partition = Number::Missing;
    });
    is_unusable(Trouble::WrongNumber, |world| {
        world.settings.partition = Number::Wrong;
        world.settings.boot_disk = Number::Is(DISK);
    });
    is_unusable(Trouble::WrongNumber, |world| {
        world.settings.boot_disk = Number::Wrong;
    });
    is_unusable(reason(Reason::NotFound), |world| {
        world.settings.partition = Number::Is(Id::from_bytes([9; 16]));
        // Only the other one counts.
        world.settings.boot_disk = Number::Is(DISK);
    });
    is_unusable(reason(Reason::OtherDisk), |world| {
        world.settings.partition = Number::Missing;
        world.settings.boot_disk = Number::Is(OWN);
    });
    is_unusable(reason(Reason::NotMarked), |world| {
        world.disk.table.entries[0].kind = LINUX;
        world.disk.write_table();
        world.disk.borders = None;
    });
    is_unusable(reason(Reason::SeveralMarked), |world| {
        world.settings.partition = Number::Missing;
        world.settings.boot_disk = Number::Is(DISK);
        world.disk.table.entries[1].kind = HYLE;
        world.disk.write_table();
        world.disk.borders = None;
    });
    is_unusable(reason(Reason::HeaderChecksum), |world| {
        world.disk.table.last_usable += 1;
        let before = world.disk.count;
        // A header for a smaller disk, with one wrong byte.
        world.disk.write_table();
        world.disk.damage(1, 40);
        assert_eq!(world.disk.count, before);
        world.disk.borders = None;
    });
    // The boot disk is enough if only one partition is marked.
    let (outcome, _, _) = start(|world| {
        world.settings.partition = Number::Missing;
        world.settings.boot_disk = Number::Is(DISK);
    });
    assert_eq!(outcome, Outcome::Serve);
}

#[test]
fn a_disk_without_messages_is_unusable() {
    is_unusable(Trouble::NoMessages, |world| {
        world.switch_on = Err(Failure::Error(NO_MESSAGES));
    });
    // No capability of this kind, no list at all, a list that goes round in a circle, and a table
    // in an area that does not exist.
    for (place, value) in [(0x51, 0), (0x06, 0), (0x51, 0x40), (0xb4, 6)] {
        is_unusable(Trouble::NoMessages, |world| {
            world.disk.settings[place] = value;
        });
    }
}

#[test]
fn a_computer_that_does_not_help() {
    let failing: [Case<World>; 6] = [
        (Trouble::NoSettings, |world| world.has_pci = false),
        (Trouble::WrongDevice, |world| world.disk.settings[9] = 1),
        (Trouble::NoRegisters, |world| {
            world.disk.settings[0x10..0x18].copy_from_slice(&[4, 0, 0, 0, 0, 0, 0, 0]);
        }),
        // Ports.
        (Trouble::NoRegisters, |world| world.disk.settings[0x10] = 1),
        (Trouble::Outside, |world| world.disk.settings[0x13] = 0x77),
        (
            Trouble::NotSwitchedOn(Failure::Error(Error::NotAllowed)),
            |world| {
                world.switch_on = Err(Error::NotAllowed.into());
            },
        ),
    ];
    for (trouble, change) in failing {
        check(Outcome::CannotStart, trouble, change);
    }
    assert_eq!(Outcome::CannotStart.code(), Some(3));

    // The root program refuses one request after the other. Two of them are for RAM.
    let mut refused = Vec::new();
    for count in 1..9 {
        let mut parts = Parts::new(16, true, |_| {});
        parts.refuse_after(count);
        let outcome = parts.start();
        if outcome != Outcome::Serve {
            assert_eq!(outcome, Outcome::CannotStart);
            refused.extend(parts.world.get().reports.clone());
            // The next attempt asks only for what is missing.
            assert!(parts.disk.ready().is_ok());
            assert_eq!(parts.into_computer().count_device_pages(), 3);
        }
    }
    let trouble = Trouble::NoMemory(Error::OutOfMemory.into());
    assert_eq!(refused, [trouble; 2]);
}

#[test]
fn a_disk_that_answers_wrongly_at_the_start() {
    let acts = [
        (Act::Status(0, 6), Trouble::Error { kind: 0, code: 6 }),
        (
            Act::Status(2, 0x81),
            Trouble::Error {
                kind: 2,
                code: 0x81,
            },
        ),
        // The code 0 only means success together with the type 0.
        (Act::Status(1, 0), Trouble::Error { kind: 1, code: 0 }),
        (Act::Id(0x10), Trouble::Nonsense),
        (Act::Id(1), Trouble::Nonsense),
        (Act::Id(0xf), Trouble::Nonsense),
        (Act::Queue(1), Trouble::Nonsense),
        // It says that it has not taken the command, or more than there is.
        (Act::Head(u16::MAX), Trouble::Nonsense),
        (Act::Head(1), Trouble::Nonsense),
        (Act::Head(100), Trouble::Nonsense),
        (Act::Phase, Trouble::TimeOut),
        // Without interrupts, it is too slow for everything.
        (Act::Silent, Trouble::TimeOut),
        (Act::Never, Trouble::TimeOut),
        (Act::Noise, Trouble::TimeOut),
        (Act::Stop, Trouble::Stopped),
        (Act::Forget, Trouble::Stopped),
        (Act::Vanish, Trouble::Gone),
    ];
    // Commands about the disk, and reads of the table. An error for the second command has a test
    // of its own.
    for (act, trouble) in acts {
        for before in [0, 2, 3, 4, 5] {
            let mut acts = vec![Act::Work(100); before];
            acts.push(act);
            check(Outcome::NoAnswer, trouble, |world| {
                world.disk.admin_acts = acts.clone().into();
            });
        }
        for before in [0, 1, 3] {
            let mut acts = vec![Act::Work(100); before];
            acts.push(act);
            check(Outcome::NoAnswer, trouble, |world| {
                world.disk.table_acts = acts.clone().into();
            });
        }
    }
}

#[test]
fn a_disk_that_was_late_once_works_later() {
    let mut parts = Parts::new(16, true, |world| {
        world.disk.table_acts = [Act::Work(100), Act::Never].into();
    });
    assert_eq!(parts.start(), Outcome::NoAnswer);
    assert!(parts.disk.ready().is_ok());
    assert_eq!(parts.world.get().disk.resets, 1);
}

#[test]
fn the_message_can_lie_anywhere() {
    // In the usual place, behind the doorbells of other queues, and at the end of a Page.
    for place in [REGISTERS + 0x2000, OTHER_AREA, OTHER_AREA + 0x3000 - 8] {
        let (outcome, reports, parts) = start(|world| world.disk.set_settings(place));
        assert_eq!((outcome, reports), (Outcome::Serve, vec![]));
        let page = place & !0xfff;
        assert!(parts.world.get().mapped.contains(&page));
    }
}

#[test]
fn every_distance_between_doorbells_works() {
    for stride in 0..16 {
        let (outcome, reports, _) = start(|world| {
            world.disk.capabilities |= stride << 32;
        });
        assert_eq!((outcome, reports), (Outcome::Serve, vec![]), "{stride}");
    }
}

#[test]
fn a_partition_can_touch_the_ends_of_the_usable_part() {
    for sector in [512, 4_096] {
        for place in [Where::Everything, Where::Middle] {
            let mut parts = Parts::shaped(20, sector, place, true, |_| {});
            assert_eq!(parts.start(), Outcome::Serve);
            let computer = parts.into_computer();
            let _buffer = computer.open_buffer(CLIENT).unwrap();
            let borders = computer.world.get().disk.borders.unwrap();
            assert_eq!(computer.ask(Job::Write(0, 16)), Ok(Answer::Finish));
            assert_eq!(computer.ask(Job::Write(4, 16)), Ok(Answer::Finish));
            assert_eq!(computer.ask(Job::Write(19, 1)), Ok(Answer::Finish));
            let more = 4_096 / sector as u64;
            let expected = [
                (borders.0, 16 * more),
                (borders.0 + 4 * more, 16 * more),
                (borders.1 + 1 - more, more),
            ];
            assert_eq!(computer.world.get().disk.writes(), expected);
        }
    }
}

#[test]
fn the_settings_name_a_partition() {
    let id = "5a5a5a5a-5a5a-5a5a-5a5a-5a5a5a5a5a5a";
    let read = |words: &[&str]| {
        let mut mistakes = 0;
        let settings = Settings::read(words.iter().copied(), |_| mistakes += 1);
        (settings.wanted(), mistakes)
    };
    let (partition, disk) = (format!("partition={id}"), format!("boot-disk={id}"));
    assert_eq!(read(&[&partition]), (Ok(Wanted::Partition(OWN)), 0));
    assert_eq!(read(&[&disk]), (Ok(Wanted::BootDisk(OWN)), 0));
    assert_eq!(read(&[&disk, &partition]), (Ok(Wanted::Partition(OWN)), 0));
    assert_eq!(read(&[]), (Err(Trouble::NothingNamed), 0));
    for wrong in ["partition=", "partition=5a5a", "boot-disk=none"] {
        assert_eq!(read(&[wrong]), (Err(Trouble::WrongNumber), 1));
    }
    // Whoever has written this has meant something else.
    assert_eq!(
        read(&[&partition, "boot-disk=1"]),
        (Err(Trouble::WrongNumber), 1)
    );
    // The last one counts.
    assert_eq!(
        read(&["partition=1", &partition]),
        (Ok(Wanted::Partition(OWN)), 1)
    );

    let words = [
        "interrupt=127",
        "look=maybe",
        "interrupt=+130",
        "colour=red",
        "reset",
    ];
    let mut mistakes = Vec::new();
    let settings = Settings::read(words, |mistake| mistakes.push(mistake.to_string()));
    assert_eq!(settings, Settings::default());
    assert_eq!(
        mistakes,
        [
            "wrong value in `interrupt=127`",
            "wrong value in `look=maybe`",
            "wrong value in `interrupt=+130`",
            "unknown setting `colour=red`",
            "unknown setting `reset`",
        ]
    );
    assert_eq!(Mistake::Unknown("a").to_string(), "unknown setting `a`");
}

#[test]
fn another_marked_partition_does_not_matter_if_one_is_named() {
    let (outcome, _, _) = start(|world| {
        world.disk.table.entries[2] = Entry {
            kind: HYLE,
            ..world.disk.table.entries[2]
        };
        world.disk.write_table();
    });
    assert_eq!(outcome, Outcome::Serve);
}
