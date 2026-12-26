//! A clock that ends and comes back, and one that never comes.

use protocol::disk::{DISK_FAILED, Request};

use crate::driver::Driver;
use crate::files::{Files, ask};
use crate::finding::home;
use crate::serving::{Served, serve};
use crate::stick::*;
use crate::world::{MS, boot_disk, run_with};

/// "`init` starts the clock again at once", so all limits hold as before.
#[test]
fn a_new_clock_does_not_change_the_limits() {
    for (from, length) in [
        (0, 300),
        (3_000, 100),
        (9_990, 200),
        (15_000, 500),
        (19_900, 50),
    ] {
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
                    .fail(WRITE, 0, 1_000, Trouble::Hang(Part::Data));
                let since = world.now();
                world.stop_clock(since + from * MS, since + (from + length) * MS);
                assert_eq!(files.write(0, 1).await, Err(DISK_FAILED));
                let waited = (world.now() - since) / MS;
                assert!((19_900..=20_700).contains(&waited), "{from}: {waited}");
                world.sleep(1_000).await;
                files.assert_gone().await;
            },
        );
    }
}

/// The clock ends again and again, and everything works.
#[test]
fn work_goes_on_while_the_clock_crashes() {
    serve(
        |stick| stick.pace = 40,
        |served| async move {
            let world = &served.world;
            for start in 0..20 {
                let from = world.now() + start * 700 * MS;
                world.stop_clock(from, from + 150 * MS);
            }
            for _ in 0..10 {
                served.files.assert_works().await;
            }
        },
    );
}

/// "Without a clock, it notices that a time is over only at its next message or signal."
#[test]
fn without_a_clock_a_message_wakes_it() {
    serve(
        |_| {},
        |served| async move {
            let Served {
                world,
                driver,
                files,
                ..
            } = &served;
            world.stop_clock(world.now(), u64::MAX);
            world.settle().await;
            files.assert_works().await;
            files.begin_write(0, 1, 0).await.unwrap();
            driver.set_silent(true);
            let (other, waker) = (world.clone(), world.clone());
            world.spawn(async move {
                // Before the time is over, a message changes nothing.
                waker.sleep(10_000).await;
                ask(&waker, 62, Request::Describe).await.unwrap();
                assert_eq!(waker.count_lines("is gone"), 0);
                waker.sleep(50_000).await;
                ask(&waker, 62, Request::Describe).await.unwrap();
            });
            let since = other.now();
            assert_eq!(files.finish(0).await, Err(DISK_FAILED));
            assert!(other.now() - since < 63_000 * MS);
            files.assert_gone().await;
        },
    );
}

/// The search needs no clock as long as the drivers answer. Without one, it ends in time too, as
/// soon as something wakes it.
#[test]
fn a_search_without_a_clock() {
    for looks in [false, true] {
        let over = run_with(boot_disk(), 1, |world| {
            world.stop_clock(0, u64::MAX);
            let driver = Driver::new(&world, 51);
            let stick = driver.plug(home(world.judge()));
            if looks {
                driver.look();
            }
            async move {
                let waker = world.clone();
                world.spawn(async move {
                    loop {
                        waker.sleep(7_000).await;
                        waker.disturb(stick_disk::GONE);
                    }
                });
                let files = Files::start(&world, &stick).await;
                files.assert_works().await;
            }
        });
        assert_eq!(over.end.is_none(), looks);
        assert!(over.at < 30_000 * MS);
    }
}

/// A clock that comes back during the search.
#[test]
fn a_clock_ends_during_the_search() {
    let over = run_with(boot_disk(), 1, |world| {
        world.stop_clock(5_000 * MS, 5_400 * MS);
        let driver = Driver::new(&world, 51);
        driver.plug(home(world.judge()));
        async move { world.offered().await }
    });
    assert!(over.end.is_some());
    assert!((19_900 * MS..20_800 * MS).contains(&over.at), "{}", over.at);
}
