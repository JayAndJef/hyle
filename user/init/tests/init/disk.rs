//! What the page says about the disk: finding it, its driver after a crash, and `files` without
//! it.

use super::*;

/// What `init` has done with the disk since the start, in one line.
fn story(world: &World) -> Vec<String> {
    let orders = world.notes.borrow().orders.clone();
    let orders = orders.iter().map(|order| match order {
        pci::Request::HandOver { program, .. } => format!("give to {}", program.get()),
        pci::Request::TakeBack { .. } => "take back".to_owned(),
        other => format!("{other:?}"),
    });
    orders.collect()
}

/// Starts `init` on a computer where nothing limits the disk.
fn started_without_limits() -> (World, InitOnPaper) {
    let world = World::new(Some(screen()));
    world.root.server().limit_devices(false);
    let mut init = world.init(archive(""));
    init.step();
    world.check(&init);
    (world, init)
}

/// The programs for which `init` has said that the device is off.
fn freed(world: &World) -> Vec<u64> {
    let requests = world.requests();
    let programs = requests.iter().filter_map(|request| match request {
        programs::Request::DeviceIsOff { program } => Some(*program),
        _ => None,
    });
    programs.collect()
}

/// The setting `disk=` of the present file server.
fn disk_of_files(world: &World) -> String {
    world.words("files").0[2].clone()
}

fn logged(world: &World, line: &str) -> bool {
    let log = &world.notes.borrow().log;
    log.lines().any(|one| one == format!("init: {line}"))
}

/// Ends a driver, and returns the number that it had.
fn crash_driver(world: &World, init: &mut InitOnPaper) -> u64 {
    let number = world.running()["disk"].get();
    world.time.set(world.time.get() + 60_000);
    world.end("disk", PANICKED);
    init.step();
    world.check(init);
    number
}

#[test]
fn after_a_crash_the_disk_is_reset_before_its_ram_is_free() {
    // The reset is needed in both cases.
    for (world, init) in [started_without_limits(), started()] {
        crash_twice(&world, init);
    }
}

fn crash_twice(world: &World, mut init: InitOnPaper) {
    let files = world.running()["files"];
    let old = crash_driver(world, &mut init);
    let new = world.running()["disk"].get();
    // The one that only resets the disk is the first one after the crash.
    let between = new - 1;
    assert_eq!(
        story(world),
        [
            &format!("give to {old}"),
            "take back",
            &format!("give to {between}"),
            "take back",
            &format!("give to {new}"),
        ]
    );
    assert_eq!(freed(world), [old, between]);
    // `files` finds the new driver by itself.
    assert_eq!(world.running()["files"], files);

    // The next time, only the drivers since then count.
    crash_driver(world, &mut init);
    assert_eq!(freed(world), [old, between, new, new + 1]);
}

#[test]
fn the_ram_stays_unused_until_a_reset_works() {
    let (world, mut init) = started_without_limits();
    world.notes.borrow_mut().reset = 1;
    let first = crash_driver(&world, &mut init);
    assert!(world.running().contains_key("disk"));
    assert_eq!(freed(&world), []);
    let first_reset = world.running()["disk"].get() - 1;
    let line = "ERROR the disk cannot be reset, so the RAM of its last driver stays unused";
    assert!(logged(&world, line));

    // A later reset that works is for all earlier drivers of the disk, and for the program that
    // could not reset it.
    world.notes.borrow_mut().reset = 0;
    let old = crash_driver(&world, &mut init);
    assert_eq!(freed(&world), [first, first_reset, old, old + 1]);
}

/// The program that resets the disk has 30 seconds. Then `init` goes on as after a reset that has
/// failed.
#[test]
fn a_reset_that_hangs_does_not_stop_init() {
    for (is_limited, (world, mut init)) in [(false, started_without_limits()), (true, started())] {
        world.notes.borrow_mut().reset_hangs = true;
        let old = world.running()["disk"].get();
        world.end("disk", PANICKED);
        world.end("shell/1", PANICKED);
        init.step();
        world.check(&init);
        assert_eq!(world.running().len(), 17);
        assert_eq!(world.time.get(), 30_000);
        // It is stopped, and the RAM of both is free only with an IOMMU.
        let resetter = world.running()["disk"].get() - 1;
        let expected = if is_limited {
            vec![old, resetter]
        } else {
            vec![]
        };
        assert_eq!(freed(&world), expected);
        assert!(logged(
            &world,
            "ERROR disk does not answer, and was stopped"
        ));
        let line = if is_limited {
            "ERROR the disk cannot be reset"
        } else {
            "ERROR the disk cannot be reset, so the RAM of its last driver stays unused"
        };
        assert!(logged(&world, line));
    }
}

/// `files` runs on, but could not say what is on the disk. What `init` has heard then must not
/// count until the computer stops.
#[test]
fn if_the_driver_ends_while_init_looks_for_home_it_looks_again() {
    let world = World::new(Some(screen()));
    {
        let mut notes = world.notes.borrow_mut();
        notes.settings = Some(b"keyboard = de".to_vec());
        notes.ends_at_home = true;
    }
    let mut init = world.init(archive(""));
    init.step();
    world.check(&init);
    assert_eq!(world.words("keyboard").0, ["keyboard", "layout=de"]);
    assert!(!logged(&world, "cannot"));
    // The same `files` has answered again, and the shells begin in the folder of the user.
    assert!(!logged(&world, "files"));
    let root = world.network.root(world.running()["shell/1"].get());
    let links = Links::new(root);
    let files = Files::new(links.get(Name::new("files").unwrap()).unwrap());
    assert_eq!(files.folder().unwrap(), "/home");
}

#[test]
fn if_pci_has_ended_too_the_new_one_switches_the_disk_off() {
    let (world, mut init) = started();
    let old = world.running()["disk"].get();
    world.end("pci", PANICKED);
    init.step();
    world.check(&init);
    let new = world.running()["disk"].get();
    assert_eq!(story(&world)[1], "take back");
    assert_eq!(freed(&world), [old, new - 1]);
}

/// With an IOMMU, nobody has to trust the driver, and only the reset stays the same.
#[test]
fn a_disk_with_limits_needs_no_warning() {
    let (world, mut init) = started();
    let old = crash_driver(&world, &mut init);
    let between = world.running()["disk"].get() - 1;
    assert_eq!(freed(&world), [old, between]);
    assert_eq!(story(&world).len(), 5);
    world.notes.borrow_mut().reset = 1;
    crash_driver(&world, &mut init);
    assert!(world.running().contains_key("disk"));
    assert!(logged(&world, "ERROR the disk cannot be reset"));
    assert!(!world.notes.borrow().log.contains("WARN"));
}

/// The root program knows at most 32 programs that have had a device. So `init` must let it forget
/// the old drivers of a limited disk also if no reset ever works.
#[test]
fn a_disk_with_limits_survives_many_failed_resets() {
    let (world, mut init) = started();
    world.notes.borrow_mut().reset = 1;
    let mut gone = Vec::new();
    for crash in 1..=36 {
        let old = crash_driver(&world, &mut init);
        let new = world.running()["disk"];
        // The driver, and the program that could not reset the disk.
        gone.extend([old, new.get() - 1]);
        assert_eq!(freed(&world), gone, "after crash {crash}");
        // `give_device` has worked for the new one.
        assert!(world.root.server().has_device(new), "after crash {crash}");
    }
    assert!(logged(&world, "ERROR the disk cannot be reset"));
}

#[test]
fn the_warning_comes_once() {
    let (world, mut init) = started_without_limits();
    let warning = "init: WARN the disk can write to all RAM, so trust its driver like the kernel\n";
    assert_eq!(world.notes.borrow().log, warning);
    assert_eq!(world.words("disk").0, ["disk", "interrupt=128"]);
    crash_driver(&world, &mut init);
    let log = world.notes.borrow().log.clone();
    assert_eq!(log.matches("WARN the disk can write to all RAM").count(), 1);
}

/// Whatever the root program refuses, the RAM of each driver that has ended is freed once.
#[test]
fn no_driver_is_forgotten_if_a_request_fails() {
    // The first two requests ask who has ended, and why.
    for refused in 2..50 {
        let (world, mut init) = started_without_limits();
        world.time.set(60_000);
        world.end("disk", PANICKED);
        let mut root = world.root.server();
        let first = root.requests().len();
        root.refuse_program_after(ProgramNumber::INIT, refused, Error::OutOfMemory);
        drop(root);
        init.step();
        let refused_one = world.root.server().requests()[first..]
            .iter()
            .filter(|(client, _)| *client == ProgramNumber::INIT)
            .nth(refused)
            .map(|(_, request)| *request);
        if let Some(Either::Second(
            programs::Request::NextGone | programs::Request::Wait { program: Some(_) },
        )) = refused_one
        {
            // The root program never refuses these: `next_gone` has no errors, and `wait` only one
            // for programs that `init` has not started.
            continue;
        }
        if let Some(Either::Second(programs::Request::DeviceIsOff { .. })) = refused_one {
            // Nothing can be done if this fails, and it cannot.
            continue;
        }
        world.check(&init);
        let driver = world.running()["disk"];
        let ended = world.requests();
        let ended = ended.iter().filter_map(|request| match request {
            programs::Request::GiveDevice { program, .. } => Some(*program),
            _ => None,
        });
        let root = world.root.server();
        for program in ended.filter(|program| *program != driver.get()) {
            let number = ProgramNumber::new(program).unwrap();
            assert!(!root.has_device(number), "{refused}: {program}");
        }
    }
}

#[test]
fn without_a_disk_files_are_in_ram() {
    let other = pci::Device {
        // The maker is right, but it is a console. The tests of the network have their card.
        model: 0x1043,
        ..DISK
    };
    for devices in [vec![], vec![BRIDGE], vec![BRIDGE, other]] {
        let (world, _init) = started_with(|notes| {
            notes.devices = devices;
            notes.may_lack_disk = true;
        });
        assert_eq!(disk_of_files(&world), "disk=no");
        assert_eq!(world.running().len(), 16);
        assert!(!world.running().contains_key("disk"));
        let line = "there is no virtio disk, so files are in RAM and will be lost";
        assert!(logged(&world, line));
    }
}

#[test]
fn it_takes_the_first_disk_also_in_the_last_place() {
    for model in [0x1042, 0x1001] {
        let last = pci::Device {
            place: pci::Place(u16::MAX),
            model: 0x1041,
            ..DISK
        };
        let disk = pci::Device { model, ..DISK };
        let (world, _init) = started_with(|notes| notes.devices = vec![BRIDGE, disk, last]);
        assert!(world.running().contains_key("disk"));
    }
    // The search ends after the last place.
    let last = pci::Device {
        place: pci::Place(u16::MAX),
        ..BRIDGE
    };
    let (world, _init) = started_with(|notes| {
        notes.devices = vec![last];
        notes.may_lack_disk = true;
    });
    assert_eq!(disk_of_files(&world), "disk=no");
}

#[test]
fn without_the_area_there_is_neither_pci_nor_disk() {
    let world = World::new(Some(screen()));
    world.root.server().set_pci_area(None);
    world.notes.borrow_mut().may_lack_disk = true;
    let mut init = world.init(archive(""));
    init.step();
    world.check(&init);
    assert_eq!(world.running().len(), 15);
    assert_eq!(disk_of_files(&world), "disk=no");
    let line = "the firmware names no PCI devices, so files are in RAM and will be lost";
    assert!(logged(&world, line));
}

#[test]
fn if_the_driver_ends_while_files_looks_files_looks_again() {
    let (world, _init) = started_with(|notes| notes.ends_early = 1);
    assert_eq!(disk_of_files(&world), "disk=yes");
    assert_eq!(world.running().len(), 17);
    let line = "files was stopped, because it needs disk";
    assert!(logged(&world, line));
}

#[test]
fn a_disk_that_makes_files_crash_twice_is_not_used() {
    for crashes in 1..=3 {
        let (world, mut init) = started_with(|notes| {
            notes.broken.insert("files".to_owned(), crashes);
        });
        let expected = if crashes < 2 { "disk=yes" } else { "disk=no" };
        assert_eq!(disk_of_files(&world), expected);
        assert_eq!(world.running().len(), 17);
        let line = "ERROR the disk makes files crash, so files are in RAM and will be lost";
        assert_eq!(logged(&world, line), crashes >= 2);

        // It stays so. After an answer, a crash is an ordinary one.
        for _ in 0..3 {
            world.time.set(world.time.get() + 60_000);
            world.end("files", PANICKED);
            init.step();
            assert_eq!(disk_of_files(&world), expected);
        }
    }
}

#[test]
fn damage_that_shows_at_the_settings_leaves_a_shell() {
    let (world, _init) = started_with(|notes| notes.crashes_at_settings = true);
    assert_eq!(world.running().len(), 17);
    assert_eq!(disk_of_files(&world), "disk=no");
    let line = "ERROR the disk makes files crash, so files are in RAM and will be lost";
    assert!(logged(&world, line));
}

#[test]
fn damage_that_shows_later_leaves_a_shell() {
    let (world, mut init) = started();
    for crash in 1..=9 {
        world.end("files", PANICKED);
        init.step();
        let expected = if crash < 5 { "disk=yes" } else { "disk=no" };
        assert_eq!(disk_of_files(&world), expected);
        assert!(world.running().contains_key("shell/1"));
    }
    // Without the disk, it is a program like the others.
    world.end("files", PANICKED);
    init.step();
    assert!(!world.running().contains_key("files"));
    assert!(logged(
        &world,
        "ERROR files crashes too often, and is not started again"
    ));
}

#[test]
fn a_file_server_that_never_answers_counts_as_crashed() {
    let (world, _init) = started_with(|notes| notes.silent = 2);
    assert_eq!(world.running().len(), 17);
    assert_eq!(disk_of_files(&world), "disk=no");
    assert!(logged(
        &world,
        "ERROR files does not answer, and was stopped"
    ));
    // Twice 30 seconds.
    assert_eq!(world.time.get(), 60_000);
}

#[test]
fn if_the_driver_is_given_up_files_goes_on_with_the_tools() {
    let (world, mut init) = started();
    let files = world.running()["files"];
    for crash in 1..=5 {
        world.notes.borrow_mut().may_lack_disk = crash == 5;
        world.end("disk", PANICKED);
        init.step();
        world.check(&init);
    }
    let running = world.running();
    assert!(!running.contains_key("disk"));
    assert_eq!((running.len(), running["files"]), (16, files));

    // The next one does not even try.
    world.end("files", PANICKED);
    init.step();
    assert_eq!(disk_of_files(&world), "disk=no");
    assert_eq!(world.running().len(), 16);
}
