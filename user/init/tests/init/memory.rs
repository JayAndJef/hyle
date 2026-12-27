//! Who gets how much memory, on computers with other devices and other amounts of RAM.
//!
//! "What belongs to `random`, `net` and `virtio-net` is set aside only with a network card that Hyle
//! uses (for `random` also with Unix programs), and what belongs to `usb` and `stick` only with such
//! a USB controller." The archive here has no Unix programs. `tests/spec_network` has them.

use super::*;

/// How many Pages `init` keeps for itself.
const OWN: u64 = 1_000;

/// How many Pages the archive has, rounded up.
const ARCHIVE: u64 = 1_500;

/// RAM in MiB, and how many Pages the root program has then. It has said so in QEMU, apart from the
/// first one, which is an estimate.
const COMPUTERS: [(u64, u64); 4] = [
    (96, 23_600),
    (160, 39_709),
    (512, 128_211),
    (2_048, 517_436),
];

/// How many Pages `init` can give away on such a computer.
fn free_of(all: u64) -> u64 {
    all - ARCHIVE - OWN
}

/// A computer with so many USB controllers, perhaps with a card, where `init` can give away so many
/// Pages.
fn computer(controllers: u16, has_card: bool, free: u64) -> World {
    let world = if has_card {
        network::computer(controllers, true)
    } else {
        usb::computer(controllers, true)
    };
    let limit = protocol::memory::Limit::new(free + OWN).unwrap();
    world.root.server().set_limit(ProgramNumber::INIT, limit);
    world
}

/// What `files` and each shell have got. All of them have always got the same.
fn shares(world: &World) -> (u64, u64) {
    let mut found = BTreeMap::new();
    for (name, pages) in created(world) {
        if name == "files" || name.starts_with("shell/") {
            let kind = name.split('/').next().unwrap().to_owned();
            assert_eq!(*found.entry(kind).or_insert(pages), pages, "{name}");
        }
    }
    (found["files"], found["shell"])
}

/// The name and the limit of each program that `init` has made.
fn created(world: &World) -> Vec<(String, u64)> {
    let mut last = 0;
    let requests = world.requests().into_iter();
    let created = requests.filter_map(|request| match request {
        programs::Request::Create { limit, .. } => {
            last = limit.get();
            None
        }
        programs::Request::SetName { name, .. } => Some((name.as_str().to_owned(), last)),
        _ => None,
    });
    created.collect()
}

/// What stays free for each program with a number of Pages, by the names of the programs.
fn set_aside(controllers: u16, has_card: bool) -> BTreeMap<String, u64> {
    let mut found = BTreeMap::new();
    for program in Program::ALL {
        let is_there = match program {
            Program::Usb(number) => u16::from(number.get()) <= controllers,
            Program::Stick => controllers > 0,
            Program::Random | Program::Net | Program::VirtioNet => has_card,
            _ => true,
        };
        let table = built_in(1_280);
        let entry = table.iter().find(|entry| entry.name == program.file());
        let ::settings::Memory::Pages(mut pages) = entry.unwrap().memory else {
            continue;
        };
        if let Program::Usb(_) = program {
            // The rest of what the drivers share stays unused.
            pages = (pages / u64::from(controllers.max(1))).min(400);
        }
        if is_there {
            found.insert(program.name().unwrap().as_str().to_owned(), pages);
        }
    }
    found
}

/// Checks each moment from the start until now: whoever has a number of Pages and does not run could
/// start at once. So the shares never take what belongs to somebody else.
fn check_every_moment(world: &World, set_aside: &BTreeMap<String, u64>, free: u64) {
    let mut running: BTreeMap<u64, (String, u64)> = BTreeMap::new();
    let mut last = 0;
    for request in world.requests() {
        match request {
            programs::Request::Create { limit, .. } => last = limit.get(),
            programs::Request::SetName { program, name } => {
                let name = match name.as_str() {
                    "nvme" | "stick-disk" => "disk",
                    name => name,
                };
                running.insert(program, (name.to_owned(), last));
                let used: u64 = running.values().map(|(_, pages)| pages).sum();
                let is_missing = |name: &String| !running.values().any(|(one, _)| one == name);
                let missing = set_aside.iter().filter(|(name, _)| is_missing(name));
                let missing: u64 = missing.map(|(_, pages)| pages).sum();
                assert!(
                    used + missing <= free,
                    "{used} {missing} {free} {running:?}"
                );
            }
            programs::Request::Wait {
                program: Some(program),
            } => {
                running.remove(&program.get());
            }
            _ => {}
        }
    }
    assert!(!world.notes.borrow().log.contains("LimitReached"));
}

/// The least amount of RAM is too small for all devices together. The shells run there too, but not
/// everybody gets what the settings say.
#[test]
fn what_files_and_the_shells_get() {
    // Without devices, with USB, with a card, and with both: `files`, and each shell.
    let expected = [
        [(1_582, 791), (249, 200), (382, 200), (200, 200)],
        [
            (6_952, 3_476),
            (5_619, 2_809),
            (5_752, 2_876),
            (4_419, 2_209),
        ],
        [
            (36_453, 18_226),
            (35_119, 17_559),
            (35_253, 17_626),
            (33_919, 16_959),
        ],
        [
            (166_194, 83_097),
            (164_861, 82_430),
            (164_994, 82_497),
            (163_661, 81_830),
        ],
    ];
    let mut found = [[(0, 0); 4]; 4];
    for ((ram, all), row) in COMPUTERS.into_iter().zip(&mut found) {
        let free = free_of(all);
        let kinds = [(0, false), (1, false), (0, true), (1, true)];
        for ((controllers, has_card), cell) in kinds.into_iter().zip(row) {
            let world = computer(controllers, has_card, free);
            let mut init = usb::start_with(&world, archive(""));
            network::react(&world, &mut init);
            *cell = shares(&world);
            let mut count = 17;
            count += if controllers > 0 { 2 } else { 0 };
            count += if has_card { 3 } else { 0 };
            if ram > 96 {
                assert_eq!(world.running().len(), count);
                let set_aside = set_aside(controllers, has_card);
                check_every_moment(&world, &set_aside, free);
            }
            for name in ALL {
                assert!(world.running().contains_key(name), "{ram}: {name}");
            }
        }
    }
    assert_eq!(found, expected);
}

/// A device counts only if Hyle uses it.
#[test]
fn a_device_that_is_not_used_leaves_its_memory() {
    let free = 50_000;
    let shares_with = |controllers, has_card, missing: &str, text: &str| {
        let world = computer(controllers, has_card, free);
        let _init = usb::start_with(&world, archive_with(missing, Some(text)));
        shares(&world)
    };
    let none = shares_with(0, false, "", "");
    let usb = shares_with(1, false, "", "");
    let card = shares_with(0, true, "", "");
    let both = shares_with(1, true, "", "");
    // A third of 4,000, of 3,600, and of both. Each number is rounded down.
    for (less, pages) in [(usb, 4_000), (card, 3_600), (both, 7_600)] {
        assert!((3 * (none.0 - less.0)).abs_diff(pages) < 3, "{less:?}");
        assert!((6 * (none.1 - less.1)).abs_diff(pages) < 6, "{less:?}");
    }
    assert_eq!(usb, shares_with(8, false, "", ""));

    assert_eq!(shares_with(1, true, "", "network = no"), usb);
    for name in network::NAMES {
        assert_eq!(shares_with(1, true, name, ""), usb, "{name}");
    }
    assert_eq!(shares_with(1, true, "", "usb.interrupts = none"), card);
    assert_eq!(shares_with(1, true, "usb", ""), card);
    // The controller is used all the same.
    assert_eq!(shares_with(1, true, "stick", ""), both);
    let text = "network = no\nusb.interrupts = none";
    assert_eq!(shares_with(1, true, "", text), none);
    // Other numbers of Pages count in the same way.
    let text = "net.memory = 3000\nusb.memory = 2500";
    assert_eq!(shares_with(0, false, "", text), none);
    assert_eq!(shares_with(0, true, "", text).0, card.0 - 100);
    assert_eq!(shares_with(1, false, "", text).0, usb.0 + 100);
}

/// "If `pci` hangs or crashes at that moment, nobody may wait longer than today; then count them as
/// there."
#[test]
fn if_pci_says_nothing_the_devices_count_as_there() {
    let free = 50_000;
    let get = |controllers, has_card, text: &str, change: fn(&mut Notes)| {
        let world = computer(controllers, has_card, free);
        world.notes.borrow_mut().may_lack_disk = true;
        change(&mut world.notes.borrow_mut());
        let mut init = world.init(archive_with("", Some(text)));
        init.step();
        (shares(&world), world.time.get())
    };
    let (none, _) = get(0, false, "", |_| {});
    let (usb, _) = get(1, false, "", |_| {});
    let (card, _) = get(0, true, "", |_| {});
    let (both, _) = get(1, true, "", |_| {});
    let hangs = |notes: &mut Notes| {
        notes.hangs = true;
        notes.late = BTreeMap::from([("pci".to_owned(), u32::MAX)]);
    };
    let crashes = |notes: &mut Notes| {
        notes.broken = BTreeMap::from([("pci".to_owned(), u32::MAX)]);
    };
    let refuses = |notes: &mut Notes| {
        notes.refused_questions = Some((pci::Place(PLACE_BEHIND), u32::MAX));
    };
    for (change, time) in [
        (hangs as fn(&mut Notes), 30_000),
        (crashes, 0),
        (refuses, 0),
    ] {
        for (controllers, has_card) in [(0, false), (1, true)] {
            assert_eq!(get(controllers, has_card, "", change), (both, time));
        }
        // What the settings forbid is never there.
        assert_eq!(get(1, true, "network = no", change), (usb, time));
        assert_eq!(get(1, true, "usb.interrupts = none", change), (card, time));
    }

    // Without a screen, or if the firmware names no devices, nobody has to ask.
    let world = computer(1, true, free);
    world.root.server().set_pci_area(None);
    world.notes.borrow_mut().may_lack_disk = true;
    let _init = usb::start_with(&world, archive(""));
    assert_eq!(shares(&world), none);
}

/// The first place behind the disk, for which `init` asks in every one of these computers.
const PLACE_BEHIND: u16 = DISK.place.0 + 1;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(100))]

    /// Any programs crash at the start and later, in any order and also together. Whoever has a
    /// number of Pages can always start.
    #[test]
    fn the_pages_of_everybody_stay_free(
        all in 38_000..130_000_u64,
        controllers in 0..=9_u16,
        has_card: bool,
        first in prop::collection::vec(any::<prop::sample::Index>(), 0..5),
        refused in prop::option::of((0..4_u32, any::<bool>())),
        rounds in prop::collection::vec(
            (
                prop::collection::vec(any::<prop::sample::Index>(), 0..5),
                prop::collection::vec((0..3_000_u64, any::<prop::sample::Index>()), 0..3),
            ),
            0..5,
        ),
    ) {
        let free = free_of(all);
        let world = computer(controllers, has_card, free);
        let set_aside = set_aside(controllers.min(8), has_card);
        let mut names: Vec<_> = set_aside.keys().cloned().collect();
        names.extend(["files", "shell/1", "shell/2", "shell/3", "shell/4"].map(str::to_owned));
        {
            let mut notes = world.notes.borrow_mut();
            // `pci` can crash so often here that there is no disk.
            notes.may_lack_disk = true;
            for index in first {
                *notes.broken.entry(index.get(&names).clone()).or_insert(0) += 1;
            }
            // `files` gets no disk after a second crash, which is another test.
            notes.broken.remove("files");
            if let Some((count, ends)) = refused {
                notes.refused_questions = Some((pci::Place(PLACE_BEHIND), count));
                notes.ends_when_asked = ends;
            }
        }
        let mut init = world.init(archive(""));
        network::react(&world, &mut init);
        network::react(&world, &mut init);
        for (now, later) in rounds {
            world.time.set(world.time.get() + 60_000);
            let ends = later.iter().map(|(after, index)| {
                (*after, index.get(&names).clone(), PANICKED)
            });
            let ends = ends.filter(|(_, name, _)| name != "virtio-net" && !name.starts_with("usb/"));
            world.notes.borrow_mut().ends_in_reset = ends.collect();
            world.notes.borrow_mut().card.takes = 2_000;
            for index in now {
                let name = index.get(&names);
                if world.running().contains_key(name) {
                    network::end_now(&world, name, PANICKED);
                }
            }
            network::react(&world, &mut init);
        }
        check_every_moment(&world, &set_aside, free);
        // The shares are the same from the first start on.
        shares(&world);
    }
}
