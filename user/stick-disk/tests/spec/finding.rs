//! "Which stick": the results, the decision, and its time limits.

use std::cell::RefCell;
use std::rc::Rc;

use partitions::{Id, Wanted};
use stick_disk::End;

use crate::driver::{Driver, Handle};
use crate::files::Files;
use crate::image::{Disk, Image, LINUX, OTHER, PART};
use crate::judge::Judge;
use crate::stick::*;
use crate::world::{MS, Over, World, boot_disk, partition, run_with};

const NONE_FITS: &str = "stick-disk: no stick has a partition for /home";
const TWO_FIT: &str = "WARN stick-disk: two sticks fit, so Hyle uses none of them for /home";
const UNKNOWN: &str =
    "WARN stick-disk: the stick 0781:5567 cannot be read, so Hyle uses none for /home";
const DRIVER: &str =
    "WARN stick-disk: a driver for USB does not answer, so Hyle uses no stick for /home";

/// A stick that certainly does not fit.
pub fn photos(judge: &Judge) -> Stick {
    let mut stick = Stick::new(&Image::other(512), false, judge);
    (stick.maker, stick.model) = (0x1234, 0x9abc);
    stick
}

/// The usual stick for `/home`.
pub fn home(judge: &Judge) -> Stick {
    Stick::new(&Image::new(512), true, judge)
}

/// The same, although the server should not choose it.
fn image(image: &Image, judge: &Judge) -> Stick {
    Stick::new(image, false, judge)
}

/// Offers these sticks at one driver, which then says that it has looked. Ends a moment after the
/// decision.
fn look(wanted: Wanted, sticks: impl FnOnce(&Judge) -> Vec<Stick>) -> (Over, Vec<Handle>) {
    let handles = Rc::new(RefCell::new(Vec::new()));
    let all = handles.clone();
    let over = run_with(wanted, 1, |world| {
        let driver = Driver::new(&world, 51);
        for stick in sticks(world.judge()) {
            all.borrow_mut().push(driver.plug(stick));
        }
        driver.look();
        async move {
            world.offered().await;
            world.sleep(100).await;
        }
    });
    let handles = handles.take();
    for handle in &handles {
        assert_eq!(handle.borrow().count(WRITE), 0, "it has written something");
    }
    (over, handles)
}

/// Checks that the stick which says that it is home was chosen, and that all others were passed on.
fn assert_chosen(wanted: Wanted, sticks: impl FnOnce(&Judge) -> Vec<Stick>) -> Over {
    let (over, handles) = look(wanted, sticks);
    assert_eq!(over.end, None, "{:#?}", over.world.lines());
    let offered = over.world.judge().offered().unwrap();
    for handle in &handles {
        let stick = handle.borrow();
        if stick.is_home() {
            assert_eq!(stick.left, None);
        } else {
            let (_, left) = stick.left.expect("nobody has passed it on");
            assert_eq!(left, Left::PassedOn);
        }
    }
    assert!(offered <= 20_000 * MS);
    over
}

fn assert_none(wanted: Wanted, line: &str, sticks: impl FnOnce(&Judge) -> Vec<Stick>) -> Over {
    let (over, handles) = look(wanted, sticks);
    assert_eq!(over.end, Some(End::NoStick), "{:#?}", over.world.lines());
    over.world.assert_line(line);
    for handle in &handles {
        assert_eq!(handle.borrow().count(SYNCHRONIZE), 0);
    }
    over
}

/// Checks that a stick does not fit: alone, nothing is used, and next to a good one, that is used.
fn assert_does_not_fit(wanted: Wanted, make: impl Fn(&Judge) -> Stick) {
    assert_none(wanted, NONE_FITS, |judge| vec![make(judge)]);
    assert_chosen(wanted, |judge| vec![make(judge), home(judge)]);
    assert_chosen(wanted, |judge| vec![home(judge), make(judge)]);
}

/// Checks that nobody knows what is on a stick: next to a good one, nothing is used.
fn assert_unknown(make: impl Fn(&Judge) -> Stick) {
    assert_none(boot_disk(), UNKNOWN, |judge| vec![make(judge)]);
    assert_none(boot_disk(), UNKNOWN, |judge| vec![make(judge), home(judge)]);
    assert_none(boot_disk(), UNKNOWN, |judge| vec![home(judge), make(judge)]);
}

#[test]
fn the_example_of_the_page() {
    let over = assert_chosen(boot_disk(), |judge| vec![photos(judge), home(judge)]);
    over.world
        .assert_line("stick-disk: /home is on the stick 0781:5567, 0 MiB");
    assert_eq!(over.world.lines().len(), 1);
}

#[test]
fn both_settings_and_both_sizes_of_sectors_work() {
    for wanted in [boot_disk(), partition()] {
        for sector in [512, 4096] {
            let make = |judge: &Judge| vec![Stick::new(&Image::new(sector), true, judge)];
            assert_chosen(wanted, make);
        }
    }
}

#[test]
fn the_log_says_how_large_it_is() {
    for (is_protected, end) in [(false, ""), (true, ", only for reading")] {
        let over = assert_chosen(boot_disk(), |judge| {
            let mut image = Image::with_sectors(512, 9_000_000);
            let home = image.home();
            home.last = home.first + 4096 * 2048 - 1;
            image.parts.truncate(2);
            let mut stick = Stick::new(&image, true, judge);
            stick.says_protected = is_protected;
            vec![stick]
        });
        let line = format!("stick-disk: /home is on the stick 0781:5567, 4,096 MiB{end}");
        over.world.assert_line(&line);
    }
}

#[test]
fn another_number_does_not_fit() {
    assert_does_not_fit(boot_disk(), photos);
    assert_does_not_fit(partition(), photos);
    // The right disk, but another partition.
    let other = |judge: &Judge| {
        let mut table = Image::new(512);
        table.home().id = *b"some other home!";
        image(&table, judge)
    };
    assert_does_not_fit(partition(), other);
    // The right partition on another disk fits.
    assert_chosen(partition(), |judge| {
        let mut table = Image::new(512);
        table.disk = OTHER;
        vec![Stick::new(&table, true, judge)]
    });
}

/// Each rule of `partitions.md` that a stick can break, although its number is right.
#[test]
fn a_broken_rule_does_not_fit() {
    type Change = fn(&mut Image);
    let changes: [(&str, Change); 31] = [
        ("no signature", |image| image.end = [0x55, 0]),
        ("no GPT", |image| image.kinds = [0; 4]),
        ("an older partition", |image| image.kinds = [0xee, 7, 0, 0]),
        ("no EFI PART", |image| image.beginning = *b"EFI PARS"),
        ("another version", |image| image.version = 0x2_0000),
        ("a small header", |image| image.header_size = 91),
        ("a large header", |image| image.header_size = 513),
        ("the sum of the header", |image| image.header_error = 1),
        ("its own place", |image| image.own = 2),
        ("no entries", |image| image.entries = 0),
        ("too many entries", |image| image.entries = 1_025),
        ("small entries", |image| image.entry_size = 64),
        ("odd entries", |image| image.entry_size = 192),
        ("large entries", |image| image.entry_size = 1_024),
        ("the list in sector 1", |image| image.list = 1),
        ("the list among the usable", |image| image.first_usable = 33),
        ("the sum of the list", |image| image.list_error = 1 << 31),
        ("nothing usable", |image| {
            image.last_usable = image.first_usable - 1;
        }),
        ("the second header behind the end", |image| {
            image.second = image.sectors;
        }),
        ("no room for the second list", |image| {
            image.last_usable = image.second - 32;
        }),
        ("another type", |image| image.home().kind = LINUX),
        ("backwards", |image| {
            let home = image.home();
            (home.first, home.last) = (home.last, home.first);
        }),
        ("before the usable", |image| {
            image.first_usable = image.home().first + 1;
            image.parts.remove(0);
            image.parts.insert(0, image.parts[1]);
        }),
        ("behind the usable", |image| {
            image.last_usable = image.home().last - 1;
        }),
        ("shared at the start", |image| {
            image.parts[0].last = image.parts[1].first;
        }),
        ("shared at the end", |image| {
            image.parts[2].first = image.parts[1].last;
        }),
        ("another one is backwards", |image| {
            image.parts[2].last = image.parts[2].first - 1;
        }),
        ("not at a block", |image| image.home().first += 1),
        ("less than a block", |image| {
            image.home().last = image.home().first + 6;
        }),
        ("the number twice", |image| {
            let mut copy = image.parts[1];
            (copy.first, copy.last) = (4_800, 5_199);
            image.parts.push(copy);
        }),
        ("only zeros", |image| {
            image.disk = [0; 16];
            image.home().id = [0; 16];
        }),
    ];
    for (name, change) in changes {
        println!("{name}");
        let make = |judge: &Judge| {
            let mut table = Image::new(512);
            change(&mut table);
            image(&table, judge)
        };
        assert_does_not_fit(boot_disk(), make);
        assert_does_not_fit(partition(), make);
    }
}

#[test]
fn the_log_says_which_rule_is_broken() {
    let over = assert_none(boot_disk(), NONE_FITS, |judge| {
        let mut table = Image::new(512);
        table.home().first += 1;
        vec![image(&table, judge)]
    });
    let start = "WARN stick-disk: Hyle does not use the stick 0781:5567 for /home: ";
    let lines = over.world.lines();
    let count = lines
        .iter()
        .filter(|(_, line)| line.len() > start.len() + 10);
    assert_eq!(count.filter(|(_, line)| line.starts_with(start)).count(), 1);
    // Nobody hears about a stick of somebody else.
    let over = assert_none(boot_disk(), NONE_FITS, |judge| vec![photos(judge)]);
    assert_eq!(over.world.lines().len(), 1);
}

/// Exactly at the edge of each rule, a stick still fits.
#[test]
fn what_is_still_right_fits() {
    type Change = fn(&mut Image);
    let changes: [(&str, Change); 7] = [
        ("a header of a whole sector", |image| {
            image.header_size = 512
        }),
        ("large entries", |image| {
            (image.entries, image.entry_size) = (1_024, 512);
            image.first_usable = 2 + 1_024;
            image.last_usable = image.sectors - 2 - 1_024;
            image.parts.remove(0);
            image.parts.insert(0, image.parts[0]);
            image.parts[0].kind = [0; 16];
            image.parts.remove(2);
        }),
        ("just enough room for the second list", |image| {
            image.last_usable = image.second - 33;
        }),
        ("one block", |image| {
            image.home().last = image.home().first + 7
        }),
        ("from the first usable on", |image| {
            image.first_usable = image.home().first;
            image.parts.remove(2);
            let home = image.parts[1];
            image.parts[0] = home;
            image.parts[0].kind = [0; 16];
        }),
        ("up to the last usable", |image| {
            image.parts[2].kind = [0; 16];
            image.last_usable = image.home().last;
        }),
        ("a block and a half", |image| {
            image.home().last = image.home().first + 11;
        }),
    ];
    for (name, change) in changes {
        println!("{name}");
        assert_chosen(boot_disk(), |judge| {
            let mut table = Image::new(512);
            change(&mut table);
            vec![Stick::new(&table, true, judge)]
        });
    }
}

#[test]
fn a_device_that_is_no_disk_does_not_fit() {
    for kind in [5, 0x1f, 0x20 | 0x1f, 7] {
        assert_does_not_fit(boot_disk(), |judge| {
            let mut stick = image(&Image::new(512), judge);
            stick.kind = kind;
            stick
        });
    }
}

#[test]
fn sectors_of_another_size_do_not_fit() {
    for size in [0, 1, 256, 520, 1_024, 2_048, 8_192, u32::MAX] {
        assert_does_not_fit(boot_disk(), |judge| {
            let mut stick = image(&Image::new(512), judge);
            stick.capacity = Some((5_599, size));
            stick
        });
    }
}

/// "A reader that still says after 2 seconds that it has no card."
#[test]
fn a_reader_has_two_seconds_for_its_card() {
    let reader = |judge: &Judge, after: Option<u64>, is_home: bool| {
        let mut stick = Stick::new(&Image::new(512), is_home, judge);
        stick.card_after = after;
        stick
    };
    assert_does_not_fit(boot_disk(), |judge| reader(judge, None, false));
    assert_does_not_fit(boot_disk(), |judge| reader(judge, Some(2_300), false));
    assert_chosen(boot_disk(), |judge| vec![reader(judge, Some(1_800), true)]);
    // It says so for 2 seconds, and no longer: other sticks have a right to their time.
    let (over, _) = look(boot_disk(), |judge| {
        vec![reader(judge, None, false), home(judge)]
    });
    let offered = over.world.judge().offered().unwrap();
    assert!((1_900 * MS..2_300 * MS).contains(&offered), "{offered}");
}

#[test]
fn a_stick_has_five_seconds_to_get_ready() {
    let make = |judge: &Judge, after: Option<u64>, is_home: bool| {
        let mut stick = Stick::new(&Image::new(512), is_home, judge);
        stick.ready_after = after;
        stick
    };
    assert_chosen(boot_disk(), |judge| vec![make(judge, Some(4_700), true)]);
    assert_unknown(|judge| make(judge, Some(5_300), false));
    assert_unknown(|judge| make(judge, None, false));
}

#[test]
fn a_look_has_five_seconds_altogether() {
    let slow = |judge: &Judge, time: u64, is_home: bool| {
        let mut stick = Stick::new(&Image::new(512), is_home, judge);
        stick.fail(READ, 0, 1, Trouble::Slow(Part::Data, time));
        stick
    };
    assert_chosen(boot_disk(), |judge| vec![slow(judge, 4_700, true)]);
    assert_unknown(|judge| slow(judge, 5_300, false));
    // Many short waits count together.
    let paced = |judge: &Judge, pace: u64, is_home: bool| {
        let mut stick = Stick::new(&Image::new(512), is_home, judge);
        stick.pace = pace;
        stick
    };
    assert_chosen(boot_disk(), |judge| vec![paced(judge, 100, true)]);
    assert_unknown(|judge| paced(judge, 700, false));
}

/// The 5 seconds are for each stick, and not for all together.
#[test]
fn each_stick_has_its_own_time() {
    let over = assert_chosen(boot_disk(), |judge| {
        let mut sticks: Vec<Stick> = (0..3).map(|_| photos(judge)).collect();
        for stick in &mut sticks {
            stick.fail(READ, 0, 1, Trouble::Slow(Part::Data, 4_500));
        }
        sticks.push(home(judge));
        sticks
    });
    assert!(over.world.judge().offered().unwrap() > 13_000 * MS);
}

/// "20 seconds after its start, a stick has no result."
#[test]
fn all_sticks_together_have_twenty_seconds() {
    let (over, _) = look(boot_disk(), |judge| {
        let mut sticks: Vec<Stick> = (0..5).map(|_| photos(judge)).collect();
        for stick in &mut sticks {
            stick.fail(READ, 0, 1, Trouble::Slow(Part::Data, 4_500));
        }
        sticks.insert(0, home(judge));
        sticks
    });
    assert_eq!(over.end, Some(End::NoStick));
    assert!((19_900 * MS..20_100 * MS).contains(&over.at), "{}", over.at);
}

#[test]
fn an_error_makes_a_stick_unknown() {
    // Every attempt to read the table fails, whatever goes wrong.
    let troubles = [
        Trouble::Line(Part::Command),
        Trouble::Line(Part::Data),
        Trouble::Line(Part::Status),
        Trouble::Hang(Part::Data),
        Trouble::RefuseCommand,
        Trouble::WrongSignature,
        Trouble::WrongNumber,
        Trouble::StatusLength(12),
        Trouble::Status(2),
        Trouble::Fail(UNREADABLE),
        Trouble::Fail((4, 0x44)),
    ];
    for trouble in troubles {
        for code in [READ, READ_CAPACITY] {
            println!("{trouble:?} at {code:#x}");
            assert_unknown(|judge| {
                let mut stick = image(&Image::new(512), judge);
                stick.fail(code, 0, 1_000, trouble);
                stick
            });
        }
    }
    for sectors in [0..1, 1..2, 20..21] {
        assert_unknown(|judge| {
            let mut stick = image(&Image::new(512), judge);
            stick.bad_sectors = sectors.clone();
            stick
        });
    }
}

/// "Does not fit: everything that was needed could be read." A stick that sends less than it was
/// asked for has not been read. If that counted as "does not fit", a copy next to it would be used.
#[test]
fn a_short_answer_says_nothing_about_a_stick() {
    let mut wrong = Vec::new();
    for (code, size) in [(INQUIRY, 36), (READ_CAPACITY, 8), (READ, 512)] {
        // How much is missing: everything, nearly everything, and only a little.
        for missing in [size, size - 1, 1] {
            for trouble in [Trouble::Less(missing), Trouble::Missing(missing as u32)] {
                // The page allows a stick that counts wrong for a complete answer to INQUIRY.
                if code == INQUIRY && (missing == 1 || trouble != Trouble::Less(missing)) {
                    continue;
                }
                let (over, _) = look(boot_disk(), |judge| {
                    let mut stick = image(&Image::new(512), judge);
                    stick.fail(code, 0, 1_000, trouble);
                    vec![stick, image(&Image::new(512), judge)]
                });
                if over.end.is_none() {
                    wrong.push(format!("{trouble:?} at {code:#x}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "the copy next to it is used: {wrong:#?}");
}

/// "Everything that was needed could be read, and a rule is broken": what is behind that does not
/// matter any more.
#[test]
fn a_stick_without_a_table_does_not_fit_even_with_a_bad_sector_behind_it() {
    assert_does_not_fit(boot_disk(), |judge| {
        let mut stick = Stick::with_disk(Disk::empty(512, 5_600), None, judge);
        stick.bad_sectors = 1..2;
        stick
    });
}

/// 2^32 sectors are one more than READ CAPACITY (10) can tell.
#[test]
fn more_than_two_tebibytes_do_not_fit() {
    for sectors in [1 << 32, (1 << 32) + 5, 1 << 34] {
        for wanted in [boot_disk(), partition()] {
            assert_does_not_fit(wanted, |judge| {
                image(&Image::with_sectors(512, sectors), judge)
            });
        }
    }
    // One sector less is fine, up to the last one that a table leaves for partitions.
    let over = assert_chosen(boot_disk(), |judge| {
        let mut table = Image::with_sectors(512, (1 << 32) - 1);
        let last = (table.last_usable + 1) / 8 * 8 - 1;
        (table.home().first, table.home().last) = (last - 799, last);
        vec![Stick::new(&table, true, judge)]
    });
    assert_eq!(over.world.count_lines("WARN"), 0);
}

/// "Its table is read all the same." So an error there makes it unknown.
#[test]
fn a_huge_stick_that_cannot_be_read_is_unknown() {
    assert_unknown(|judge| {
        let mut stick = image(&Image::with_sectors(512, 1 << 33), judge);
        stick.bad_sectors = 1..2;
        stick
    });
}

#[test]
fn two_that_fit_are_none() {
    assert_none(boot_disk(), TWO_FIT, |judge| {
        vec![
            image(&Image::new(512), judge),
            image(&Image::new(4096), judge),
        ]
    });
    // Copies of one partition on two disks.
    assert_none(partition(), TWO_FIT, |judge| {
        let mut second = Image::other(512);
        second.home().id = PART;
        let photos = photos(judge);
        vec![
            image(&Image::new(512), judge),
            photos,
            image(&second, judge),
        ]
    });
}

#[test]
fn without_a_stick_it_ends_as_soon_as_all_have_looked() {
    let over = assert_none(boot_disk(), NONE_FITS, |_| Vec::new());
    assert!(over.at < 100 * MS);
}

/// The two copies can be at different drivers.
#[test]
fn it_waits_for_every_driver() {
    for has_copy in [false, true] {
        let over = run_with(boot_disk(), 3, |world| {
            let drivers = [51, 52, 53].map(|number| Driver::new(&world, number));
            let chosen = Stick::new(&Image::new(512), !has_copy, world.judge());
            drivers[0].plug(chosen);
            drivers[0].look();
            async move {
                world.sleep(3_000).await;
                drivers[1].look();
                world.sleep(5_000).await;
                assert_eq!(world.judge().offered(), None);
                if has_copy {
                    let copy = image(&Image::new(512), world.judge());
                    drivers[2].plug(copy);
                }
                drivers[2].look();
                world.offered().await;
                assert!(world.now() < 8_100 * MS);
            }
        });
        assert_eq!(over.end.is_some(), has_copy);
        assert!((8_000 * MS..8_100 * MS).contains(&over.at));
        if has_copy {
            over.world.assert_line(TWO_FIT);
        }
    }
}

/// "20 seconds after its start, a driver has not said that it has looked." From both sides.
#[test]
fn a_driver_has_twenty_seconds_to_look() {
    for time in [19_500, 20_500] {
        let over = run_with(boot_disk(), 2, |world| {
            let first = Driver::new(&world, 51);
            first.plug(home(world.judge()));
            first.look();
            let second = Driver::new(&world, 52);
            async move {
                world.sleep_until(time).await;
                second.look();
                world.offered().await;
            }
        });
        if time < 20_000 {
            assert_eq!(over.end, None);
        } else {
            assert_eq!(over.end, Some(End::NoStick));
            assert!((19_990 * MS..20_050 * MS).contains(&over.at), "{}", over.at);
            over.world.assert_line(DRIVER);
        }
    }
    // One that never connects is missing too.
    let over = run_with(boot_disk(), 2, |world| {
        let first = Driver::new(&world, 51);
        first.plug(home(world.judge()));
        first.look();
        async move { world.offered().await }
    });
    assert_eq!(over.end, Some(End::NoStick));
    over.world.assert_line(DRIVER);
}

#[test]
fn a_driver_that_ends_before_it_has_looked_ends_the_search() {
    for has_stick in [false, true] {
        let over = run_with(boot_disk(), 2, |world| {
            let first = Driver::new(&world, 51);
            first.plug(home(world.judge()));
            first.look();
            let second = Driver::new(&world, 52);
            if has_stick {
                second.plug(photos(world.judge()));
            }
            async move {
                world.sleep(1_000).await;
                second.end();
                world.offered().await;
            }
        });
        assert_eq!(over.end, Some(End::NoStick));
        // "At once."
        assert!((1_000 * MS..1_050 * MS).contains(&over.at), "{}", over.at);
        over.world.assert_line(DRIVER);
    }
}

/// "A stick that is pulled out before the decision, or whose driver ends after it has looked, keeps
/// its result if that is 'does not fit'. Otherwise it counts as unknown."
#[test]
fn a_stick_that_leaves_before_the_decision() {
    for is_pulled in [false, true] {
        for fits in [false, true] {
            let over = run_with(boot_disk(), 3, |world| {
                let drivers = [51, 52, 53].map(|number| Driver::new(&world, number));
                drivers[0].plug(home(world.judge()));
                let leaves = if fits {
                    image(&Image::new(512), world.judge())
                } else {
                    photos(world.judge())
                };
                let leaves = drivers[1].plug(leaves);
                drivers[0].look();
                drivers[1].look();
                async move {
                    world.sleep(500).await;
                    if is_pulled {
                        drivers[1].pull(&leaves);
                    } else {
                        drivers[1].end();
                    }
                    world.sleep(500).await;
                    assert_eq!(world.judge().offered(), None);
                    drivers[2].look();
                    world.offered().await;
                    world.settle().await;
                }
            });
            assert_eq!(over.end.is_some(), fits, "{is_pulled} {fits}");
        }
    }
}

/// The only stick that fits is pulled out, and comes back. Nobody knows what has happened to it.
#[test]
fn a_stick_that_comes_back_before_the_decision_is_unknown() {
    let over = run_with(boot_disk(), 1, |world| {
        let driver = Driver::new(&world, 51);
        let stick = driver.plug(image(&Image::new(512), world.judge()));
        async move {
            world.sleep(500).await;
            driver.pull(&stick);
            world.sleep(500).await;
            driver.plug_again(&stick);
            world.sleep(500).await;
            driver.look();
            world.offered().await;
        }
    });
    assert_eq!(over.end, Some(End::NoStick));
}

/// A stick that is pulled out while it is looked at has no result yet.
#[test]
fn a_stick_that_leaves_during_its_look_is_unknown() {
    let over = run_with(boot_disk(), 1, |world| {
        let driver = Driver::new(&world, 51);
        let mut leaves = photos(world.judge());
        leaves.pace = 200;
        let leaves = driver.plug(leaves);
        driver.plug(home(world.judge()));
        driver.look();
        async move {
            world.sleep(300).await;
            driver.pull(&leaves);
            world.offered().await;
        }
    });
    assert_eq!(over.end, Some(End::NoStick));
}

/// "It answers 0 to every `arrived`", and never looks at another stick.
#[test]
fn after_the_decision_it_looks_at_nothing() {
    let over = run_with(boot_disk(), 2, |world| {
        let drivers = [51, 52].map(|number| Driver::new(&world, number));
        let stick = drivers[0].plug(home(world.judge()));
        let passed = drivers[0].plug(photos(world.judge()));
        drivers[0].look();
        drivers[1].look();
        async move {
            let files = Files::start(&world, &stick).await;
            files.assert_works().await;
            let copy = Rc::new(RefCell::new(image(&Image::new(512), world.judge())));
            assert!(!drivers[0].offer(&copy).await);
            assert!(!drivers[1].offer(&copy).await);
            drivers[1].pull(&copy);
            assert_eq!(
                passed.borrow().left.map(|(_, left)| left),
                Some(Left::PassedOn)
            );
            // A driver that comes back after a crash offers everything again.
            drivers[1].end();
            let again = Driver::new(&world, 54);
            again.look();
            assert!(!again.offer(&copy).await);
            files.assert_works().await;
            assert_eq!(copy.borrow().orders, 0);
        }
    });
    assert_eq!(over.end, None);
}

/// "It looks at each stick that arrives, one after another", also at several drivers.
#[test]
fn sticks_arrive_in_any_order_at_any_driver() {
    for position in 0..6_usize {
        let over = run_with(partition(), 3, |world| {
            let drivers = [51, 52, 53].map(|number| Driver::new(&world, number));
            let mut chosen = None;
            for index in 0..6 {
                let driver = &drivers[index % 3];
                if index == position {
                    chosen = Some(driver.plug(home(world.judge())));
                } else {
                    let mut stick = photos(world.judge());
                    stick.pace = 20;
                    driver.plug(stick);
                }
            }
            for driver in &drivers {
                driver.look();
            }
            async move {
                let files = Files::start(&world, &chosen.unwrap()).await;
                files.assert_works().await;
            }
        });
        assert_eq!(over.end, None);
    }
}

/// "Before it offers `disk`, it sends the chosen stick one SYNCHRONIZE CACHE, for 3 seconds at
/// most. If less than 10 of the 20 seconds are left, it leaves this out."
#[test]
fn it_tries_the_command_for_the_cache_first() {
    for (time, count) in [(0, 1), (9_500, 1), (10_500, 0), (18_000, 0)] {
        let over = run_with(boot_disk(), 1, |world| {
            let driver = Driver::new(&world, 51);
            let stick = driver.plug(home(world.judge()));
            async move {
                world.sleep_until(time).await;
                driver.look();
                world.offered().await;
                assert_eq!(stick.borrow().count(SYNCHRONIZE), count, "at {time}");
            }
        });
        assert_eq!(over.end, None);
    }
}

/// Starts with a stick that treats the first SYNCHRONIZE CACHE like this, and returns how long the
/// decision has taken.
async fn first_sync(world: &World, change: impl FnOnce(&mut Stick)) -> (Files, Handle, u64) {
    let driver = Driver::new(world, 51);
    let mut stick = home(world.judge());
    change(&mut stick);
    let stick = driver.plug(stick);
    driver.look();
    let files = Files::start(world, &stick).await;
    let offered = world.judge().offered().unwrap();
    (files, stick, offered / MS)
}

/// "Otherwise the first `flush` with a write before it would fail on every stick that hangs there."
#[test]
fn a_stick_that_hangs_at_the_first_try_never_gets_it_again() {
    for cache in [Cache::Hangs, Cache::Refuses] {
        let over = run_with(boot_disk(), 1, |world| async move {
            let (files, stick, time) = first_sync(&world, |stick| stick.cache = cache).await;
            let expected = if cache == Cache::Hangs {
                2_900..3_200
            } else {
                0..100
            };
            assert!(expected.contains(&time), "{time} ms");
            assert_eq!(stick.borrow().resets.len(), 1);
            for _ in 0..3 {
                files.assert_works().await;
            }
            assert_eq!(stick.borrow().count(SYNCHRONIZE), 1);
            assert_eq!(stick.borrow().resets.len(), 1);
        });
        assert_eq!(over.end, None);
    }
}

#[test]
fn the_first_try_can_take_nearly_three_seconds() {
    let over = run_with(boot_disk(), 1, |world| async move {
        let slow = Trouble::Slow(Part::Status, 2_800);
        let change = |stick: &mut Stick| stick.fail(SYNCHRONIZE, 0, 1, slow);
        let (files, stick, time) = first_sync(&world, change).await;
        assert!((2_800..3_000).contains(&time), "{time} ms");
        assert!(stick.borrow().resets.is_empty());
        files.assert_works().await;
        assert_eq!(stick.borrow().count(SYNCHRONIZE), 2);
    });
    assert_eq!(over.end, None);
}

#[test]
fn a_stick_can_miss_the_command_for_the_cache() {
    let over = run_with(boot_disk(), 1, |world| async move {
        let (files, stick, _) = first_sync(&world, |stick| stick.cache = Cache::Unknown).await;
        for _ in 0..3 {
            files.assert_works().await;
        }
        assert!(stick.borrow().resets.is_empty());
    });
    assert_eq!(over.end, None);
}

/// A stick that says at first that it has started again fits like every other one.
#[test]
fn a_stick_can_say_first_that_it_has_started() {
    for sense in [RESTARTED, CARD_CHANGED, OTHER_ATTENTION] {
        let (over, handles) = look(boot_disk(), |judge| {
            let mut stick = home(judge);
            stick.attend(0, sense);
            vec![stick]
        });
        if sense == RESTARTED {
            assert_eq!(over.end, None);
        }
        // For the others, the page does not say it, and "unknown" is safe too.
        if over.end.is_none() {
            assert_eq!(handles[0].borrow().left, None);
        }
        let result = over.end.map_or("fits", |_| "unknown");
        println!("a stick that begins with {sense:x?}: {result}");
    }
}

#[test]
fn a_stick_that_loses_its_head_once_is_not_misjudged() {
    // One failed attempt. The page does not say whether that is an error, so the stick can fit or be
    // unknown. It never "does not fit", because then a copy next to it would be used.
    let troubles = [
        Trouble::Line(Part::Command),
        Trouble::Line(Part::Data),
        Trouble::Lost(Part::Status),
        Trouble::WrongNumber,
        Trouble::RefuseCommand,
        Trouble::RefuseStatus(1),
    ];
    for trouble in troubles {
        for code in [INQUIRY, READ_CAPACITY, READ, MODE_SENSE] {
            let (over, _) = look(boot_disk(), |judge| {
                let mut stick = image(&Image::new(512), judge);
                stick.fail(code, 0, 1, trouble);
                vec![stick, image(&Image::new(512), judge)]
            });
            assert_eq!(over.end, Some(End::NoStick), "{trouble:?} at {code:#x}");
            assert_eq!(
                over.world.count_lines(NONE_FITS),
                0,
                "{trouble:?} at {code:#x}"
            );
        }
    }
}

/// The number 0 names nothing.
#[test]
fn a_number_of_zeros_fits_nothing() {
    let zero = Id::from_bytes([0; 16]);
    for wanted in [Wanted::BootDisk(zero), Wanted::Partition(zero)] {
        assert_none(wanted, NONE_FITS, |judge| {
            let mut table = Image::new(512);
            table.disk = [0; 16];
            table.home().id = [0; 16];
            vec![image(&table, judge)]
        });
    }
}

/// Several marked partitions on the boot disk, of which none was named.
#[test]
fn several_marks_need_a_name() {
    let table = || {
        let mut table = Image::new(512);
        table.parts[2].kind = table.parts[1].kind;
        table
    };
    assert_does_not_fit(boot_disk(), |judge| image(&table(), judge));
    assert_chosen(partition(), |judge| vec![Stick::new(&table(), true, judge)]);
}
