//! How `files` divides its memory: "If there is not enough RAM for all files of `/usr`, `init` makes
//! none of them, and says so in the log. It gives `files` for `tmp` at most 4,096 Pages, and at most
//! an eighth of what is left after `/bin` and `/usr`."
//!
//! The page does not say how much `files` needs for itself. So these tests look for the edge
//! instead of calculating it.

use runtime::start::PANICKED;

use crate::computer::{CRASHES, HANGS, Room, Setup, Started, WORKS};
use crate::settings::memory;
use crate::unix::{ALWAYS, OWN};
use crate::usr::{check, has_usr, need};

/// The lines of the log about `/usr`.
fn lines(started: &Started) -> usize {
    let log = started.log();
    log.lines().filter(|line| line.contains("/usr")).count()
}

/// Everything that must be true of any computer with shells. Returns whether there is a `/usr`.
#[track_caller]
pub fn check_room(started: &Started) -> bool {
    let has_usr = check_present(started);
    // An earlier file server could have had less room, but not in the tests that use this.
    assert!(!has_usr || lines(started) == 0, "{}", started.report());
    has_usr
}

/// The same, but `files` can have had less room before.
#[track_caller]
fn check_present(started: &Started) -> bool {
    let setup = started.computer.notes.borrow().setup.clone();
    let has_usr = has_usr(started);
    let used = check(started, "shell/3", has_usr);
    let report = started.report();
    let is_missing = setup.has_unix() && !has_usr;
    // "makes none of them, and says so in the log".
    assert!(!is_missing || lines(started) > 0, "{report}");
    assert!(setup.has_unix() || !has_usr, "{report}");

    let share = memory(started, "files");
    let Room { limit, tmp } = started.computer.room(started.number("files"));
    let text = format!("{share} Pages, {used} used, limit={limit}, tmp={tmp}\n{report}");
    assert!(limit + tmp + used <= share, "more than its share: {text}");
    assert!(tmp <= 4_096, "{text}");
    // What `files` needs for itself is not left for files. "A folder counts as 1", so `/tmp` has 1
    // Page also if fewer than 8 are left.
    let most = ((limit + tmp) / 8).max(1);
    assert!(tmp <= most, "more than an eighth: {text}");
    // A file server without room for `/` and `/home` could not even start.
    assert!(limit >= 2, "{text}");
    // "If there is not enough RAM": a few Pages must stay for other files.
    if is_missing {
        assert!(
            limit + tmp < need(&setup, "usr/") + 8,
            "it would fit: {text}"
        );
    }
    has_usr
}

/// A computer with Unix programs and without USB, where `files` gets so many Pages. That is a third
/// of what is left after all numbers of Pages.
fn with_pages(setup: &Setup, pages: u64) -> Started {
    let mut setup = setup.clone();
    setup.pages = OWN + ALWAYS + 500 + 3 * pages;
    let started = setup.start();
    assert_eq!(memory(&started, "files"), pages);
    started
}

/// The smallest number of Pages for `files` with which there is a `/usr`.
fn edge(setup: &Setup) -> u64 {
    let (mut none, mut all) = (2_000, 30_000);
    assert!(!has_usr(&with_pages(setup, none)));
    assert!(has_usr(&with_pages(setup, all)));
    while all - none > 1 {
        let middle = u64::midpoint(none, all);
        if has_usr(&with_pages(setup, middle)) {
            all = middle;
        } else {
            none = middle;
        }
    }
    all
}

/// 100 files of a few sizes, with folders and links between them.
fn unix() -> Setup {
    let mut setup = Setup::without_card();
    for number in 0..100_usize {
        let name = format!("usr/lib/{}/{number}", number % 9);
        setup = setup.file(&name, number * 211);
    }
    setup.link("usr/bin/a", "b").link("usr/bin/c", "/usr/lib")
}

/// Both sides of the edge, one Page apart: all of it, or none of it. `/bin` and the rest work in both
/// cases.
#[test]
fn one_page_decides() {
    for has_disk in [false, true] {
        let mut setup = unix();
        setup.disk = setup.disk.filter(|_| has_disk);
        let edge = edge(&setup);
        for pages in edge - 20..edge + 20 {
            let mut started = with_pages(&setup, pages);
            assert_eq!(check_room(&started), pages >= edge, "{pages}, not {edge}");
            // A new file server decides in the same way.
            if pages.abs_diff(edge) < 2 {
                started.end("files", PANICKED);
                assert_eq!(check_room(&started), pages >= edge, "{pages}, not {edge}");
            }
        }
    }
}

/// At the edge, one Page more in `/usr` or in `/bin` is too much, whatever it is for.
#[test]
fn every_page_counts() {
    let setup = unix();
    let edge = edge(&setup);
    for more in [
        setup.clone().link("usr/z", "b"),
        setup.clone().file("usr/z", 0),
        setup.clone().link("bin/z", "b"),
        setup.clone().file("bin/z", 0),
        // Was 1 Page, and is 2.
        setup.clone().file("usr/lib/1/1", 4_097),
        // An empty file and its folder instead of a file with 1 Page, and one more.
        setup.clone().file("usr/lib/1/x/y", 0),
    ] {
        assert!(
            need(&more, "bin/") + need(&more, "usr/") > need(&setup, "bin/") + need(&setup, "usr/")
        );
        assert!(!check_room(&with_pages(&more, edge)), "{:?}", more.entries);
        // For each Page, `files` can need a part of one for itself.
        assert!(
            check_room(&with_pages(&more, edge + 4)),
            "{:?}",
            more.entries
        );
    }
    // These need no other Page.
    for same in [
        setup.clone().file("usr/lib/1/1", 4_096),
        setup.clone().link("usr/bin/a", &"x".repeat(1_024)),
        setup.clone().file("usr-more", 90_000),
        setup.clone().file("other/file", 90_000),
    ] {
        assert!(check_room(&with_pages(&same, edge)), "{:?}", same.entries);
        assert!(!check_room(&with_pages(&same, edge - 1)));
    }
}

/// Without `/usr`, nothing else is missing, and all that `/usr` would have needed is left.
#[test]
fn the_rest_works() {
    let setup = unix().unix();
    let edge = edge(&setup);
    let with = with_pages(&setup, edge);
    let without = with_pages(&setup, edge - 1);
    assert!(with.numbers().keys().eq(without.numbers().keys()));
    let room = |started: &Started| started.computer.room(started.number("files"));
    let left = |room: Room| room.limit + room.tmp;
    let more = left(room(&without)) - left(room(&with));
    assert_eq!(more, need(&setup, "usr/") - 1);
    // "if the archive has `usr/`", also if nobody can use it.
    assert!(without.runs("random"));
}

/// The disk ends at every moment, once or for good, while there is hardly enough RAM for `/usr`.
/// Without a disk, `files` can need less for itself, so there can be a `/usr` then. But it is always
/// all or nothing, and never more than there is.
#[test]
fn the_disk_ends_while_it_is_tight() {
    let setup = || {
        let setup = Setup::without_card().file("usr/a/b", 90_000);
        setup.file("usr/a/c", 5_000).link("usr/d", "a")
    };
    let mut without = setup();
    without.disk = None;
    let edges = [edge(&setup()), edge(&without)];
    let mut seen = [0; 2];
    for pages in edges.into_iter().flat_map(|edge| [edge - 1, edge]) {
        let last = with_pages(&setup(), pages).computer.notes.borrow().moments;
        for who in ["disk", "pci", "files"] {
            for moment in 0..=last {
                let mut started = with_pages(&setup().fault(moment, who, PANICKED), pages);
                check_present(&started);
                started.end("files", PANICKED);
                seen[usize::from(check_present(&started))] += 1;
            }
        }
        for acts in [vec![CRASHES], vec![WORKS.late(20), CRASHES], vec![HANGS]] {
            let mut setup = setup();
            setup.disk = setup.disk.map(|disk| disk.serves(&acts));
            let mut started = with_pages(&setup, pages);
            check_present(&started);
            for who in ["disk", "disk", "disk", "disk", "disk", "files", "files"] {
                if started.runs(who) {
                    started.end_now(&[(who, PANICKED)]);
                    check_present(&started);
                }
            }
        }
    }
    assert!(seen.iter().all(|count| *count > 20), "{seen:?}");
}

/// Computers from the smallest in which everybody can start to large ones, with what is built in.
/// 2^20 Pages are 4 GiB.
#[test]
fn small_and_large_computers() {
    let mut most = 0;
    let mut results = [0; 2];
    for shares in [
        1_100,
        5_000,
        11_000,
        12_500,
        14_000,
        18_000,
        20_500,
        22_000,
        30_000,
        60_000,
        100_000,
        150_000,
        500_000,
        1 << 20,
        1 << 24,
    ] {
        for (has_unix, usb, has_card) in [
            (false, 0, false),
            (true, 0, false),
            (false, 1, true),
            (true, 1, true),
            (true, 0, true),
        ] {
            let mut setup = if has_unix {
                unix()
            } else {
                Setup::without_card()
            };
            // What is not left for `files` and the shells.
            setup.pages = shares + OWN + ALWAYS + if has_unix || has_card { 500 } else { 0 };
            if has_card {
                setup.cards = Setup::good().cards;
                setup.pages += 2_700 + 400;
            }
            if usb > 0 {
                setup.pages += 2_800 + 1_200;
            }
            let started = setup.usb(usb).start();
            assert_eq!(memory(&started, "files"), shares / 3);
            let has_usr = check_room(&started);
            results[usize::from(has_usr)] += 1;
            let room = started.computer.room(started.number("files"));
            // "at most 4,096 Pages, and at most an eighth": as much as both permit.
            let expected = ((room.limit + room.tmp) / 8).clamp(1, 4_096);
            assert_eq!(room.tmp, expected, "{shares}: {room:?}");
            most = most.max(room.tmp);
        }
    }
    assert_eq!(most, 4_096);
    assert!(results.iter().all(|count| *count > 10), "{results:?}");
}

/// 4,096 is a limit of its own, and an eighth of 32,768.
#[test]
fn both_limits_of_tmp() {
    let mut kinds = [0; 2];
    for pages in (3_900..50_000).step_by(1_170) {
        let started = with_pages(&unix(), pages);
        check_room(&started);
        let room = started.computer.room(started.number("files"));
        let left = room.limit + room.tmp;
        assert_eq!(room.tmp, (left / 8).clamp(1, 4_096), "{pages}: {room:?}");
        kinds[usize::from(room.tmp == 4_096)] += 1;
    }
    assert!(kinds.iter().all(|count| *count > 5), "{kinds:?}");
}
