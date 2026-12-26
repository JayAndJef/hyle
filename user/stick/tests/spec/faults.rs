//! Sticks that make trouble, as real ones do and QEMU's never does.

use std::cell::Cell;
use std::rc::Rc;

use protocol::Error;
use protocol::files::{DISK_FAILED, EntryKind};
use protocol::stick::Request;

use crate::client::{Files, NEW};
use crate::device::Part::{Command, Data, Status};
use crate::device::{
    Cache, MS, NOT_READY_YET, READ, RESET_HAPPENED, SYNCHRONIZE, Stick, Trouble, UNKNOWN_COMMAND,
    UNREADABLE, WRITE,
};
use crate::driver::{Driver, Handle};
use crate::fat::{Builder, Kind, Shape, read};
use crate::images::{pattern, plain, small, usual, volume};
use crate::start::{all_are_refused, check_later, with_stick};

/// A bad sector where something shall be written.
const WRITE_ERROR: (u8, u8) = (3, 0x0c);

/// Does a little of everything. Returns the first error.
async fn work(files: &Files) -> Result<(), Error> {
    files.copy("new", &pattern(5_000, 8)).await?;
    files.make_folder("folder").await?;
    files.rename("new", "folder/moved").await?;
    assert_eq!(files.read_all("long name.text").await?, pattern(5_000, 3));
    files.remove("Readme", EntryKind::File).await?;
    assert_eq!(
        files.names("").await?,
        ["Photos", "folder", "long name.text"]
    );
    Ok(())
}

/// Checks what [`work`] has left.
async fn check_work(files: &Files, stick: &Handle) {
    let tree = check_later(files, stick).await;
    assert_eq!(tree.file("folder/moved"), Some(&pattern(5_000, 8)[..]));
    assert_eq!(tree.file("long name.text"), Some(&pattern(5_000, 3)[..]));
    assert_eq!(tree.file("Photos/One.jpg"), Some(&pattern(1_300, 4)[..]));
    assert_eq!(tree.nodes.len(), 5);
}

/// Checks that nothing has happened to the files that [`work`] does not touch.
fn check_untouched(stick: &Stick) {
    let tree = read(&volume(stick));
    assert_eq!(tree.file("Photos/One.jpg"), Some(&pattern(1_300, 4)[..]));
    assert_eq!(tree.file("long name.text"), Some(&pattern(5_000, 3)[..]));
}

/// Lets one command go wrong, each time another one, and checks the work and its end.
fn once<F>(code: u8, trouble: Trouble, change: impl Fn(&mut Stick), judge: F)
where
    F: Fn(&Result<(), Error>, &Stick) + Copy + 'static,
{
    for refuses_missing in [false, true] {
        // Both kinds of sticks have trouble with every second command, but not with the same ones.
        for skip in (usize::from(refuses_missing)..40).step_by(2) {
            let mut stick = usual();
            stick.refuses_missing = refuses_missing;
            stick.tells_of_reset = skip % 4 < 2;
            change(&mut stick);
            let is_over = Rc::new(Cell::new(false));
            let over = is_over.clone();
            with_stick(stick, move |files, _, stick| async move {
                stick.borrow_mut().fail(code, skip, 1, trouble);
                let result = work(&files).await;
                let has_failed = stick.borrow().faults[0].times == 0;
                over.set(!has_failed);
                if has_failed {
                    judge(&result, &stick.borrow());
                } else {
                    assert_eq!(result, Ok(()));
                }
                assert_eq!(files.world().count_lines("given up"), 0);
                if result.is_ok() {
                    check_work(&files, &stick).await;
                } else {
                    // The stick still works.
                    assert_eq!(result, Err(DISK_FAILED));
                    check_untouched(&stick.borrow());
                    files.copy("another", b"another").await.unwrap();
                    assert_eq!(files.read_all("another").await.unwrap(), b"another");
                    files.world().sleep(3_000 * MS).await;
                    check_untouched(&stick.borrow());
                }
            });
            if is_over.get() {
                break;
            }
        }
    }
}

/// "After a time limit or an error on the line, `stick` recovers and tries the command once more."
#[test]
fn errors_on_the_line() {
    for code in [READ, WRITE, SYNCHRONIZE] {
        for part in [Command, Data, Status] {
            if code != SYNCHRONIZE || part != Data {
                once(
                    code,
                    Trouble::Line(part),
                    |_| (),
                    |result, stick| {
                        assert_eq!(*result, Ok(()), "there is a second attempt");
                        assert_eq!(stick.resets.len(), 1);
                    },
                );
            }
        }
    }
}

/// The same for a command that hangs once.
#[test]
fn a_stick_that_hangs_once() {
    for code in [READ, WRITE] {
        for part in [Command, Data, Status] {
            once(
                code,
                Trouble::Hang(part),
                |_| (),
                |result, stick| {
                    assert_eq!(*result, Ok(()), "there is a second attempt");
                    assert_eq!(stick.resets.len(), 1);
                },
            );
        }
    }
}

/// "The command is refused | Recovers", "The status has not exactly 13 bytes, or the wrong signature
/// or number | Recovers" and "The status is 2 […] | Recovers".
#[test]
fn both_sides_lose_step() {
    let troubles = [
        Trouble::RefuseCommand,
        Trouble::RefuseStatus(2),
        Trouble::Status(2),
        Trouble::StatusLength(12),
        Trouble::StatusLength(0),
        Trouble::WrongSignature,
        Trouble::WrongNumber,
    ];
    for code in [READ, WRITE] {
        for trouble in troubles {
            once(
                code,
                trouble,
                |_| (),
                |_, stick| {
                    // The stick itself notices if a command comes before the reset.
                    assert_eq!(stick.resets.len(), 1);
                },
            );
        }
    }
}

/// "The status is refused | Clears the endpoint, and receives it once more."
#[test]
fn a_status_that_is_refused_once() {
    for code in [READ, WRITE, SYNCHRONIZE] {
        once(
            code,
            Trouble::RefuseStatus(1),
            |_| (),
            |result, stick| {
                assert_eq!(*result, Ok(()));
                assert_eq!(stick.resets.len(), 0, "clearing is enough");
            },
        );
    }
}

/// "The data is refused | Clears this endpoint, and receives the status", "The status is 0, but
/// less has moved than ordered | A command to read or write has failed."
#[test]
fn data_that_is_refused() {
    for code in [READ, WRITE] {
        for trouble in [
            Trouble::RefuseData(0, Some(UNREADABLE)),
            Trouble::RefuseData(100, Some(UNREADABLE)),
            Trouble::RefuseData(0, None),
            Trouble::RefuseData(100, None),
            Trouble::Less(512),
            Trouble::Less(1),
            Trouble::Missing(512),
            Trouble::Missing(1),
        ] {
            once(
                code,
                trouble,
                |_| (),
                |_, stick| {
                    assert_eq!(stick.resets.len(), 0, "clearing is enough");
                },
            );
        }
    }
}

/// "Anything else | This command has failed", "fails only this job".
#[test]
fn a_command_that_fails() {
    for (code, sense) in [
        (READ, UNREADABLE),
        (READ, (4, 0x44)),
        (READ, (0x0b, 0)),
        (READ, (1, 0x99)),
        (WRITE, WRITE_ERROR),
        (WRITE, (5, 0x21)),
        (WRITE, (0, 0)),
    ] {
        once(
            code,
            Trouble::Fail(sense),
            |_| (),
            |_, stick| {
                assert_eq!(stick.resets.len(), 0);
            },
        );
    }
}

/// "When the answer to a request comes, everything that it has changed is on the stick." A stick
/// that knows the command for the cache and could not store it has lost something.
#[test]
fn a_cache_that_cannot_be_stored() {
    for sense in [WRITE_ERROR, (4, 0x44)] {
        with_stick(usual(), move |files, _, stick| async move {
            stick
                .borrow_mut()
                .fail(SYNCHRONIZE, 0, 9, Trouble::Fail(sense));
            assert_eq!(files.make_folder("new").await, Err(DISK_FAILED));
            check_untouched(&stick.borrow());
        });
    }
}

/// "Sense key 6 with the code `0x29`, after a reset | Repeats the command. That is no failed
/// attempt"
#[test]
fn a_reset_that_nobody_wanted() {
    for code in [READ, WRITE, SYNCHRONIZE] {
        once(
            code,
            Trouble::Fail(RESET_HAPPENED),
            |_| (),
            |result, stick| {
                assert_eq!(*result, Ok(()));
                assert_eq!(stick.resets.len(), 0);
            },
        );
        // Together with a failed attempt, there are still two.
        once(
            code,
            Trouble::Line(Status),
            |stick| stick.tells_of_reset = true,
            |result, _| assert_eq!(*result, Ok(())),
        );
    }
}

/// "2 with `0x04`, which means that it is getting ready | Tries again every 100 ms, up to the 5
/// seconds from above"
#[test]
fn a_stick_that_rests_in_between() {
    for code in [READ, WRITE] {
        for (times, works) in [(1, true), (30, true), (500, false)] {
            with_stick(usual(), move |files, _, stick| async move {
                stick
                    .borrow_mut()
                    .fail(code, 0, times, Trouble::Fail(NOT_READY_YET));
                let start = files.world().now();
                let result = files.copy("long name.text", b"other").await;
                let time = files.world().now() - start;
                if works {
                    assert_eq!(result, Ok(()));
                    assert!(time >= (times as u64 - 1) * 100 * MS);
                    assert_eq!(files.read_all("long name.text").await.unwrap(), b"other");
                } else {
                    assert_eq!(result, Err(DISK_FAILED));
                    assert!((4_500 * MS..11_000 * MS).contains(&time), "{time}");
                }
            });
        }
    }
}

/// "If […] the second attempt fails in the same way, or the recovery itself fails, `stick` gives up
/// the device with the order "forget", and there is no stick any more."
#[test]
fn a_stick_that_does_not_work_any_more() {
    let troubles = [
        Trouble::Line(Command),
        Trouble::Line(Data),
        Trouble::Line(Status),
        Trouble::Hang(Command),
        Trouble::Hang(Data),
        Trouble::Hang(Status),
    ];
    for trouble in troubles {
        for code in [READ, WRITE] {
            with_stick(usual(), move |files, _, stick| async move {
                stick.borrow_mut().fail(code, 0, usize::MAX, trouble);
                let before = stick.borrow().count(code);
                let start = files.world().now();
                let error = files.write("long name.text", 0, b"new").await;
                assert_eq!(error, Err(DISK_FAILED));
                // Two orders with their limit of 30 seconds.
                assert!(files.world().now() - start < 62_000 * MS);
                is_given_up(&files, &stick).await;
                let stick = stick.borrow();
                assert_eq!(stick.count(code) - before, 2, "one more attempt");
                assert_eq!(stick.resets.len(), 1);
            });
        }
    }
}

async fn is_given_up(files: &Files, stick: &Handle) {
    let world = files.world();
    let is_forgotten = || stick.borrow().is_forgotten;
    let end = world.now() + 1_000 * MS;
    assert!(
        world.until(Some(end), is_forgotten).await,
        "no order to forget it"
    );
    assert_eq!(files.state().await, (0, false));
    world.sleep(1_000 * MS).await;
    assert_eq!(world.count_lines("WARN stick: given up: "), 1);
    assert_eq!(files.names("").await, Err(Error::NotFound));
}

/// The same, if the reset does not work.
#[test]
fn a_stick_that_cannot_be_reset() {
    with_stick(usual(), |files, driver, stick| async move {
        stick.borrow_mut().can_reset = false;
        stick.borrow_mut().fail(READ, 0, 1, Trouble::Line(Data));
        assert_eq!(files.read_all("long name.text").await, Err(DISK_FAILED));
        is_given_up(&files, &stick).await;
        assert_eq!(stick.borrow().resets.len(), 1);
        // "ignores the device until somebody pulls it out". Then it can come again.
        stick.borrow_mut().can_reset = true;
        assert!(driver.offer(&stick).await);
        files.find(&stick).await;
        work(&files).await.unwrap();
    });
}

/// "Some sticks do not know the command for the cache, and that is no error."
#[test]
fn a_stick_without_a_command_for_the_cache() {
    without_cache(Cache::Unknown);
}

/// The same for one that refuses the 31 bytes, as section 6.6 of "Bulk-Only Transport" allows for a
/// command that means nothing to the device. After the second time, `stick` "never sends the command
/// again".
#[test]
fn a_stick_that_refuses_the_command_for_the_cache() {
    without_cache(Cache::Refuses);
}

fn without_cache(cache: Cache) {
    for refuses_missing in [false, true] {
        let mut stick = usual();
        stick.cache = cache;
        stick.refuses_missing = refuses_missing;
        with_stick(stick, |files, _, stick| async move {
            assert_eq!(work(&files).await, Ok(()));
            check_work(&files, &stick).await;
            assert_eq!(files.world().count_lines("given up"), 0);
        });
    }
}

/// "If one does not answer it in time, `stick` resets it and never sends the command again."
#[test]
fn a_stick_that_hangs_at_the_command_for_the_cache() {
    let mut stick = usual();
    stick.cache = Cache::Hangs;
    with_stick(stick, |files, _, stick| async move {
        let start = files.world().now();
        work(&files).await.unwrap();
        assert!(files.world().now() - start < 31_000 * MS);
        check_work(&files, &stick).await;
        assert_eq!(stick.borrow().count(SYNCHRONIZE), 1);
        assert_eq!(stick.borrow().resets.len(), 1);
        assert_eq!(files.world().count_lines("given up"), 0);
    });
}

/// "That holds only as long as the stick has never carried it out. Afterwards, a cache that cannot be
/// stored is an error like any other."
#[test]
fn a_cache_that_cannot_be_stored_any_more() {
    for cache in [Cache::Hangs, Cache::Refuses] {
        with_stick(usual(), move |files, _, stick| async move {
            files.copy("first", b"1").await.unwrap();
            stick.borrow_mut().cache = cache;
            let result = files.copy("second", b"2").await;
            assert!(result.is_err(), "nobody knows whether it is stored");
        });
    }
}

/// "One order for the device | 30 seconds. Sticks can be busy for that long while they tidy up"
#[test]
fn a_stick_that_is_very_slow_once() {
    for code in [READ, WRITE] {
        for part in [Command, Data, Status] {
            with_stick(usual(), move |files, _, stick| async move {
                let slow = Trouble::Slow(part, 29_000);
                stick.borrow_mut().fail(code, 0, 1, slow);
                let start = files.world().now();
                files.write("long name.text", 0, b"new").await.unwrap();
                let time = files.world().now() - start;
                assert!((29_000 * MS..30_000 * MS).contains(&time), "{time}");
                assert_eq!(stick.borrow().resets.len(), 0);
            });
        }
    }
}

/// "One job of `files` | 90 seconds", "If a job takes longer, […] `stick` gives up the device".
#[test]
fn a_job_that_takes_too_long() {
    let mut stick = plain(
        Builder::new(small(Kind::Fat16))
            .file("long", &pattern(1 << 20, 1))
            .finish(),
    );
    stick.fail(READ, 12, usize::MAX, Trouble::Slow(Data, 11_000));
    with_stick(stick, |files, _, stick| async move {
        let start = files.world().now();
        let mut place = 0;
        let error = loop {
            let begin = files.world().now();
            match files.read("long", place, 65_536).await {
                Ok(data) => place += data.len() as u64,
                Err(error) => break (error, files.world().now() - begin),
            }
            assert!(
                files.world().now() - start < 5_000_000 * MS,
                "no job was slow"
            );
            // A single job must need more than 90 seconds, or this says nothing.
            if place >= 1 << 20 {
                return;
            }
        };
        assert_eq!(error.0, DISK_FAILED);
        assert!((85_000 * MS..95_000 * MS).contains(&error.1), "{error:?}");
        is_given_up(&files, &stick).await;
    });
}

/// The same with many commands for one job: a long gap needs a megabyte of zeros.
#[test]
fn a_gap_that_takes_too_long() {
    let mut stick = usual();
    stick.fail(WRITE, 0, usize::MAX, Trouble::Slow(Data, 9_000));
    with_stick(stick, |files, _, stick| async move {
        let start = files.world().now();
        let result = files.write("Readme", 1 << 20, b"end").await;
        let time = files.world().now() - start;
        match result {
            // Few large commands are fast enough.
            Ok(_) => assert!(time <= 90_000 * MS),
            Err(error) => {
                assert_eq!(error, DISK_FAILED);
                assert!((85_000 * MS..95_000 * MS).contains(&time), "{time}");
                is_given_up(&files, &stick).await;
            }
        }
        check_untouched(&stick.borrow());
    });
}

/// "**`stick` answers its clients while it works.**"
#[test]
fn clients_do_not_wait_for_a_slow_stick() {
    with_stick(usual(), |files, _, stick| async move {
        let world = files.world().clone();
        // A driver beside it, whose keyboard would wait too.
        let other = Driver::new(&world, 22);
        let slow = Trouble::Slow(Data, 20_000);
        stick.borrow_mut().fail(WRITE, 0, 2, slow);
        files.put(0, b"new");
        let request = Request::MakeFolder {
            stick: files.stick(),
            path: 3,
        };
        files.begin(request).await.unwrap();
        for _ in 0..30 {
            world.sleep(1_000 * MS).await;
            let start = world.now();
            assert_eq!(files.state().await, (files.stick(), true));
            match files.result().await {
                Ok(None) => {}
                result => return assert!(result.is_ok()),
            }
            assert_eq!(files.begin(request).await, Err(Error::AlreadyExists));
            let second = Rc::new(std::cell::RefCell::new(usual()));
            assert!(!other.offer(&second).await);
            assert!(world.now() - start < 100 * MS, "somebody has waited");
            world.sleep(3_000 * MS).await;
        }
        panic!("the job never ends");
    });
}

/// "and also after every 256 accesses to sectors that it has in RAM"
#[test]
fn clients_do_not_wait_for_work_in_ram() {
    let mut builder = Builder::new(small(Kind::Fat16));
    builder.make_folder("many");
    let folder = builder.folder("many");
    let mut entries = Vec::new();
    for number in 0..6_000 {
        let name = format!("F{number:07}TXT");
        entries.push(builder.entry(name.as_bytes().try_into().unwrap(), 0x20, 0, 0));
    }
    builder.add_entries(folder, &entries);
    with_stick(plain(builder.finish()), |files, _, stick| async move {
        // Now everything is in RAM, if there is room for it.
        files.look_up("many/F0005999.TXT").await.unwrap();
        let world = files.world().clone();
        let answers = Rc::new(Cell::new(0_u32));
        let is_over = Rc::new(Cell::new(false));
        let (count, over, asker) = (answers.clone(), is_over.clone(), files.clone());
        // Somebody asks again as soon as there is an answer.
        world.spawn(async move {
            while !over.get() {
                asker.state().await;
                count.set(count.get() + 1);
                asker.world().sleep(1).await;
            }
        });
        world.sleep(10 * MS).await;
        let (orders, before) = (stick.borrow().orders, answers.get());
        files.look_up("many/F0005998.TXT").await.unwrap();
        let orders = stick.borrow().orders - orders;
        let answers = answers.get() - before;
        is_over.set(true);
        // 6,000 entries are at least 6,000 accesses, apart from those that need an order.
        assert!(answers >= 20, "{answers} answers during {orders} orders");
    });
}

/// "marks the file system as clean, if it was so before, and if no write has failed since: a part of
/// that write can be on the stick."
#[test]
fn no_mark_after_a_write_that_has_failed() {
    // Each command to write fails once, in the data of the file or in the tables.
    let is_over = Rc::new(Cell::new(false));
    let tried = Rc::new(Cell::new(0));
    for skip in 0..60 {
        let (over, count) = (is_over.clone(), tried.clone());
        with_stick(usual(), move |files, driver, stick| async move {
            stick
                .borrow_mut()
                .fail(WRITE, skip, 1, Trouble::Fail(WRITE_ERROR));
            let before = volume(&stick.borrow());
            let result = files.copy("new", &pattern(5_000, 8)).await;
            files.world().sleep(3_000 * MS).await;
            let is_clean = |stick: &Handle| {
                let bytes = volume(&stick.borrow());
                Shape::new(&bytes).is_clean(&bytes)
            };
            if stick.borrow().faults[0].times != 0 {
                over.set(true);
                assert!(result.is_ok() && is_clean(&stick));
                return;
            }
            if result.is_ok() {
                // It was the mark itself, before the work or after it.
                return;
            }
            assert_eq!(result, Err(DISK_FAILED));
            let failed = {
                let stick = stick.borrow();
                let mut writes = stick
                    .commands
                    .iter()
                    .filter(|command| command.code == WRITE);
                writes.nth(skip).unwrap().first
            };
            if failed == 0 || volume(&stick.borrow()) == before {
                // It was the mark itself, or nothing has changed. So there is no mark that could
                // stay.
                return;
            }
            count.set(count.get() + 1);
            assert!(
                !is_clean(&stick),
                "{skip}: marked as clean after a failed write"
            );
            // Neither good work nor a new start makes it better.
            files.copy("another", b"another").await.unwrap();
            files.world().sleep(3_000 * MS).await;
            assert!(
                !is_clean(&stick),
                "{skip}: later work does not repair anything"
            );
            driver.pull(&stick);
            files.wait_until_gone().await;
            assert!(driver.offer(&stick).await);
            files.find(&stick).await;
            files.copy("third", b"third").await.unwrap();
            files.world().sleep(3_000 * MS).await;
            assert!(!is_clean(&stick), "{skip}: it was not clean when it came");
            check_untouched(&stick.borrow());
        });
        if is_over.get() {
            break;
        }
    }
    assert!(is_over.get());
    assert!(tried.get() > 5, "{}", tried.get());
}

/// "Without a clock, it notices a driver that hangs only at the next message, waits nowhere, and
/// marks the file system as clean at once."
#[test]
fn clean_at_once_without_a_clock() {
    with_stick(usual(), |files, driver, stick| async move {
        let world = files.world().clone();
        world.set_clock(false);
        for name in ["new", "another"] {
            files.copy(name, &pattern(3_000, 1)).await.unwrap();
            world.sleep(100 * MS).await;
            let bytes = volume(&stick.borrow());
            assert!(Shape::new(&bytes).is_clean(&bytes), "not at once");
        }
        driver.set_silent(true);
        files.put(0, b"long name.text");
        let job = Request::Read {
            stick: files.stick(),
            path: 14,
            position: 0,
            bytes: 100,
        };
        files.begin(job).await.unwrap();
        world.sleep(60_000 * MS).await;
        // This message is the next one. The server may still need a moment after its answer.
        let _ = files.state().await;
        world.sleep(100 * MS).await;
        assert_eq!(files.state().await, (0, false));
        assert_eq!(files.finish().await, Err(DISK_FAILED));
    });
}

/// "It checks the time of the job then too": also without a clock, nothing lasts for ever, because
/// orders still take their time.
#[test]
fn a_server_without_a_clock() {
    with_stick(usual(), |files, _, stick| async move {
        files.world().set_clock(false);
        work(&files).await.unwrap();
        check_untouched(&stick.borrow());
        let tree = read(&volume(&stick.borrow()));
        assert_eq!(tree.file("folder/moved"), Some(&pattern(5_000, 8)[..]));
        // The next request finds a clock again.
        files.world().set_clock(true);
        files.open("later", NEW).await.unwrap();
        check_later(&files, &stick).await;
    });
}

/// Troubles at the start, where the server knows nothing of the stick yet.
#[test]
fn trouble_at_the_start() {
    use crate::device::{INQUIRY, READ_CAPACITY, TEST_UNIT_READY};

    // Each of these goes away with a second attempt.
    for code in [INQUIRY, TEST_UNIT_READY, READ_CAPACITY, READ] {
        for part in [Command, Data, Status] {
            if code == TEST_UNIT_READY && part == Data {
                continue;
            }
            for trouble in [Trouble::Line(part), Trouble::Slow(part, 4_000)] {
                let mut stick = usual();
                stick.fail(code, 0, 1, trouble);
                with_stick(stick, |files, _, stick| async move {
                    work(&files).await.unwrap();
                    check_work(&files, &stick).await;
                });
            }
        }
    }
    // These do not.
    let mut sticks = Vec::new();
    for code in [INQUIRY, READ_CAPACITY, READ] {
        for trouble in [
            Trouble::Line(Data),
            Trouble::Hang(Status),
            Trouble::Fail(UNKNOWN_COMMAND),
            Trouble::RefuseCommand,
            Trouble::Status(2),
            Trouble::Less(8),
        ] {
            if code == INQUIRY && trouble == Trouble::Less(8) {
                // The rest has all that matters.
                continue;
            }
            let mut stick = usual();
            stick.fail(code, 0, usize::MAX, trouble);
            sticks.push(stick);
        }
    }
    all_are_refused(sticks);
}

/// Several troubles after each other, at random. Whatever the server says is stored is there.
#[test]
fn trouble_at_random() {
    for seed in 0..60_u64 {
        let mut random = crate::random::Random::new(seed);
        let mut stick = usual();
        stick.refuses_missing = random.below(2) == 0;
        stick.tells_of_reset = random.below(2) == 0;
        with_stick(stick, move |files, _, stick| async move {
            for _ in 0..10 {
                let code = [READ, WRITE, WRITE, SYNCHRONIZE][random.below(4)];
                let trouble = [
                    Trouble::RefuseCommand,
                    Trouble::RefuseStatus(1),
                    Trouble::RefuseStatus(2),
                    Trouble::Status(2),
                    Trouble::Line(Command),
                    Trouble::Line(Status),
                    Trouble::Fail(WRITE_ERROR),
                    Trouble::Fail(RESET_HAPPENED),
                    Trouble::WrongNumber,
                    Trouble::Slow(Status, 2_000),
                ][random.below(10)];
                stick.borrow_mut().fail(code, random.below(120), 1, trouble);
            }
            let mut stored = Vec::new();
            for round in 0..12 {
                let (name, data) = (format!("file {round}"), pattern(700 * round, round));
                match files.copy(&name, &data).await {
                    Ok(()) => stored.push((name, data)),
                    Err(DISK_FAILED) if files.state().await.0 != 0 => {}
                    // Two troubles in a row can be too many for the stick.
                    Err(DISK_FAILED | Error::NotFound) => break,
                    Err(error) => panic!("{error:?}"),
                }
                let tree = read(&volume(&stick.borrow()));
                for (name, data) in &stored {
                    assert_eq!(tree.file(name), Some(&data[..]), "{seed}: {name}");
                }
                check_untouched(&stick.borrow());
            }
        });
    }
}
