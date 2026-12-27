//! What the page says about USB controllers, with a driver on paper that does whatever a test
//! wants.

use super::*;

/// What a driver does as soon as it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// It ends with this code.
    Exit(u64),
    /// It does nothing that `init` could see. A real driver serves then.
    Run,
}

/// What the driver does at one controller.
#[derive(Clone, Copy, Debug)]
pub struct Behaviour {
    pub serve: Act,
    /// With `reset=yes`.
    pub reset: Act,
}

/// A controller that works.
const GOOD: Behaviour = Behaviour {
    serve: Act::Run,
    reset: Act::Exit(0),
};

/// One run of the driver.
#[derive(Clone, Debug)]
pub struct Run {
    pub place: pci::Place,
    pub words: Vec<String>,
    pub program: ProgramNumber,
    /// How it has ended.
    pub code: Option<u64>,
}

impl Run {
    fn is_reset(&self) -> bool {
        self.words.contains(&"reset=yes".to_owned())
    }
}

/// The registers of a USB controller: 64 KiB, somewhere else for each.
pub fn area(devices: &[pci::Device], place: pci::Place, number: u8) -> Option<(u64, u64)> {
    let device = devices.iter().find(|device| device.place == place)?;
    (device.class == CLASS).then_some(match number {
        0 => (registers(place), 0x1_0000),
        _ => (0, 0),
    })
}

fn registers(place: pci::Place) -> u64 {
    0x10_0000_0000 + (u64::from(place.0) << 16)
}

const CLASS: u32 = 0x0c_0330;

/// The controller with this number, from 1 on.
pub fn controller(number: u16) -> pci::Device {
    pci::Device {
        place: place(number),
        maker: 0x8086,
        model: 0xa0ed,
        class: CLASS,
    }
}

pub fn place(number: u16) -> pci::Place {
    pci::Place(0x100 * number)
}

impl World {
    /// Lets the driver of a USB controller run for the first time.
    pub fn run_usb(&self, name: &str, program: ProgramNumber) {
        let words = self.words(name).0;
        let mut notes = self.notes.borrow_mut();
        let mut drivers = notes.drivers.iter();
        let (place, _) = drivers.find(|(_, driver)| **driver == program).unwrap();
        let place = *place;
        let run = Run {
            place,
            words,
            program,
            code: None,
        };
        let is_reset = run.is_reset();
        // Something may still be on its way from the controller, which the new driver would take
        // for its own.
        let last = notes.usb_runs.iter().rev().find(|run| run.place == place);
        if let Some(last) = last
            && !is_reset
        {
            assert!(last.is_reset() && last.code == Some(0), "{last:?}");
        }
        let behaviour = notes.usb.get(&place).copied().unwrap_or(GOOD);
        let asks_stick_disk = run.words.contains(&"disks=yes".to_owned());
        notes.usb_runs.push(run);
        let other = notes.ends_at_usb_reset.take_if(|_| is_reset);
        let another = notes.ends_with_usb_reset.take_if(|_| is_reset);
        drop(notes);
        if let Some(other) = other {
            // This one hangs, so that the end of the other one comes first.
            return self.end(other, PANICKED);
        }
        if asks_stick_disk {
            self.ask_stick_disk(program);
        }
        let act = if is_reset {
            behaviour.reset
        } else {
            behaviour.serve
        };
        if let Act::Exit(code) = act {
            self.end_usb(name, code);
        }
        if let Some(another) = another {
            self.end(another, PANICKED);
        }
    }

    pub fn end_usb(&self, name: &str, code: u64) {
        let program = self.running()[name];
        let mut notes = self.notes.borrow_mut();
        let mut runs = notes.usb_runs.iter_mut();
        runs.find(|run| run.program == program).unwrap().code = Some(code);
        drop(notes);
        self.end(name, code);
    }

    /// Checks that the RAM of no driver is free while its controller could still write into it,
    /// and that each driver that runs has its controller.
    pub fn check_usb(&self) {
        let freed = freed(self);
        let running = self.running();
        let notes = self.notes.borrow();
        let root = self.root.server();
        for (index, run) in notes.usb_runs.iter().enumerate() {
            let name = running.iter().find(|(_, number)| **number == run.program);
            if let Some((name, number)) = name {
                assert!(name.starts_with("usb/") && !run.is_reset(), "{name}");
                assert_eq!(notes.drivers.get(&run.place), Some(number));
                assert!(root.has_device(*number));
            }
            let mut later = notes.usb_runs[index..].iter();
            let is_reset = later
                .any(|other| other.place == run.place && other.is_reset() && other.code == Some(0));
            let is_off = is_reset || run.code == Some(2) && !run.is_reset();
            let is_free = freed.contains(&run.program.get());
            if name.is_some() || !is_off && !is_limited(self) {
                assert!(!is_free, "{run:?}");
            }
        }
        let unique: BTreeSet<_> = freed.iter().collect();
        assert_eq!(unique.len(), freed.len(), "freed twice");
    }
}

/// Whether something limits the devices of this computer. The log says if not.
fn is_limited(world: &World) -> bool {
    !world.notes.borrow().log.contains("can write to all RAM")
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

/// A computer with the usual disk and so many USB controllers.
pub fn computer(count: u16, is_limited: bool) -> World {
    let world = World::new(Some(screen()));
    world.root.server().limit_devices(is_limited);
    let controllers = (1..=count).map(controller);
    world.notes.borrow_mut().devices.extend(controllers);
    world
}

pub fn start_with(world: &World, archive: Archive<'static>) -> InitOnPaper {
    let mut init = world.init(archive);
    init.step();
    world.check(&init);
    init
}

pub fn start(count: u16) -> (World, InitOnPaper) {
    let world = computer(count, true);
    let init = start_with(&world, archive(""));
    (world, init)
}

pub fn start_with_file(count: u16, text: &str) -> (World, InitOnPaper) {
    let world = computer(count, true);
    let init = start_with(&world, archive_with("", Some(text)));
    (world, init)
}

/// What has happened with this controller, in one line.
fn story(world: &World, number: u16) -> String {
    let notes = world.notes.borrow();
    let place = place(number);
    let steps = notes.orders.iter().filter_map(|order| match order {
        pci::Request::HandOver {
            place: other,
            program,
        } if *other == place => {
            let mut runs = notes.usb_runs.iter();
            let run = runs.find(|run| run.program == *program);
            Some(match run {
                Some(run) if run.is_reset() => "reset",
                Some(_) => "serve",
                None => "nothing",
            })
        }
        pci::Request::TakeBack { place: other } if *other == place => Some("back"),
        _ => None,
    });
    steps.collect::<Vec<_>>().join(", ")
}

/// The numbers of the programs that had this controller.
fn programs_at(world: &World, number: u16) -> Vec<u64> {
    let notes = world.notes.borrow();
    let runs = notes.usb_runs.iter();
    let runs = runs.filter(|run| run.place == place(number));
    runs.map(|run| run.program.get()).collect()
}

/// The drivers that run.
pub fn drivers(world: &World) -> Vec<String> {
    let running = world.running().into_keys();
    running.filter(|name| name.starts_with("usb/")).collect()
}

/// How often this line is in the log.
pub fn count(world: &World, line: &str) -> usize {
    let notes = world.notes.borrow();
    let line = format!("init: {line}");
    notes.log.lines().filter(|one| *one == line).count()
}

/// Lets `init` react, and once more to what the new programs do.
fn react(world: &World, init: &mut InitOnPaper) {
    init.step();
    world.clone().settle(1);
    init.step();
    world.check(init);
}

/// Ends a driver long after everything else, and lets `init` react.
pub fn end_driver(world: &World, init: &mut InitOnPaper, name: &str, code: u64) {
    world.time.set(world.time.get() + 60_000);
    world.end_usb(name, code);
    react(world, init);
}

/// Lets each reset of this controller do nothing, for ever.
pub fn let_resets_hang(world: &World, number: u16) {
    let reset = Act::Run;
    behave(world, number, Behaviour { reset, ..GOOD });
}

pub fn behave(world: &World, number: u16, behaviour: Behaviour) {
    let mut notes = world.notes.borrow_mut();
    notes.usb.insert(place(number), behaviour);
}

/// How many Pages each program had when it was made, by name.
pub fn limits(world: &World) -> BTreeMap<String, u64> {
    let mut limits = BTreeMap::new();
    let mut last = None;
    for request in world.requests() {
        match request {
            programs::Request::Create { limit, .. } => last = Some(limit.get()),
            programs::Request::SetName { name, .. } => {
                limits.insert(name.as_str().to_owned(), last.unwrap());
            }
            _ => {}
        }
    }
    limits
}

#[test]
fn each_controller_gets_a_driver_between_the_disk_and_files() {
    let (world, _init) = start(2);
    assert_eq!(world.running().len(), 20);
    assert_eq!(world.notes.borrow().log, "");
    let requests = world.requests();
    let names = requests.iter().filter_map(|request| match request {
        programs::Request::SetName { name, .. } => Some(name.as_str().to_owned()),
        _ => None,
    });
    let names: Vec<_> = names.take(8).collect();
    assert_eq!(
        names,
        [
            "log", "clock", "pci", "disk", "stick", "usb/1", "usb/2", "files"
        ]
    );
    let priorities = requests.iter().filter_map(|request| match request {
        programs::Request::Create { priority, .. } => Some(priority.get()),
        _ => None,
    });
    let priorities: Vec<_> = priorities.take(8).collect();
    assert_eq!(priorities, [58, 56, 57, 54, 55, 54, 54, 52]);

    let running = world.running();
    for (number, interrupt) in [(1, 129), (2, 130)] {
        let name = format!("usb/{number}");
        let driver = running[&name];
        let words = [
            "usb".to_owned(),
            format!("number={number}"),
            format!("interrupt={interrupt}"),
        ];
        // `limited` is only for virtio disks.
        assert_eq!(world.words(&name).0, words);
        let root = world.root.server();
        let interrupts = root.interrupts(driver).iter().map(|one| one.get());
        assert!(interrupts.eq([interrupt]));
        let devices = root.devices(driver).iter();
        let devices = devices.map(|one| (one.address().get(), one.pages()));
        assert!(devices.eq([(registers(place(number)), 16)]));
        assert_eq!(root.ports(driver), None);
        assert!(root.has_device(driver));
        let names = root.names(driver).iter();
        let mut names: Vec<_> = names.map(|(name, _)| name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["clock", "keyboard", "log", "pci", "usb-devices"]);
        assert_eq!(story(&world, number), "serve");
    }
}

/// "Each driver gets the same part of `usb.time` and of `usb.memory`, rounded down, and at most
/// 400 Pages."
#[test]
fn they_share_time_and_memory() {
    for (controllers, time, pages) in [
        (1, 20, 400),
        (2, 10, 400),
        (3, 6, 400),
        (4, 5, 400),
        (5, 4, 400),
        (6, 3, 400),
        (7, 2, 400),
        (8, 2, 350),
        (9, 2, 350),
        (11, 2, 350),
    ] {
        let (world, _init) = start(controllers);
        let used = controllers.min(8);
        let expected: Vec<_> = (1..=used).map(|number| format!("usb/{number}")).collect();
        assert_eq!(drivers(&world), expected);
        let (times, limits) = (times(&world), limits(&world));
        for (index, name) in expected.iter().enumerate() {
            assert_eq!(times[name], time, "{controllers}");
            assert_eq!(limits[name], pages, "{controllers}");
            let interrupt = format!("interrupt={}", 129 + index);
            assert_eq!(world.words(name).0[2], interrupt);
        }
        for shell in 1..=4 {
            assert_eq!(times[&format!("shell/{shell}")], 117);
        }
        let log = world.notes.borrow().log.clone();
        let expected = match controllers - used {
            0 => String::new(),
            others => format!(
                "init: USB controllers without a driver, because usb.interrupts has no number for \
                 them: {others}\n"
            ),
        };
        assert_eq!(log, expected);
    }
}

/// The places decide, and not the order in which other devices lie between them.
#[test]
fn only_controllers_with_xhci_count() {
    let world = World::new(Some(screen()));
    let other = |place, class| pci::Device {
        place: pci::Place(place),
        class,
        ..controller(1)
    };
    world.notes.borrow_mut().devices = vec![
        other(0x08, 0x0c_0320),
        controller(1),
        // The disk lies between them, and an older controller too.
        pci::Device {
            place: pci::Place(0x110),
            ..DISK
        },
        other(0x120, 0x0c_0300),
        other(0x128, 0x0c_0331),
        controller(2),
        other(u16::MAX, CLASS),
    ];
    let _init = start_with(&world, archive(""));
    assert_eq!(drivers(&world), ["usb/1", "usb/2", "usb/3"]);
    assert_eq!(story(&world, 1), "serve");
    assert_eq!(story(&world, 2), "serve");
    let notes = world.notes.borrow();
    assert_eq!(
        notes.drivers[&pci::Place(u16::MAX)],
        world.running()["usb/3"]
    );
}

#[test]
fn the_settings_say_how_many_are_used() {
    let text = "usb.interrupts = 140-141\nusb.time = 9\nusb.memory = 500\nusb.priority = 53\n\
                shell.time = 100\n";
    let (world, _init) = start_with_file(3, text);
    let line = "USB controllers without a driver, because usb.interrupts has no number for them: 1";
    assert_eq!(count(&world, line), 1);
    assert_eq!(drivers(&world), ["usb/1", "usb/2"]);
    assert_eq!(world.words("usb/2").0[2], "interrupt=141");
    assert_eq!(times(&world)["usb/2"], 4);
    // It has 8 more without a network card.
    assert_eq!(times(&world)["shell/1"], 108);
    assert_eq!(limits(&world)["usb/1"], 250);
    let created = world.requests().into_iter().filter(|request| {
        matches!(request, programs::Request::Create { priority, .. } if priority.get() == 53)
    });
    // `power` has it too.
    assert_eq!(created.count(), 3);
}

/// The firmware goes on imitating a PS/2 keyboard then, so `init` must not touch them.
#[test]
fn with_none_no_controller_is_touched() {
    let (world, _init) = start_with_file(2, "usb.interrupts = none\nusb.time = 23\nlog.time = 20");
    assert_eq!(drivers(&world), [""; 0]);
    assert_eq!(world.running().len(), 17);
    assert_eq!(story(&world, 1), "");
    // A quarter of `usb.time` and `stick.time` together, rounded down.
    assert_eq!(times(&world)["shell/4"], 125);
    let line = "USB controllers without a driver, because usb.interrupts has no number for them: 2";
    assert_eq!(count(&world, line), 1);
}

/// "If one cannot be started, the log says why, and everything else goes on."
#[test]
fn without_the_file_everything_else_runs() {
    let world = computer(2, true);
    let mut init = start_with(&world, archive("usb"));
    assert_eq!(world.running().len(), 17);
    assert_eq!(story(&world, 1), "");
    let log = world.notes.borrow().log.clone();
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(log.starts_with("init: ERROR cannot start a driver for USB: "));
    // Hyle uses no controller then.
    assert_eq!(times(&world)["shell/1"], 125);
    // It does not say so again later.
    world.end("shell/1", 0);
    init.step();
    world.check(&init);
    assert_eq!(world.notes.borrow().log.lines().count(), 2);

    // Without a controller, nobody misses the file.
    let world = computer(0, true);
    let _init = start_with(&world, archive("usb"));
    assert_eq!(world.notes.borrow().log, "");
}

#[test]
fn without_a_screen_or_pci_there_is_no_driver() {
    let world = World::new(None);
    world.notes.borrow_mut().devices.push(controller(1));
    let _init = start_with(&world, archive(""));
    assert_eq!(drivers(&world), [""; 0]);
    assert_eq!(story(&world, 1), "");

    let world = computer(1, true);
    world.root.server().set_pci_area(None);
    world.notes.borrow_mut().may_lack_disk = true;
    let _init = start_with(&world, archive(""));
    assert_eq!(world.running().len(), 15);
    assert_eq!(times(&world)["shell/1"], 125);

    // Here `pci` never works.
    let world = computer(1, true);
    world.notes.borrow_mut().may_lack_disk = true;
    let broken = BTreeMap::from([("pci".to_owned(), u32::MAX)]);
    world.notes.borrow_mut().broken = broken;
    let _init = start_with(&world, archive(""));
    assert_eq!(world.running().len(), 15);
    assert_eq!(times(&world)["shell/1"], 125);
}

#[test]
fn after_a_crash_the_controller_is_reset_first() {
    for is_limited in [false, true] {
        let world = computer(2, is_limited);
        let mut init = start_with(&world, archive(""));
        // Every end but the code 2 counts as a crash.
        for (crash, code) in [PANICKED, 0, 1, 3].into_iter().enumerate() {
            let before = world.running();
            end_driver(&world, &mut init, "usb/2", code);
            // Nobody else notices.
            assert_eq!(changed(&before, &world), ["usb/2"]);
            let all = programs_at(&world, 2);
            assert_eq!(all.len(), 2 * crash + 3);
            // The old driver, and the program that has reset the controller.
            assert_eq!(freed(&world), all[..all.len() - 1]);
        }
        let again = ", back, reset, back, serve".repeat(4);
        assert_eq!(story(&world, 2), format!("serve{again}"));
        assert_eq!(story(&world, 1), "serve");
        let runs = world.notes.borrow().usb_runs.clone();
        let words = ["usb", "number=2", "interrupt=130", "reset=yes"];
        assert_eq!(runs[2].words, words);
        assert_eq!(times(&world)["usb/2"], 10);
    }
}

#[test]
fn five_crashes_in_a_minute_are_too_many() {
    let (world, mut init) = start(2);
    for crash in 1..=5 {
        assert_eq!(drivers(&world), ["usb/1", "usb/2"], "{crash}");
        world.time.set(world.time.get() + 1_000);
        world.end_usb("usb/1", 1);
        init.step();
        world.check(&init);
    }
    assert_eq!(drivers(&world), ["usb/2"]);
    let line = "ERROR usb/1 crashes too often, and is not started again";
    assert_eq!(count(&world, line), 1);
    assert_eq!(world.running().len(), 19);

    // The same from the start on.
    let world = computer(2, false);
    let serve = Act::Exit(1);
    behave(&world, 1, Behaviour { serve, ..GOOD });
    let _init = start_with(&world, archive(""));
    assert_eq!(drivers(&world), ["usb/2"]);
    assert_eq!(count(&world, line), 1);
    assert_eq!(world.running().len(), 19);
}

/// "If the reset fails, `init` leaves this driver stopped until the computer restarts."
#[test]
fn a_failed_reset_is_the_last_one() {
    for is_limited in [false, true] {
        for reset in [
            Act::Exit(1),
            Act::Exit(2),
            Act::Exit(3),
            Act::Exit(PANICKED),
            Act::Run,
        ] {
            let world = computer(2, is_limited);
            let mut init = start_with(&world, archive(""));
            behave(&world, 1, Behaviour { reset, ..GOOD });
            let before = world.time.get();
            end_driver(&world, &mut init, "usb/1", 1);
            let waited = world.time.get() - before - 60_000;
            assert_eq!(waited, if reset == Act::Run { 10_000 } else { 0 });
            assert_eq!(drivers(&world), ["usb/2"]);
            assert_eq!(world.running().len(), 19);
            // It is off in the end.
            assert_eq!(story(&world, 1), "serve, back, reset, back");
            let ram = if is_limited {
                ""
            } else {
                ", and the RAM of its driver stays unused"
            };
            let line = format!(
                "ERROR the USB controller {} cannot be reset, so usb/1 is not started again{ram}",
                place(1)
            );
            assert_eq!(count(&world, &line), 1, "{}", world.notes.borrow().log);
            // An IOMMU has made the RAM free already, and the places are needed for the disk.
            let expected = if is_limited {
                programs_at(&world, 1)
            } else {
                vec![]
            };
            assert_eq!(freed(&world), expected);

            // Also a new `pci` changes nothing, and the other controller is as before.
            world.time.set(world.time.get() + 60_000);
            world.end("pci", PANICKED);
            init.step();
            world.check(&init);
            assert_eq!(drivers(&world), ["usb/2"]);
            assert_eq!(story(&world, 1), "serve, back, reset, back");
        }
    }
}

/// "If the driver has ended with the code 2, `init` calls `take_back`, leaves it stopped, and
/// writes that to the log."
#[test]
fn a_controller_that_cannot_be_used_is_left_alone() {
    let line = format!(
        "ERROR usb/1 cannot use the USB controller {}, and is not started again",
        place(1)
    );
    for is_limited in [false, true] {
        // At the start.
        let world = computer(2, is_limited);
        let serve = Act::Exit(2);
        behave(&world, 1, Behaviour { serve, ..GOOD });
        let mut init = start_with(&world, archive(""));
        assert_eq!(drivers(&world), ["usb/2"]);
        assert_eq!(story(&world, 1), "serve, back");
        // It has never switched it on, so its RAM is free without a reset.
        assert_eq!(freed(&world), programs_at(&world, 1));
        assert_eq!(count(&world, &line), 1);
        assert!(!world.notes.borrow().log.contains("too often"));
        init.step();
        assert_eq!(story(&world, 1), "serve, back");

        // After a crash and a reset that has worked.
        let world = computer(2, is_limited);
        let mut init = start_with(&world, archive(""));
        behave(&world, 1, Behaviour { serve, ..GOOD });
        end_driver(&world, &mut init, "usb/1", 1);
        assert_eq!(drivers(&world), ["usb/2"]);
        assert_eq!(story(&world, 1), "serve, back, reset, back, serve, back");
        assert_eq!(freed(&world), programs_at(&world, 1));
        assert_eq!(count(&world, &line), 1);
        assert_eq!(world.running().len(), 19);
    }
}

#[test]
fn the_code_2_does_not_count_as_a_crash() {
    let (world, mut init) = start(1);
    for _ in 0..4 {
        world.end_usb("usb/1", 1);
        react(&world, &mut init);
    }
    world.end_usb("usb/1", 2);
    react(&world, &mut init);
    assert_eq!(drivers(&world), [""; 0]);
    assert!(!world.notes.borrow().log.contains("too often"));
    assert_eq!(freed(&world), programs_at(&world, 1));
}

#[test]
fn if_pci_ends_all_drivers_are_stopped_and_the_disk_comes_first() {
    for is_limited in [false, true] {
        let world = computer(2, is_limited);
        let mut init = start_with(&world, archive(""));
        let before = world.running();
        world.time.set(60_000);
        world.end("pci", PANICKED);
        init.step();
        world.check(&init);
        assert_eq!(changed(&before, &world), ["disk", "pci", "usb/1", "usb/2"]);
        for number in [1, 2] {
            // Only the new `pci` can switch them off.
            assert_eq!(story(&world, number), "serve, back, reset, back, serve");
        }
        let after = world.running();
        assert!(after["disk"] < after["usb/1"] && after["usb/1"] < after["usb/2"]);
        let resets = world.notes.borrow().usb_runs[2].program;
        assert!(after["disk"] < resets);
        // Stopped programs have not crashed.
        assert!(!world.notes.borrow().log.contains("usb/1 has"));
        assert!(
            world
                .notes
                .borrow()
                .log
                .contains("usb/1 was stopped, because it needs pci")
        );
    }
}

/// "It starts `disk` again before everything else, also before `usb`."
#[test]
fn a_reset_gives_way_to_the_disk() {
    for other in ["disk", "pci"] {
        for is_limited in [false, true] {
            let world = computer(2, is_limited);
            let mut init = start_with(&world, archive(""));
            world.notes.borrow_mut().ends_at_usb_reset = Some(other);
            end_driver(&world, &mut init, "usb/1", 1);
            assert_eq!(drivers(&world), ["usb/1", "usb/2"]);
            // Nobody has waited for 10 seconds, and the reset was tried again.
            assert!(world.time.get() < 61_000, "{}", world.time.get());
            assert_eq!(
                story(&world, 1),
                "serve, back, reset, back, reset, back, serve"
            );
            let all = programs_at(&world, 1);
            assert_eq!(
                freed(&world).iter().filter(|one| all.contains(one)).count(),
                3
            );
            assert!(!world.notes.borrow().log.contains("cannot be reset"));
            assert!(!world.notes.borrow().log.contains("does not answer"));
            // The disk was there before the second reset.
            let disk = world.running()["disk"].get();
            assert!(all[1] < disk && disk < all[2], "{all:?} {disk}");
        }
    }
}

/// The reset has worked, but `init` hears at the same time that the disk is missing. Then the new
/// driver for USB comes after the disk too, and without a second reset.
#[test]
fn after_a_reset_the_disk_still_comes_first() {
    for is_limited in [false, true] {
        let world = computer(2, is_limited);
        let mut init = start_with(&world, archive(""));
        world.notes.borrow_mut().ends_with_usb_reset = Some("disk");
        end_driver(&world, &mut init, "usb/1", 1);
        assert_eq!(drivers(&world), ["usb/1", "usb/2"]);
        assert_eq!(story(&world, 1), "serve, back, reset, back, serve");
        let running = world.running();
        assert!(running["disk"] < running["usb/1"], "{running:?}");
    }
}

/// If the disk ends at the same time as a reset that has failed by itself, that one still counts.
#[test]
fn a_failed_reset_is_the_last_one_also_without_the_disk() {
    let (world, mut init) = start(2);
    let reset = Act::Exit(1);
    behave(&world, 1, Behaviour { reset, ..GOOD });
    world.notes.borrow_mut().ends_with_usb_reset = Some("disk");
    end_driver(&world, &mut init, "usb/1", 1);
    assert_eq!(drivers(&world), ["usb/2"]);
    assert_eq!(story(&world, 1), "serve, back, reset, back");
    assert!(world.running().contains_key("disk"));
}

/// "That stays so if `pci` ends at the same moment", but the next `pci` still switches it off.
#[test]
fn a_failed_reset_is_the_last_one_also_without_pci() {
    for is_limited in [false, true] {
        let world = computer(2, is_limited);
        let mut init = start_with(&world, archive(""));
        let reset = Act::Exit(1);
        behave(&world, 1, Behaviour { reset, ..GOOD });
        world.notes.borrow_mut().ends_with_usb_reset = Some("pci");
        end_driver(&world, &mut init, "usb/1", 1);
        assert_eq!(drivers(&world), ["usb/2"]);
        assert_eq!(story(&world, 1), "serve, back, reset, back");
        let log = world.notes.borrow().log.clone();
        assert_eq!(log.matches("cannot be reset").count(), 1, "{log}");
        behave(&world, 1, GOOD);
        for name in ["pci", "disk"] {
            world.time.set(world.time.get() + 60_000);
            world.end(name, PANICKED);
            init.step();
            world.check(&init);
            assert_eq!(drivers(&world), ["usb/2"]);
            assert_eq!(story(&world, 1), "serve, back, reset, back");
        }
    }

    // A reset that has worked is no end. It is tried again, because nobody has taken the controller
    // back.
    let (world, mut init) = start(2);
    world.notes.borrow_mut().ends_with_usb_reset = Some("pci");
    end_driver(&world, &mut init, "usb/1", 1);
    assert_eq!(drivers(&world), ["usb/1", "usb/2"]);
    assert!(!world.notes.borrow().log.contains("cannot be reset"));
}

/// Without a disk, there is nothing to wait for.
#[test]
fn a_reset_works_also_without_a_disk() {
    let world = computer(1, true);
    world.notes.borrow_mut().devices.retain(|one| *one != DISK);
    world.notes.borrow_mut().may_lack_disk = true;
    let mut init = start_with(&world, archive(""));
    end_driver(&world, &mut init, "usb/1", 1);
    assert_eq!(story(&world, 1), "serve, back, reset, back, serve");

    // If `pci` ends meanwhile, that is no failed reset.
    world.notes.borrow_mut().ends_at_usb_reset = Some("pci");
    end_driver(&world, &mut init, "usb/1", 1);
    assert_eq!(drivers(&world), ["usb/1"]);
    assert!(!world.notes.borrow().log.contains("cannot be reset"));
}

#[test]
fn the_others_do_not_end_with_a_server() {
    let (world, mut init) = start(2);
    for name in [
        "log", "clock", "stick", "keyboard", "files", "disk", "screen",
    ] {
        let before = drivers(&world);
        let numbers = [world.running()["usb/1"], world.running()["usb/2"]];
        world.time.set(world.time.get() + 60_000);
        world.end(name, PANICKED);
        init.step();
        world.check(&init);
        assert_eq!(drivers(&world), before);
        let after = [world.running()["usb/1"], world.running()["usb/2"]];
        assert_eq!(after, numbers, "{name}");
    }
}

/// Everything ends once, and the time is always enough.
#[test]
fn the_time_is_enough_for_all_after_each_end() {
    let (world, mut init) = start(8);
    let expected = times(&world);
    assert_eq!(expected.values().sum::<u64>(), 916);
    for name in expected.keys() {
        world.time.set(world.time.get() + 60_000);
        if name.starts_with("usb/") {
            world.end_usb(name, PANICKED);
        } else {
            world.end(name, PANICKED);
        }
        init.step();
        world.check(&init);
        assert_eq!(times(&world), expected, "{name}");
    }
}

#[test]
fn the_warning_comes_once_for_each_controller() {
    let world = computer(2, false);
    let mut init = start_with(&world, archive(""));
    end_driver(&world, &mut init, "usb/1", 1);
    for number in [1, 2] {
        let line = format!(
            "WARN the USB controller {} can write to all RAM, so trust its driver like the kernel",
            place(number)
        );
        assert_eq!(count(&world, &line), 1);
    }
}

/// `pci` refuses one of them. The others work, and the RAM of the driver that never ran is free.
#[test]
fn a_controller_that_nobody_can_get_is_given_up() {
    let world = computer(2, true);
    world.notes.borrow_mut().not_handed_over = vec![place(1)];
    let _init = start_with(&world, archive(""));
    assert_eq!(drivers(&world), ["usb/2"]);
    assert_eq!(world.running().len(), 19);
    let line = "ERROR usb/1 crashes too often, and is not started again";
    assert_eq!(count(&world, line), 1);
    // Five attempts, and none of them had the controller.
    assert_eq!(freed(&world).len(), 5);
    assert_eq!(story(&world, 1), "");
}

/// Whatever the root program refuses, all others start, and no RAM is free too early. One more
/// attempt is enough.
#[test]
fn one_refused_request_stops_nobody() {
    for refused in (2..75).step_by(2) {
        let world = computer(1, false);
        let mut init = start_with(&world, archive(""));
        world.time.set(60_000);
        world.end_usb("usb/1", PANICKED);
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
            programs::Request::NextGone
            | programs::Request::Wait { .. }
            | programs::Request::DeviceIsOff { .. },
        )) = refused_one
        {
            // These cannot fail for `init`.
            continue;
        }
        world.check(&init);
        let log = world.notes.borrow().log.clone();
        assert_eq!(
            world.running().len(),
            19,
            "{refused}: {refused_one:?}\n{log}"
        );
        let present = [world.running()["usb/1"], world.running()["disk"]];
        // Whoever had the device before is forgotten.
        let root = world.root.server();
        for (_, request) in root.requests() {
            if let Either::Second(programs::Request::GiveDevice { program, .. }) = request
                && let Some(number) = ProgramNumber::new(*program)
                && !present.contains(&number)
            {
                assert!(
                    !root.has_device(number),
                    "{refused}: {program}
{log}"
                );
            }
        }
    }
}
