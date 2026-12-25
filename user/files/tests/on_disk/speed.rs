//! Prints how long requests take on a disk that answers at once. So this is the time of the
//! server and of RedoxFS alone.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::time::{Duration, Instant};

use files::{CACHE, DiskFiles};
use runtime::stand_in::StandIn;

use crate::common::*;
use crate::paper::{Dice, Paper};

/// Does something for each number, and prints the time.
fn measure(what: &str, count: u64, mut act: impl FnMut(u64)) {
    let mut all = Duration::ZERO;
    let mut longest = Duration::ZERO;
    for number in 0..count {
        let start = Instant::now();
        act(number);
        let time = start.elapsed();
        all += time;
        longest = longest.max(time);
    }
    let each = all / u32::try_from(count).unwrap();
    println!("{what:<45} {count:>6} times: {each:>10.1?} each, at most {longest:.1?}");
}

/// `cargo test -p files --release --test on_disk speed -- --ignored --show-output`
#[test]
#[ignore = "it checks nothing, and takes a minute"]
fn how_long_requests_take() {
    for gigabytes in [1_u64, 8] {
        println!("a disk of {gigabytes} GiB");
        let disk = Paper::new(gigabytes << 18);
        let mut dice = Dice::new(1);
        let noise: Vec<u8> = (0..65_536).map(|_| dice.below(256) as u8).collect();
        let mut start = Instant::now();
        for is_old in [false, true] {
            let files = DiskFiles::open(disk.clone(), CACHE).unwrap();
            println!("opening, {is_old}: {:.1?}", start.elapsed());
            let root = StandIn::root();
            let world = World::with(&root, 50, Some(files));
            let init = world.init();
            measure("look_up", 1_000, |_| assert!(init.look_up("/home").is_ok()));
            let (stream, _) = init.open("/home/large", FOR_WRITING | MAKE).unwrap();
            measure("write 64 KiB at the end", 500, |_| {
                init.write(stream, &noise).unwrap();
            });
            init.close(stream).unwrap();
            measure("read 32 MiB", 1, |_| drop(init.contents("/home/large")));
            measure("remove 32 MiB", 1, |_| {
                init.remove("/home/large", FILE).unwrap()
            });
            measure("make a file with 100 bytes", 2_000, |number| {
                init.fill(&format!("/home/{number}"), &noise[..100]);
            });
            if !is_old {
                init.make_folder("/many").unwrap();
                measure("make a file with 6,000 bytes", 12_000, |number| {
                    if number % 100 == 0 {
                        init.make_folder(&format!("/many/{}", number / 100))
                            .unwrap();
                    }
                    init.fill(&format!("/many/{}/{number}", number / 100), &noise[..6_000]);
                });
                measure("remove every second one", 6_000, |number| {
                    let number = number * 2;
                    init.remove(&format!("/many/{}/{number}", number / 100), FILE)
                        .unwrap();
                });
            }
            measure("list 2,000 files", 1, |_| drop(init.names("/home")));
            measure("remove a file with 100 bytes", 2_000, |number| {
                init.remove(&format!("/home/{number}"), FILE).unwrap();
            });
            let [reads, writes, flushes] = disk.counts();
            println!("{reads} reads, {writes} writes and {flushes} flushes");
            start = Instant::now();
        }
    }
}
