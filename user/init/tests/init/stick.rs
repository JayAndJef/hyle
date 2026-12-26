//! What the page says about `stick`: when it runs, what it gets, and what its end means.

use super::usb::{
    computer, count, drivers, end_driver, limits, place, start, start_with, start_with_file,
};
use super::*;

/// Ends `stick` long after everything else, and lets `init` react.
fn end_stick(world: &World, init: &mut InitOnPaper, code: u64) {
    world.time.set(world.time.get() + 60_000);
    world.end("stick", code);
    init.step();
    world.check(init);
}

/// The services that a program may use, and whether it can offer them.
pub fn services(world: &World, name: &str) -> Vec<(String, bool)> {
    let program = world.running()[name];
    let root = world.root.server();
    let names = root.names(program).iter();
    let mut names: Vec<_> = names
        .map(|(name, permission)| {
            let is_offer = *permission == programs::Permission::Offer;
            (name.as_str().to_owned(), is_offer)
        })
        .collect();
    names.sort_unstable();
    names
}

#[test]
fn it_gets_what_the_table_says() {
    let (world, _init) = start(1);
    let stick = world.running()["stick"];
    assert_eq!(times(&world)["stick"], 12);
    assert_eq!(limits(&world)["stick"], 1_200);
    let expected = [
        ("clock", false),
        ("log", false),
        ("stick", true),
        ("usb-devices", true),
    ];
    let expected = expected.map(|(name, is_offer)| (name.to_owned(), is_offer));
    assert_eq!(services(&world, "stick"), expected);
    {
        let root = world.root.server();
        assert_eq!(root.interrupts(stick), []);
        assert_eq!(root.devices(stick), []);
        assert_eq!(root.ports(stick), None);
        assert!(!root.has_device(stick));
    }
    // It has no start page.
    let argument = world.requests().iter().find_map(|request| match request {
        programs::Request::Begin {
            program, argument, ..
        } if *program == stick.get() => Some(*argument),
        _ => None,
    });
    assert_eq!(argument, Some(0));

    // `files` never sees the devices, and a driver never the files.
    let names = |name| {
        let names = services(&world, name).into_iter();
        let names: Vec<_> = names.map(|(name, _)| name).collect();
        names
    };
    assert_eq!(names("files"), ["clock", "disk", "files", "log", "stick"]);
    assert!(!names("usb/1").contains(&"stick".to_owned()));
    // `init` waits for it as little as for the drivers: it has never offered anything here.
    assert_eq!(world.time.get(), 0);
    assert_eq!(world.notes.borrow().log, "");
}

/// "Together this is 920", and 125 for each shell if Hyle uses no controller.
#[test]
fn it_runs_only_with_a_controller() {
    for controllers in [0, 1, 2, 4] {
        let (world, _init) = start(controllers);
        let has_one = controllers > 0;
        assert_eq!(world.running().contains_key("stick"), has_one);
        let times = times(&world);
        assert_eq!(times["shell/2"], if has_one { 117 } else { 125 });
        assert_eq!(times.values().sum::<u64>(), 920);
    }
    let (world, _init) = start_with_file(2, "usb.interrupts = none");
    assert!(!world.running().contains_key("stick"));
    // Without their drivers, the controllers belong to the firmware.
    let world = computer(2, true);
    let _init = start_with(&world, archive("usb"));
    assert!(!world.running().contains_key("stick"));
    assert_eq!(times(&world)["shell/2"], 125);
    // Without a screen, there is no driver for USB either.
    let world = World::new(None);
    world.notes.borrow_mut().devices = computer(1, true).notes.borrow().devices.clone();
    let _init = start_with(&world, archive(""));
    assert!(!world.running().contains_key("stick"));
}

#[test]
fn without_its_file_only_the_sticks_are_missing() {
    let world = computer(2, true);
    let mut init = start_with(&world, archive("stick"));
    assert!(!world.running().contains_key("stick"));
    assert_eq!(world.running().len(), 19);
    assert_eq!(drivers(&world), ["usb/1", "usb/2"]);
    let log = world.notes.borrow().log.clone();
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(log.starts_with("init: ERROR cannot start stick: "));
    // It says so once.
    end_driver(&world, &mut init, "usb/1", 1);
    let log = world.notes.borrow().log.clone();
    assert_eq!(log.matches("cannot start stick").count(), 1);

    // Without a controller, nobody misses the file.
    let world = computer(0, true);
    let _init = start_with(&world, archive("stick"));
    assert_eq!(world.notes.borrow().log, "");
}

/// "`stick` | Nobody. `usb` and `files` connect again".
#[test]
fn its_end_ends_nobody_else() {
    let (world, mut init) = start(2);
    let expected = times(&world);
    // A server never ends by itself, so each code is a crash.
    for code in [PANICKED, 0, 1, 2] {
        let before = world.running();
        end_stick(&world, &mut init, code);
        assert_eq!(changed(&before, &world), ["stick"], "{code}");
        assert_eq!(times(&world), expected);
    }
    // And the other way round, also for `pci`, which only its driver needs.
    let stick = world.running()["stick"];
    for name in ["log", "clock", "pci", "disk", "files", "keyboard"] {
        world.time.set(world.time.get() + 60_000);
        world.end(name, PANICKED);
        init.step();
        world.check(&init);
        assert_eq!(world.running()["stick"], stick, "{name}");
    }
    end_driver(&world, &mut init, "usb/1", 1);
    assert_eq!(world.running()["stick"], stick);
}

#[test]
fn five_crashes_in_a_minute_are_too_many() {
    let (world, mut init) = start(2);
    let mut before = world.running();
    for crash in 1..=5 {
        assert!(world.running().contains_key("stick"), "{crash}");
        world.time.set(world.time.get() + 1_000);
        world.end("stick", PANICKED);
        init.step();
        world.check(&init);
    }
    before.remove("stick");
    assert_eq!(world.running(), before);
    let line = "ERROR stick crashes too often, and is not started again";
    assert_eq!(count(&world, line), 1);
    // Everything else goes on, and is started again as before.
    for name in ["files", "disk", "pci"] {
        world.time.set(world.time.get() + 60_000);
        world.end(name, PANICKED);
        init.step();
        world.check(&init);
        assert!(world.running().keys().eq(before.keys()), "{name}");
    }
    // New shells have the same share.
    assert_eq!(times(&world)["shell/1"], 117);

    // The same from the start on.
    let world = computer(1, true);
    world.notes.borrow_mut().broken = BTreeMap::from([("stick".to_owned(), u32::MAX)]);
    let mut init = start_with(&world, archive(""));
    for _ in 0..5 {
        init.step();
        world.check(&init);
    }
    assert_eq!(count(&world, line), 1);
    assert_eq!(world.running().len(), 18);
    assert_eq!(drivers(&world), ["usb/1"]);
}

#[test]
fn it_has_settings() {
    let text = "stick.priority = 54\nstick.memory = 700\nstick.time = 11\nusb.priority = 53\n";
    let (world, _init) = start_with_file(1, text);
    assert_eq!(world.notes.borrow().log, "");
    assert_eq!(times(&world)["stick"], 11);
    assert_eq!(limits(&world)["stick"], 700);
    let requests = world.requests();
    let priorities = requests.iter().filter_map(|request| match request {
        programs::Request::Create { priority, .. } => Some(priority.get()),
        _ => None,
    });
    let priorities: Vec<_> = priorities.collect();
    assert_eq!(priorities[..6], [58, 56, 57, 54, 54, 53]);

    // Its clients must stay below it, and it below its servers.
    for text in [
        "usb.priority = 55",
        "files.priority = 55",
        "stick.priority = 54",
        "stick.priority = 56",
    ] {
        let (world, _init) = start_with_file(1, text);
        let log = world.notes.borrow().log.clone();
        assert!(
            log.starts_with("init: system.conf, line 1: "),
            "{text}: {log}"
        );
        assert_eq!(log.lines().count(), 1);
    }
    // The shells get a quarter of both, rounded down.
    let (world, _init) = start_with_file(0, "stick.time = 11");
    assert_eq!(times(&world)["shell/1"], 124);
}

/// `init` looks for the controllers before it starts `stick`. If that fails, it is no crash of
/// `stick`.
#[test]
fn if_pci_does_not_answer_stick_is_not_blamed() {
    let next = pci::Place(place(1).0 + 1);
    let line = "ERROR cannot start usb/1: a request failed: Error(OutOfMemory)";
    // Four times, it still tries again.
    let world = computer(2, true);
    world.notes.borrow_mut().refused_questions = Some((next, 4));
    let mut init = start_with(&world, archive(""));
    assert_eq!(world.running().len(), 20);
    assert_eq!(count(&world, line), 4);
    end_stick(&world, &mut init, PANICKED);
    assert!(world.running().contains_key("stick"));

    let world = computer(2, true);
    world.notes.borrow_mut().refused_questions = Some((next, u32::MAX));
    let _init = start_with(&world, archive(""));
    assert_eq!(count(&world, line), 5);
    assert_eq!(drivers(&world), [""; 0]);
    assert!(!world.running().contains_key("stick"));
    assert_eq!(world.running().len(), 17);
    assert_eq!(times(&world)["shell/1"], 125);
    assert!(!world.notes.borrow().log.contains("stick"));
}

#[test]
fn pci_ends_during_the_search() {
    let next = pci::Place(place(1).0 + 1);
    let world = computer(2, true);
    {
        let mut notes = world.notes.borrow_mut();
        notes.refused_questions = Some((next, 4));
        notes.ends_when_asked = true;
    }
    let mut init = start_with(&world, archive(""));
    let how_often = |world: &World, text: &str| world.notes.borrow().log.matches(text).count();
    assert_eq!(how_often(&world, "pci has ended"), 4);
    assert_eq!(world.running().len(), 20);
    // That was no crash of `usb/1` or `stick`, so one more is not too many.
    for name in ["usb/1", "stick"] {
        if name == "stick" {
            world.end(name, PANICKED);
        } else {
            world.end_usb(name, PANICKED);
        }
        init.step();
        world.check(&init);
        assert!(world.running().contains_key(name), "{name}");
    }

    // Without a driver for the disk, nobody else waits for the new `pci`, which is slow here.
    let world = computer(2, true);
    {
        let mut notes = world.notes.borrow_mut();
        notes.may_lack_disk = true;
        notes.refused_questions = Some((next, 1));
        notes.ends_when_asked = true;
        notes.broken = BTreeMap::from([("disk".to_owned(), u32::MAX)]);
    }
    let _init = start_with(&world, archive(""));
    assert_eq!(how_often(&world, "cannot start usb/1"), 1);
    assert_eq!(drivers(&world), ["usb/1", "usb/2"]);
    assert!(world.running().contains_key("stick"));
}
