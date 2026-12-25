//! How much stack the server needs.

use std::thread;

use crate::common::*;
use crate::opening::with_disk;
use crate::paper::{Dice, Paper};

/// Half of `DISK_STACK` in `src/bin/server.rs`.
const HALF: usize = 512 << 10;

/// If this needs more, the whole test program ends with a message about the stack. Tests are
/// compiled like a debug build of the server, and there the functions need more than in a release
/// build.
#[test]
fn half_of_the_stack_is_enough() {
    let everything = || {
        let disk = Paper::new(20_000);
        with_disk(&disk, |world, init| {
            // Enough for a second level in the tree of the folder, and in that of all files.
            for number in 0..400 {
                init.fill(&format!("/home/a rather long name {number}"), b"text");
            }
            let mut dice = Dice::new(1);
            let noise: Vec<u8> = (0..9 << 20).map(|_| dice.below(256) as u8).collect();
            init.make_folder("/home/folder").unwrap();
            init.fill("/home/folder/large", &noise);
            assert!(init.contents("/home/folder/large") == noise);
            init.rename("/home/folder/large", "/home/a rather long name 7")
                .unwrap();
            assert_eq!(init.names("/home").unwrap().len(), 401);
            // Emptied while it is open, and removed after that.
            let (stream, _) = init
                .open("/home/a rather long name 7", FOR_READING)
                .unwrap();
            init.fill("/home/a rather long name 7", b"short");
            init.remove("/home/a rather long name 7", FILE).unwrap();
            init.close(stream).unwrap();
            for number in (0..400).filter(|number| *number != 7) {
                init.remove(&format!("/home/a rather long name {number}"), FILE)
                    .unwrap();
            }
            init.remove("/home/folder", FOLDER_KIND).unwrap();
            world.end(1);
        });
        // Once more, with what is left to clean up.
        with_disk(&disk, |_, init| {
            assert_eq!(init.names("/home").unwrap(), Vec::<String>::new());
        });
    };
    let small = thread::Builder::new().stack_size(HALF);
    small.spawn(everything).unwrap().join().unwrap();
}
