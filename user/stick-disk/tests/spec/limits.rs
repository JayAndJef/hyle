//! The time limits, from both sides, and who is answered meanwhile.

use protocol::disk::{DISK_FAILED, Request};

use crate::files::{Files, ask};
use crate::serving::{Served, serve};
use crate::stick::*;
use crate::world::MS;

/// "One order for the device has 10 seconds."
#[test]
fn an_order_has_ten_seconds() {
    for part in [Part::Command, Part::Data, Part::Status] {
        for (time, resets) in [(9_800, 0), (10_200, 1)] {
            for code in [READ, WRITE] {
                serve(
                    |_| {},
                    move |served| async move {
                        let Served { stick, files, .. } = &served;
                        stick
                            .borrow_mut()
                            .fail(code, 0, 1, Trouble::Slow(part, time));
                        let answer = if code == READ {
                            files.read(0, 1).await
                        } else {
                            files.write(0, 1).await
                        };
                        assert_eq!(answer, Ok(()), "{part:?} {time}");
                        assert_eq!(stick.borrow().resets.len(), resets, "{part:?} {time}");
                        files.assert_works().await;
                    },
                );
            }
        }
    }
}

/// "Nobody waits for longer than 20 seconds. When it is over, `stick-disk` gives the stick up."
#[test]
fn a_flush_has_twenty_seconds_for_everything_before_it() {
    for (time, is_ok) in [(2_400, true), (2_600, false)] {
        serve(
            |_| {},
            move |served| async move {
                let Served {
                    world,
                    stick,
                    files,
                    ..
                } = &served;
                stick
                    .borrow_mut()
                    .fail(WRITE, 0, 8, Trouble::Slow(Part::Data, time));
                for place in 0..8 {
                    files.begin_write(place, 1, place).await.unwrap();
                }
                let since = world.now();
                assert_eq!(files.flush().await.is_ok(), is_ok, "{time}");
                let waited = (world.now() - since) / MS;
                if is_ok {
                    assert!((19_100..19_400).contains(&waited), "{waited}");
                    for place in 0..8 {
                        files.finish(place).await.unwrap();
                    }
                    files.assert_works().await;
                } else {
                    assert!((19_900..=20_030).contains(&waited), "{waited}");
                    // Those that had ended before still say so.
                    for place in 0..7 {
                        assert_eq!(files.finish(place).await, Ok(()), "{place}");
                    }
                    assert_eq!(files.finish(7).await, Err(DISK_FAILED));
                    files.assert_gone().await;
                }
            },
        );
    }
}

/// The time counts from the moment at which somebody waits, and not from the begin.
#[test]
fn without_somebody_who_waits_there_is_more_time() {
    serve(
        |_| {},
        |served| async move {
            let Served {
                world,
                stick,
                files,
                ..
            } = &served;
            stick
                .borrow_mut()
                .fail(WRITE, 0, 8, Trouble::Slow(Part::Data, 4_000));
            for place in 0..8 {
                files.begin_write(place, 1, place).await.unwrap();
            }
            world.sleep(18_000).await;
            files.flush().await.unwrap();
            assert!(world.now() > 32_000 * MS);
            for place in 0..8 {
                files.finish(place).await.unwrap();
            }
        },
    );
}

/// Both attempts together are no longer than 20 seconds.
#[test]
fn a_stick_that_hangs_for_ever() {
    for code in [READ, WRITE] {
        for part in [Part::Command, Part::Data, Part::Status] {
            serve(
                |_| {},
                move |served| async move {
                    let Served {
                        world,
                        stick,
                        files,
                        ..
                    } = &served;
                    stick.borrow_mut().fail(code, 0, 1_000, Trouble::Hang(part));
                    let since = world.now();
                    let answer = if code == READ {
                        files.read(0, 1).await
                    } else {
                        files.write(0, 1).await
                    };
                    assert_eq!(answer, Err(DISK_FAILED));
                    let waited = (world.now() - since) / MS;
                    assert!((19_900..=20_030).contains(&waited), "{waited}");
                    world.settle().await;
                    files.assert_gone().await;
                },
            );
        }
    }
}

/// "If a driver has not called `done` 5 seconds after the time of an order is over, the server gives
/// up this device."
#[test]
fn a_silent_driver_has_five_seconds_more() {
    for (time, is_ok) in [(14_700, true), (15_300, false)] {
        serve(
            |_| {},
            move |served| async move {
                let Served {
                    world,
                    driver,
                    files,
                    ..
                } = &served;
                driver.set_silent(false);
                files.begin_write(0, 1, 0).await.unwrap();
                // The first order is on its way already.
                let begun = world.now();
                driver.set_silent(true);
                let (other, clock) = (driver.clone(), world.clone());
                world.spawn(async move {
                    clock.sleep(time).await;
                    other.set_silent(false);
                });
                assert_eq!(files.finish(0).await.is_ok(), is_ok, "{time}");
                let waited = (world.now() - begun) / MS;
                if is_ok {
                    files.assert_works().await;
                } else {
                    assert!((14_900..15_100).contains(&waited), "{waited}");
                    files.assert_gone().await;
                }
            },
        );
    }
}

/// "It takes messages while it waits for a device."
#[test]
fn others_are_answered_at_once() {
    serve(
        |_| {},
        |served| async move {
            let Served {
                world,
                stick,
                files,
                driver,
            } = &served;
            stick
                .borrow_mut()
                .fail(WRITE, 0, 1, Trouble::Slow(Part::Data, 9_000));
            for place in 0..7 {
                files.begin_write(place, 1, place).await.unwrap();
            }
            let other = world.clone();
            let number = driver.number();
            world.spawn(async move {
                for _ in 0..80 {
                    other.sleep(100).await;
                    let since = other.now();
                    assert!(ask(&other, 62, Request::Describe).await.is_ok());
                    let answer = other
                        .ask(number, protocol::usb_devices::Request::Describe)
                        .await;
                    assert!(answer.is_ok());
                    assert!(other.now() < since + 2 * MS, "`describe` waits");
                }
            });
            // To begin does not wait either.
            let since = world.now();
            files.begin_read(50, 1, 7).await.unwrap();
            assert!(files.size().await.is_ok());
            assert!(world.now() < since + 2 * MS);
            files.flush().await.unwrap();
            for place in 0..8 {
                files.finish(place).await.unwrap();
            }
            assert!(world.now() > 8_900 * MS);
        },
    );
}

/// A new client waits for a stick that hangs. It gets its buffer once the stick is given up.
#[test]
fn a_new_client_waits_at_most_twenty_seconds() {
    serve(
        |_| {},
        |served| async move {
            let Served {
                world,
                stick,
                files,
                ..
            } = &served;
            stick
                .borrow_mut()
                .fail(WRITE, 0, 1_000, Trouble::Hang(Part::Data));
            for place in 0..8 {
                files.begin_write(place, 1, place).await.unwrap();
            }
            world.sleep(5_000).await;
            world.end(60);
            let new = Files::connect(world, 61, stick).await.unwrap();
            assert!(world.now() <= 25_100 * MS, "{}", world.now());
            assert_eq!(new.flush().await, Err(DISK_FAILED));
            new.assert_gone().await;
        },
    );
}

/// Several waits in one request: each order gets only what is left. The judge checks this at each
/// order.
#[test]
fn the_time_of_a_second_attempt_is_shorter() {
    serve(
        |_| {},
        |served| async move {
            let Served {
                world,
                stick,
                files,
                driver,
            } = &served;
            stick
                .borrow_mut()
                .fail(WRITE, 0, 1, Trouble::Slow(Part::Data, 6_000));
            stick
                .borrow_mut()
                .fail(WRITE, 1, 1, Trouble::Hang(Part::Status));
            files.begin_write(0, 1, 0).await.unwrap();
            files.begin_write(1, 1, 1).await.unwrap();
            files.begin_write(2, 1, 2).await.unwrap();
            // 6 seconds, then 10 for the one that hangs, and a second attempt.
            assert_eq!(files.flush().await, Err(DISK_FAILED));
            assert_eq!(stick.borrow().resets.len(), 1);
            let last = driver.orders().last().unwrap().1;
            assert!(last.milliseconds <= 4_100, "{last:?}");
            for place in 0..3 {
                files.finish(place).await.unwrap();
            }
            assert!(world.now() < 17_000 * MS);
            files.assert_works().await;
        },
    );
}
