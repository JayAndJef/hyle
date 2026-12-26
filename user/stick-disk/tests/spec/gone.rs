//! "When the stick is gone."

use protocol::Error;
use protocol::disk::{DISK_FAILED, Request};

use crate::driver::{Driver, Habits};
use crate::files::{Files, ask};
use crate::finding::photos;
use crate::serving::{Served, serve};
use crate::stick::*;
use crate::world::{MS, boot_disk, run_with};

/// Somebody waits, something has ended, and something has only begun.
#[test]
fn a_stick_is_pulled_out() {
    for by_the_end_of_its_driver in [false, true] {
        serve(
            |_| {},
            move |served| async move {
                let Served {
                    world,
                    driver,
                    stick,
                    files,
                } = &served;
                files.write(0, 4).await.unwrap();
                files.flush().await.unwrap();
                files.begin_read(0, 4, 0).await.unwrap();
                files.begin_write(4, 1, 1).await.unwrap();
                world.sleep(100).await;
                stick
                    .borrow_mut()
                    .fail(WRITE, 0, 1, Trouble::Slow(Part::Data, 5_000));
                files.begin_write(8, 1, 2).await.unwrap();
                files.begin_read(8, 1, 3).await.unwrap();
                files.begin_write(9, 1, 4).await.unwrap();
                let (other, device, owner) = (world.clone(), stick.clone(), driver.clone());
                world.spawn(async move {
                    other.sleep(1_000).await;
                    if by_the_end_of_its_driver {
                        owner.end();
                    } else {
                        owner.pull(&device);
                    }
                });
                let since = world.now();
                assert_eq!(files.finish(2).await, Err(DISK_FAILED));
                let waited = (world.now() - since) / MS;
                assert!((1_000..1_020).contains(&waited), "{waited}");
                assert_eq!(files.finish(3).await, Err(DISK_FAILED));
                // "`finish` for a request that has ended before still works", with its blocks.
                assert_eq!(files.finish(0).await, Ok(()));
                assert_eq!(files.finish(1).await, Ok(()));
                assert_eq!(files.finish(4).await, Err(DISK_FAILED));
                files.assert_gone().await;
                assert!(stick.borrow().stored_block(0).iter().all(|id| *id != 0));
            },
        );
    }
}

/// "It stays so even if the same stick comes back", and it never ends by itself.
#[test]
fn a_stick_that_comes_back_is_not_used() {
    serve(
        |_| {},
        |served| async move {
            let Served {
                world,
                driver,
                stick,
                files,
            } = &served;
            files.assert_works().await;
            driver.pull(stick);
            world.settle().await;
            let orders = stick.borrow().orders;
            for _ in 0..3 {
                assert!(!driver.offer(stick).await);
                world.sleep(60_000).await;
                files.assert_gone().await;
            }
            // A new driver, and a new client.
            driver.end();
            let again = Driver::new(world, 55);
            again.look();
            assert!(!again.offer(stick).await);
            world.end(60);
            let new = Files::connect(world, 61, stick).await.unwrap();
            new.assert_gone().await;
            assert_eq!(stick.borrow().orders, orders);
        },
    );
}

/// Nothing happens at the stick, so no client asks, and the log says it all the same.
#[test]
fn the_log_hears_of_it_at_once() {
    serve(
        |_| {},
        |served| async move {
            let Served {
                world,
                driver,
                stick,
                files,
            } = &served;
            world.sleep(5_000).await;
            driver.pull(stick);
            world.sleep(100).await;
            world.assert_line(
            "ERROR stick-disk: the stick with /home is gone. Its files come back after a restart",
        );
            files.assert_gone().await;
        },
    );
}

/// The driver notices only later that the stick is gone. Until then, there are errors on the line.
#[test]
fn a_driver_that_notices_it_late() {
    for time in [1, 3, 5, 9, 200] {
        serve(
            |_| {},
            move |served| async move {
                let Served {
                    world,
                    driver,
                    stick,
                    files,
                } = &served;
                let habits = Habits {
                    delay: 0,
                    mistakes: None,
                    lies: None,
                    notices_after: time,
                };
                driver.behave(habits, 1);
                for place in 0..7 {
                    files.begin_write(place, 1, place).await.unwrap();
                }
                driver.pull(stick);
                assert_eq!(files.flush().await, Err(DISK_FAILED));
                world.sleep(500).await;
                files.assert_gone().await;
            },
        );
    }
}

/// "A driver ends" means only that of the stick.
#[test]
fn the_end_of_another_driver_does_not_matter() {
    let over = run_with(boot_disk(), 3, |world| {
        let drivers = [51, 52, 53].map(|number| Driver::new(&world, number));
        let stick = drivers[1].plug(crate::finding::home(world.judge()));
        let other = drivers[0].plug(photos(world.judge()));
        for driver in &drivers {
            driver.look();
        }
        async move {
            let files = Files::start(&world, &stick).await;
            files.begin_write(0, 16, 0).await.unwrap();
            drivers[0].end();
            files.finish(0).await.unwrap();
            drivers[2].end();
            files.assert_works().await;
            assert_eq!(other.borrow().count(WRITE), 0);
            drivers[1].end();
            world.settle().await;
            files.assert_gone().await;
        }
    });
    assert_eq!(over.end, None);
}

/// Another device of the same driver goes away. It was passed on, so `usb` says nothing.
#[test]
fn another_stick_of_the_same_driver() {
    let over = run_with(boot_disk(), 1, |world| {
        let driver = Driver::new(&world, 51);
        let other = driver.plug(photos(world.judge()));
        let stick = driver.plug(crate::finding::home(world.judge()));
        driver.look();
        async move {
            let files = Files::start(&world, &stick).await;
            world.settle().await;
            driver.pull(&other);
            files.assert_works().await;
        }
    });
    assert_eq!(over.end, None);
}

/// A file server that still has places at a stick that is gone.
#[test]
fn places_are_freed_after_the_end() {
    serve(
        |_| {},
        |served| async move {
            let Served {
                world,
                driver,
                stick,
                files,
            } = &served;
            stick
                .borrow_mut()
                .fail(WRITE, 0, 100, Trouble::Slow(Part::Data, 1_000));
            for place in 0..8 {
                files.begin_write(place, 1, place).await.unwrap();
            }
            driver.pull(stick);
            world.settle().await;
            for place in 0..8 {
                assert_eq!(files.finish(place).await, Err(DISK_FAILED));
                let answer = ask(world, 60, Request::Finish { place }).await;
                assert_eq!(answer, Err(Error::NotFound));
            }
            files.assert_gone().await;
        },
    );
}
