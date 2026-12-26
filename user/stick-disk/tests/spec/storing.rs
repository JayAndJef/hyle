//! `flush`: what it promises must survive everything.
//!
//! [`Files::flush`](crate::files::Files::flush) and the stick check after each step that no power
//! cut could show anything else. The tests here bring about the moments that matter.

use protocol::disk::DISK_FAILED;

use crate::driver::Driver;
use crate::files::Files;
use crate::finding::home;
use crate::image::Image;
use crate::serving::{Served, serve, serve_image};
use crate::stick::*;
use crate::world::{MS, boot_disk, run_with};

#[test]
fn what_is_stored_survives_a_power_cut() {
    for seed in 0..60 {
        let sector = if seed % 2 == 0 { 512 } else { 4096 };
        let change = move |stick: &mut Stick| stick.seed(seed);
        serve_image(&Image::new(sector), change, |served| async move {
            let Served { stick, files, .. } = &served;
            files.write(0, 16).await.unwrap();
            files.write(20, 3).await.unwrap();
            files.flush().await.unwrap();
            let stored: Vec<_> = (0..16).chain(20..23).collect();
            let before: Vec<_> = stored
                .iter()
                .map(|block| stick.borrow().stored_block(*block))
                .collect();
            files.write(40, 16).await.unwrap();
            files.write(16, 4).await.unwrap();
            stick.borrow_mut().lose_cache();
            for (block, before) in stored.iter().zip(before) {
                assert!(before.iter().all(|id| *id != 0), "it is not stored");
                assert_eq!(stick.borrow().stored_block(*block), before);
            }
        });
    }
}

/// "The server waits for all writes that have begun, and then tells the disk to store everything."
#[test]
fn the_command_for_the_cache_comes_after_all_writes() {
    serve(
        |_| {},
        |served| async move {
            let Served { stick, files, .. } = &served;
            let before = stick.borrow().commands.len();
            for place in 0..8 {
                files.begin_write(place * 3, 3, place).await.unwrap();
            }
            files.flush().await.unwrap();
            let commands = stick.borrow().commands[before..].to_vec();
            let last = commands.last().unwrap();
            assert_eq!(last.code, SYNCHRONIZE);
            assert_eq!(
                commands
                    .iter()
                    .filter(|command| command.code == WRITE)
                    .count(),
                8
            );
            for place in 0..8 {
                files.finish(place).await.unwrap();
            }
        },
    );
}

/// "`flush` fails if any write has failed that began after the last `flush`. The client learns with
/// `finish` which one it was."
#[test]
fn a_failed_write_fails_one_flush() {
    let why = Trouble::Fail((3, 0x0c));
    for finishes_first in [false, true] {
        serve(
            |_| {},
            move |served| async move {
                let Served { stick, files, .. } = &served;
                stick.borrow_mut().fail(WRITE, 1, 1, why);
                for place in 0..3 {
                    files.begin_write(place * 16, 16, place).await.unwrap();
                }
                if finishes_first {
                    assert_eq!(files.finish(0).await, Ok(()));
                    assert_eq!(files.finish(1).await, Err(DISK_FAILED));
                    assert_eq!(files.finish(2).await, Ok(()));
                }
                assert_eq!(files.flush().await, Err(DISK_FAILED));
                // "The next one counts only for writes that have begun since."
                assert_eq!(files.flush().await, Ok(()));
                if !finishes_first {
                    assert_eq!(files.finish(0).await, Ok(()));
                    assert_eq!(files.finish(1).await, Err(DISK_FAILED));
                    assert_eq!(files.finish(2).await, Ok(()));
                }
                assert_eq!(files.flush().await, Ok(()));
                files.assert_works().await;
                assert!(stick.borrow().resets.is_empty());
            },
        );
    }
}

#[test]
fn a_failed_read_does_not_matter_to_flush() {
    serve(
        |stick| stick.bad_sectors = 2_400..2_401,
        |served| async move {
            let files = &served.files;
            files.write(5, 1).await.unwrap();
            assert_eq!(files.read(0, 1).await, Err(DISK_FAILED));
            files.flush().await.unwrap();
            files.read(5, 1).await.unwrap();
        },
    );
}

/// All events after which the stick may have lost its cache.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Event {
    /// It starts again, and says so.
    Restart,
    /// It says something else with the sense key 6.
    Other,
    /// The server resets it, because a read got lost.
    Reset,
    /// The same, and the stick says that it was reset.
    LoudReset,
}

const EVENTS: [Event; 4] = [Event::Restart, Event::Other, Event::Reset, Event::LoudReset];

/// Lets an event happen at a read.
async fn happen(served: &Served, event: Event) {
    let now = served.world.now();
    let expected = {
        let mut stick = served.stick.borrow_mut();
        match event {
            Event::Restart => stick.restart(now),
            Event::Other => {
                stick.lose_cache();
                stick.attend(now, OTHER_ATTENTION);
            }
            Event::Reset => stick.fail(READ, 0, 1, Trouble::Lost(Part::Data)),
            Event::LoudReset => {
                stick.tells_of_reset = true;
                stick.fail(READ, 0, 1, Trouble::Line(Part::Command));
            }
        }
        if event == Event::Other {
            Err(DISK_FAILED)
        } else {
            Ok(())
        }
    };
    assert_eq!(served.files.read(50, 1).await, expected, "{event:?}");
}

/// "If a write has succeeded that no `flush` has covered yet, the next one fails, even if
/// everything works again."
#[test]
fn after_a_loss_the_next_flush_fails_once() {
    for event in EVENTS {
        for seed in 0..10 {
            let change = move |stick: &mut Stick| stick.seed(seed);
            serve(change, move |served| async move {
                let files = &served.files;
                files.write(0, 8).await.unwrap();
                happen(&served, event).await;
                // Later writes do not help the earlier one.
                files.write(8, 8).await.unwrap();
                assert_eq!(files.flush().await, Err(DISK_FAILED), "{event:?}");
                files.write(0, 8).await.unwrap();
                assert_eq!(files.flush().await, Ok(()), "{event:?}");
                files.read(0, 16).await.unwrap();
            });
        }
    }
}

/// Without such a write, nothing is lost, and `flush` works.
#[test]
fn a_loss_of_nothing_does_not_fail_a_flush() {
    for event in EVENTS {
        serve(
            |_| {},
            move |served| async move {
                let files = &served.files;
                files.write(0, 8).await.unwrap();
                files.flush().await.unwrap();
                happen(&served, event).await;
                files.write(8, 8).await.unwrap();
                assert_eq!(files.flush().await, Ok(()), "{event:?}");
                files.read(0, 16).await.unwrap();
            },
        );
    }
}

/// The event comes with the SYNCHRONIZE CACHE itself. A repeated one proves nothing.
#[test]
fn a_repeated_command_for_the_cache_proves_nothing() {
    let troubles = [
        Trouble::Fail(RESTARTED),
        Trouble::Line(Part::Command),
        Trouble::Lost(Part::Command),
        Trouble::Lost(Part::Status),
        Trouble::Line(Part::Status),
        Trouble::Hang(Part::Status),
        Trouble::Slow(Part::Status, 11_000),
        Trouble::RefuseCommand,
        Trouble::WrongNumber,
        Trouble::WrongSignature,
        Trouble::StatusLength(12),
        Trouble::Status(2),
        Trouble::RefuseStatus(2),
    ];
    for trouble in troubles {
        for has_write in [false, true] {
            serve(
                |_| {},
                move |served| async move {
                    let Served { stick, files, .. } = &served;
                    files.assert_works().await;
                    if has_write {
                        files.write(0, 16).await.unwrap();
                    }
                    stick.borrow_mut().fail(SYNCHRONIZE, 0, 1, trouble);
                    let expected = if has_write { Err(DISK_FAILED) } else { Ok(()) };
                    assert_eq!(files.flush().await, expected, "{trouble:?}");
                    files.assert_works().await;
                },
            );
        }
    }
}

/// The event comes with the write that a `flush` waits for.
#[test]
fn a_repeated_write_is_not_lost() {
    for trouble in [
        Trouble::Fail(RESTARTED),
        Trouble::Line(Part::Data),
        Trouble::Lost(Part::Status),
        Trouble::Hang(Part::Data),
    ] {
        for before in [false, true] {
            serve(
                |_| {},
                move |served| async move {
                    let Served { stick, files, .. } = &served;
                    if before {
                        files.write(0, 4).await.unwrap();
                    }
                    stick.borrow_mut().fail(WRITE, 0, 1, trouble);
                    files.begin_write(4, 4, 3).await.unwrap();
                    // The write before it can be lost. The repeated one is not.
                    let expected = if before { Err(DISK_FAILED) } else { Ok(()) };
                    assert_eq!(files.flush().await, expected, "{trouble:?}");
                    assert_eq!(files.finish(3).await, Ok(()), "{trouble:?}");
                    files.assert_works().await;
                },
            );
        }
    }
}

/// The stick starts again after the last write and before SYNCHRONIZE CACHE, which gets the news.
#[test]
fn a_restart_before_flush() {
    for sense in [RESTARTED, OTHER_ATTENTION] {
        for has_write in [false, true] {
            serve(
                |_| {},
                move |served| async move {
                    let Served {
                        world,
                        stick,
                        files,
                        ..
                    } = &served;
                    if has_write {
                        files.write(0, 16).await.unwrap();
                    }
                    stick.borrow_mut().lose_cache();
                    stick.borrow_mut().attend(world.now(), sense);
                    let answer = files.flush().await;
                    if has_write {
                        assert_eq!(answer, Err(DISK_FAILED));
                    } else if sense == RESTARTED {
                        assert_eq!(answer, Ok(()));
                    } else {
                        assert_eq!(answer, Err(DISK_FAILED), "this request fails");
                    }
                    files.assert_works().await;
                },
            );
        }
    }
}

/// "A write has failed, or the disk does not store everything: `DiskFailed`."
#[test]
fn a_stick_that_cannot_store_its_cache() {
    for sense in [(3, 0x0c), (4, 0x44), (0xb, 0), UNKNOWN_COMMAND] {
        serve(
            |_| {},
            move |served| async move {
                let Served { stick, files, .. } = &served;
                files.assert_works().await;
                stick
                    .borrow_mut()
                    .fail(SYNCHRONIZE, 0, 1, Trouble::Fail(sense));
                files.write(0, 1).await.unwrap();
                assert_eq!(files.flush().await, Err(DISK_FAILED), "{sense:x?}");
                files.assert_works().await;
                assert!(stick.borrow().resets.is_empty());
            },
        );
    }
}

/// The stick gets the command for the first time with a `flush`, because the search has taken long.
fn serve_late<F>(cache: Cache, test: impl FnOnce(Served) -> F + 'static)
where
    F: Future<Output = ()> + 'static,
{
    let over = run_with(boot_disk(), 1, |world| {
        let driver = Driver::new(&world, 51);
        let mut stick = home(world.judge());
        stick.cache = cache;
        let stick = driver.plug(stick);
        async move {
            world.sleep_until(12_000).await;
            driver.look();
            let files = Files::start(&world, &stick).await;
            assert_eq!(stick.borrow().count(SYNCHRONIZE), 0);
            test(Served {
                world,
                driver,
                stick,
                files,
            })
            .await;
        }
    });
    assert_eq!(over.end, None);
}

/// "Once is enough here: `stick-disk` recovers, never sends it again, and does not give the stick up
/// for this."
#[test]
fn a_stick_that_never_stores_its_cache() {
    for cache in [Cache::Hangs, Cache::Refuses] {
        for has_write in [false, true] {
            serve_late(cache, move |served| async move {
                let Served { stick, files, .. } = &served;
                if has_write {
                    files.write(0, 1).await.unwrap();
                }
                let answer = files.flush().await;
                // The recovery can have lost the cache.
                let expected = if has_write { Err(DISK_FAILED) } else { Ok(()) };
                assert_eq!(answer, expected, "{cache:?}");
                if has_write {
                    assert_eq!(stick.borrow().count(SYNCHRONIZE), 1);
                }
                for _ in 0..3 {
                    files.assert_works().await;
                }
            });
        }
    }
    serve_late(Cache::Unknown, |served| async move {
        for _ in 0..3 {
            served.files.assert_works().await;
        }
        assert!(served.stick.borrow().resets.is_empty());
    });
}

/// "That holds only as long as the stick has never carried it out."
#[test]
fn a_stick_that_stops_storing_its_cache_is_given_up() {
    let troubles = [
        Trouble::Hang(Part::Status),
        Trouble::Hang(Part::Command),
        Trouble::RefuseCommand,
        Trouble::Line(Part::Command),
    ];
    for trouble in troubles {
        serve(
            |_| {},
            move |served| async move {
                let Served { stick, files, .. } = &served;
                files.assert_works().await;
                files.write(0, 1).await.unwrap();
                stick.borrow_mut().fail(SYNCHRONIZE, 0, 1_000, trouble);
                assert_eq!(files.flush().await, Err(DISK_FAILED));
                served.world.settle().await;
                assert!(stick.borrow().left.is_some(), "{trouble:?}");
                files.assert_gone().await;
            },
        );
    }
}

/// Errors on the line are none of the two exceptions, so they count from the first time on.
#[test]
fn a_line_error_at_the_first_command_for_the_cache() {
    serve_late(Cache::Works, |served| async move {
        let Served { stick, files, .. } = &served;
        files.write(0, 1).await.unwrap();
        let trouble = Trouble::Lost(Part::Status);
        stick.borrow_mut().fail(SYNCHRONIZE, 0, 1, trouble);
        assert_eq!(files.flush().await, Err(DISK_FAILED));
        files.assert_works().await;
        assert!(stick.borrow().count(SYNCHRONIZE) >= 2);
    });
}

/// A stick says that a write has worked, but that not everything has moved.
#[test]
fn an_incomplete_write_has_failed() {
    for trouble in [
        Trouble::Less(512),
        Trouble::Less(8_192),
        Trouble::Missing(1),
        Trouble::Missing(512),
        Trouble::Missing(u32::MAX),
        Trouble::RefuseData(512, None),
        Trouble::RefuseData(0, Some((3, 0x0c))),
    ] {
        serve(
            |_| {},
            move |served| async move {
                let Served { stick, files, .. } = &served;
                stick.borrow_mut().fail(WRITE, 0, 1, trouble);
                files.begin_write(0, 2, 0).await.unwrap();
                assert_eq!(files.flush().await, Err(DISK_FAILED), "{trouble:?}");
                assert_eq!(files.finish(0).await, Err(DISK_FAILED), "{trouble:?}");
                files.assert_works().await;
            },
        );
    }
}

/// A stick is pulled out at each order of a small story, and holds the last state that was stored.
#[test]
fn a_power_cut_at_every_order() {
    for order in 0..200 {
        let has_ended = std::rc::Rc::new(std::cell::Cell::new(false));
        let ended = has_ended.clone();
        serve(
            move |stick| stick.seed(order),
            move |served| async move {
                let (world, driver, stick) = (&served.world, &served.driver, &served.stick);
                let (other, handle) = (driver.clone(), stick.clone());
                let target = stick.borrow().orders + order as usize;
                let watch = world.clone();
                world.spawn(async move {
                    watch.until(None, || handle.borrow().orders >= target).await;
                    other.pull(&handle);
                });
                let files = &served.files;
                let mut results = Vec::new();
                for round in 0..4 {
                    for place in 0..3 {
                        if files
                            .begin_write(round + place * 8, 8, place)
                            .await
                            .is_err()
                        {
                            continue;
                        }
                    }
                    results.push(files.flush().await);
                    for place in files.taken() {
                        results.push(files.finish(place).await);
                    }
                }
                ended.set(results.iter().all(Result::is_ok));
                world.sleep(100).await;
            },
        );
        if has_ended.get() {
            assert!(order > 40, "the story has too few orders");
            return;
        }
    }
    panic!("the story never ends");
}

/// The first `flush` of a new client reports what the old one has lost.
#[test]
fn a_new_client_hears_of_a_loss() {
    for event in EVENTS {
        serve(
            |_| {},
            move |served| async move {
                served.files.write(0, 4).await.unwrap();
                happen(&served, event).await;
                let Served { world, stick, .. } = &served;
                world.end(60);
                let new = Files::connect(world, 61, stick).await.unwrap();
                assert_eq!(new.flush().await, Err(DISK_FAILED), "{event:?}");
                new.assert_works().await;
                assert!(world.now() < 1_000 * MS);
            },
        );
    }
}
