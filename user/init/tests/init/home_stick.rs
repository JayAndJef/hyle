//! What the page says about `/home` on a USB stick, with a `stick-disk` on paper that does whatever
//! a test wants.

use protocol::usb_devices;

use super::nvme::{BOOT_DISK, BOOT_SETTING, DEAD, GOOD, OTHER, PARTITION, STUCK, nvme_at};
use super::stick::services;
use super::usb::{controller, count, drivers, limits, start_with};
use super::*;

const LOOKING: &str = "looking for /home on a USB stick";
const NOT_FOUND: &str = "no stick was found for /home, so files are in RAM and will be lost";
const TOO_LATE: &str = "ERROR stick-disk does not answer, and was stopped";

/// How long the real `stick-disk` runs at most until it has decided.
const LONGEST: u64 = 20_000;

/// What `stick-disk` does when all drivers for USB have offered what they have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// There is one stick with a partition for `/home`. It is used if this is the setting that
    /// `init` gives. Otherwise, the program ends with 2.
    Holds(String),
    /// It ends with this code.
    End(u64),
    /// It never says anything, and does not end either.
    Hang,
}

/// What `stick-disk` does.
#[derive(Clone, Debug)]
pub struct Behaviour {
    /// After how many thousandths of a second it offers `usb-disks`, if it ever does.
    pub offers_after: Option<u64>,
    /// How long it takes from the last driver until its decision.
    pub decides_after: u64,
    pub decision: Decision,
}

impl Default for Behaviour {
    /// There is no stick.
    fn default() -> Self {
        Self {
            offers_after: Some(0),
            decides_after: 1_000,
            decision: Decision::End(2),
        }
    }
}

/// One run of `stick-disk`.
#[derive(Clone)]
pub struct Run {
    pub words: Vec<String>,
    program: ProgramNumber,
    begun: u64,
    server: &'static dyn Reachable,
    has_offered: bool,
    /// Which drivers have asked it for orders, and when the last one did.
    drivers: Vec<ProgramNumber>,
    last_driver: u64,
    has_decided: bool,
}

/// Both services of `stick-disk`.
struct StickDiskOnPaper(DiskOnPaper);

impl Server for StickDiskOnPaper {
    type Request = Either<disk_service::Request, usb_devices::Request>;

    fn request(
        &mut self,
        request: Self::Request,
        _call: &mut Call<'_, Self::Request>,
    ) -> Result<Outcome<<Self::Request as TypedRequest>::Answer>, Error> {
        match request {
            Either::First(disk_service::Request::Describe) => Ok(Outcome::Answer(Either::First(
                disk_service::Answer::Describe {
                    version: disk_service::VERSION,
                },
            ))),
            Either::Second(usb_devices::Request::Describe) => Ok(Outcome::Answer(Either::Second(
                usb_devices::Answer::Describe {
                    version: usb_devices::VERSION,
                },
            ))),
            _ => Err(Error::NotAllowed),
        }
    }
}

impl World {
    /// Lets `stick-disk` run for the first time.
    pub fn run_stick_disk(&self, program: ProgramNumber) {
        let words = self.words("stick-disk").0;
        let server = Box::leak(Box::new(StandIn::new(StickDiskOnPaper(DiskOnPaper))));
        let run = Run {
            words,
            program,
            begun: self.time.get(),
            server,
            has_offered: false,
            drivers: Vec::new(),
            last_driver: 0,
            has_decided: false,
        };
        self.notes.borrow_mut().stick_runs.push(run);
    }

    /// Lets `stick-disk` do what it does at this moment, and ends whoever ends then.
    pub fn go_on_with_stick_disk(&self) {
        let now = self.time.get();
        let (mut run, behaviour) = {
            let notes = self.notes.borrow();
            let Some(run) = notes.stick_runs.last() else {
                return;
            };
            (run.clone(), notes.stick_disk.clone())
        };
        let begun = run.begun;
        let is_due = |(after, ..): &mut (u64, String, u64)| begun + *after <= now;
        let due: Vec<_> = {
            let mut notes = self.notes.borrow_mut();
            notes.ends_in_search.extract_if(.., is_due).collect()
        };
        for (_, name, code) in due {
            if !self.running().contains_key(&name) {
                // It has ended with somebody else.
            } else if name.starts_with("usb/") {
                self.end_usb(&name, code);
            } else {
                self.end(&name, code);
            }
        }
        if self.running().get("stick-disk") != Some(&run.program) || run.has_decided {
            return;
        }
        let number = run.program.get();
        let is_ready = behaviour
            .offers_after
            .is_some_and(|after| begun + after <= now);
        if is_ready && !run.has_offered {
            let name = Name::new("usb-disks").unwrap();
            self.network.add(number, name, run.server).unwrap();
            run.has_offered = true;
        }
        let expected = format!("drivers={}", run.drivers.len());
        let has_all = run.has_offered && run.words.contains(&expected);
        let is_time = has_all && run.last_driver + behaviour.decides_after <= now;
        let is_over = begun + LONGEST <= now;
        let mut end = None;
        if is_time || is_over {
            run.has_decided = true;
            match behaviour.decision {
                Decision::Hang => {}
                Decision::End(code) => end = Some(code),
                Decision::Holds(setting) if is_time && run.words.contains(&setting) => {
                    let name = Name::new("disk").unwrap();
                    self.network.add(number, name, run.server).unwrap();
                }
                Decision::Holds(_) => end = Some(2),
            }
        }
        *self.notes.borrow_mut().stick_runs.last_mut().unwrap() = run;
        if let Some(code) = end {
            self.end("stick-disk", code);
        }
    }

    /// A driver for USB connects to `usb-disks`. It does so only once, so that must be there.
    pub fn ask_stick_disk(&self, driver: ProgramNumber) {
        let links = Links::new(self.network.root(driver.get()));
        let link = links.get(Name::new("usb-disks").unwrap()).unwrap();
        link.ask(&usb_devices::Request::Describe).unwrap();
        let mut notes = self.notes.borrow_mut();
        let run = notes.stick_runs.last_mut().unwrap();
        run.drivers.push(driver);
        run.last_driver = self.time.get();
    }
}

/// A stick that holds the partition for which `init` looks after a start from a disk.
fn holds_home() -> Behaviour {
    holds(BOOT_SETTING)
}

fn holds(setting: &str) -> Behaviour {
    Behaviour {
        decision: Decision::Holds(setting.to_owned()),
        ..Behaviour::default()
    }
}

/// A computer that has started from a disk that is no virtio disk, with so many USB controllers.
fn computer(controllers: u16, stick_disk: Behaviour) -> World {
    let world = World::new(Some(screen()));
    world.root.server().set_boot_disk(BOOT_DISK);
    let mut notes = world.notes.borrow_mut();
    notes.devices = vec![BRIDGE];
    notes.devices.extend((1..=controllers).map(controller));
    notes.stick_disk = stick_disk;
    // Each test says which disk it expects.
    notes.may_lack_disk = true;
    drop(notes);
    world
}

/// Adds NVMe disks, behind the controllers.
fn add_disks(world: &World, disks: &[super::nvme::Behaviour]) {
    let mut notes = world.notes.borrow_mut();
    for (place, disk) in (0x1000..).step_by(0x100).zip(disks) {
        notes.devices.push(nvme_at(place));
        notes.nvme.insert(pci::Place(place), *disk);
    }
}

/// The setting `disk` of the present `files`.
fn has_disk(world: &World) -> bool {
    let words = world.words("files").0;
    let is_there = |word: &str| words.contains(&word.to_owned());
    assert_ne!(is_there("disk=yes"), is_there("disk=no"));
    is_there("disk=yes")
}

fn check_shells(world: &World) {
    let running = world.running();
    for number in 1..=4 {
        assert!(running.contains_key(&format!("shell/{number}")));
    }
}

fn check_found(world: &World) {
    check_shells(world);
    assert!(world.running().contains_key("stick-disk"));
    assert!(has_disk(world));
    assert_eq!(world.notes.borrow().stick_runs.len(), 1);
    assert_eq!(count(world, LOOKING), 1);
    assert_eq!(count(world, NOT_FOUND), 0);
}

fn check_not_found(world: &World) {
    check_shells(world);
    let running = world.running();
    for name in ["stick-disk", "nvme", "disk"] {
        assert!(!running.contains_key(name), "{name}");
    }
    assert!(!has_disk(world));
    assert_eq!(world.notes.borrow().stick_runs.len(), 1);
    assert_eq!(count(world, LOOKING), 1);
    assert_eq!(count(world, NOT_FOUND), 1);
    assert_eq!(count(world, "stick-disk crashes too often"), 0);
}

/// Whether the present driver has `disks=yes`, and may connect to `usb-disks`.
fn asks_first(world: &World, name: &str) -> bool {
    let has_word = world.words(name).0.contains(&"disks=yes".to_owned());
    let may = services(world, name).contains(&("usb-disks".to_owned(), false));
    assert_eq!(has_word, may, "{name}");
    has_word
}

/// The names of all programs, in the order in which they were started.
fn order(world: &World) -> Vec<String> {
    let requests = world.requests();
    let names = requests.iter().filter_map(|request| match request {
        programs::Request::SetName { name, .. } => Some(name.as_str().to_owned()),
        _ => None,
    });
    names.collect()
}

fn end_later(world: &World, init: &mut InitOnPaper, name: &str, code: u64) {
    world.time.set(world.time.get() + 60_000);
    if name.starts_with("usb/") {
        world.end_usb(name, code);
    } else {
        world.end(name, code);
    }
    init.step();
    world.clone().settle(1);
    init.step();
    world.check(init);
}

/// The example of `docs/spec/stick-disk.md`.
#[test]
fn a_stick_with_home_is_used() {
    let world = computer(2, holds_home());
    let _init = start_with(&world, archive(""));
    check_found(&world);
    // As long as the stick needs, and not longer.
    assert_eq!(world.time.get(), 1_000);
    assert_eq!(world.notes.borrow().log, format!("init: {LOOKING}\n"));
    assert_eq!(
        world.words("stick-disk").0,
        ["stick-disk", BOOT_SETTING, "drivers=2"]
    );
    let expected = [
        "log",
        "clock",
        "pci",
        "stick-disk",
        "stick",
        "usb/1",
        "usb/2",
        "files",
    ];
    assert_eq!(order(&world)[..8], expected);
    for (name, interrupt) in [("usb/1", 129), ("usb/2", 130)] {
        assert!(asks_first(&world, name));
        let number = format!("number={}", &name[4..]);
        let interrupt = format!("interrupt={interrupt}");
        assert_eq!(
            world.words(name).0,
            ["usb", &number, &interrupt, "disks=yes"]
        );
    }
}

/// The row of `stick-disk` in the table.
#[test]
fn it_gets_what_the_table_says() {
    let file = "disk.time = 50\ndisk.memory = 600\ndisk.interrupts = 130\ndisk.ports = 1-2\n\
                usb.priority = 53\nstick.priority = 54";
    for (file, time, memory, priority) in [("", 60, 800, 55), (file, 50, 600, 54)] {
        let world = computer(1, holds_home());
        let _init = start_with(&world, archive_with("", Some(file)));
        check_found(&world);
        let number = world.running()["stick-disk"];
        assert_eq!(times(&world)["stick-disk"], time);
        assert_eq!(limits(&world)["stick-disk"], memory);
        let mut last = None;
        for request in world.requests() {
            match request {
                programs::Request::Create { priority, .. } => last = Some(priority.get()),
                programs::Request::SetName { program, .. } if program == number.get() => break,
                _ => {}
            }
        }
        assert_eq!(last, Some(priority));
        let expected = [
            ("clock", false),
            ("disk", true),
            ("log", false),
            ("usb-disks", true),
        ];
        let expected = expected.map(|(name, is_offer)| (name.to_owned(), is_offer));
        assert_eq!(services(&world, "stick-disk"), expected);
        let root = world.root.server();
        assert_eq!(root.interrupts(number), []);
        assert_eq!(root.devices(number), []);
        assert_eq!(root.ports(number), None);
        assert!(!root.has_device(number));
    }
    // Everything that `init` can give away.
    let world = computer(1, holds_home());
    let _init = start_with(&world, archive(""));
    assert_eq!(times(&world).values().sum::<u64>(), 920);
    assert_eq!(times(&world)["shell/1"], 117);
}

/// "`disk.partition` in it names a partition". Then no virtio disk counts.
#[test]
fn a_named_partition_is_looked_for() {
    let partition = format!("partition={PARTITION}");
    let file = format!("disk.partition = {PARTITION}");
    for has_virtio in [false, true] {
        for knows_boot_disk in [false, true] {
            let world = computer(1, holds(&partition));
            if has_virtio {
                world.notes.borrow_mut().devices.insert(1, DISK);
            }
            if !knows_boot_disk {
                world.root.server().set_boot_disk([0; 2]);
            }
            let _init = start_with(&world, archive_with("", Some(&file)));
            check_found(&world);
            let words = ["stick-disk", &partition, "drivers=1"];
            assert_eq!(world.words("stick-disk").0, words);
        }
    }
}

/// Every condition of the page, each broken alone. The computer starts as fast as ever then, and
/// nobody even mentions a stick.
#[test]
fn without_a_reason_nobody_looks() {
    let check = |world: &World, archive: Archive<'static>, what: &str| {
        world.notes.borrow_mut().hangs = true;
        let before = world.time.get();
        let init = start_with(world, archive);
        let notes = world.notes.borrow();
        assert!(notes.stick_runs.is_empty(), "{what}");
        assert!(!notes.log.contains("USB stick"), "{what}: {}", notes.log);
        assert!(!notes.log.contains("stick-disk"), "{what}: {}", notes.log);
        drop(notes);
        for name in drivers(world) {
            assert!(!asks_first(world, &name), "{what}");
        }
        drop(init);
        world.time.get() - before
    };
    let good = || computer(1, holds_home());

    let world = good();
    world.notes.borrow_mut().devices.insert(1, DISK);
    assert_eq!(check(&world, archive(""), "a virtio disk"), 0);
    assert!(world.running().contains_key("disk"));

    let world = good();
    world.root.server().set_boot_disk([0; 2]);
    assert_eq!(check(&world, archive(""), "an unknown boot disk"), 0);

    let long = "\n".repeat(65_537);
    for file in ["disk.partition = 7", &long] {
        let world = good();
        assert_eq!(check(&world, archive_with("", Some(file)), "a bad file"), 0);
    }

    for controllers in [0, 1] {
        let world = computer(controllers, holds_home());
        let file = if controllers == 0 {
            ""
        } else {
            "usb.interrupts = none"
        };
        let archive = archive_with("", Some(file));
        assert_eq!(check(&world, archive, "no controller"), 0);
        assert_eq!(times(&world)["shell/1"], 125);
    }

    for missing in ["usb", "stick-disk"] {
        let world = good();
        assert_eq!(check(&world, archive(missing), missing), 0);
        assert!(!has_disk(&world));
        let is_running = world.running().contains_key("usb/1");
        assert_eq!(is_running, missing == "stick-disk");
    }

    let world = good();
    world.root.server().set_screen(None);
    assert_eq!(check(&world, archive(""), "no screen"), 0);
    assert!(!world.running().contains_key("usb/1"));

    let world = good();
    world.root.server().set_pci_area(None);
    assert_eq!(check(&world, archive(""), "no devices"), 0);

    for (disks, archive) in [
        (&[GOOD][..], archive("")),
        (&[OTHER, GOOD], archive("")),
        // Two that fit, and one that could be the right one.
        (&[GOOD, GOOD], archive("")),
        (&[DEAD], archive("")),
        (&[OTHER, DEAD], archive("")),
        // Nobody has asked them.
        (&[OTHER], archive("nvme")),
    ] {
        let world = good();
        add_disks(&world, disks);
        assert_eq!(check(&world, archive, "an NVMe disk"), 0, "{disks:?}");
    }
    let world = good();
    add_disks(&world, &[STUCK]);
    check(&world, archive(""), "an NVMe disk that hangs");
}

/// "Every one of them has ended with the code 2 after a look or a start".
#[test]
fn a_stick_comes_after_nvme_disks_that_do_not_fit() {
    let looked_at = super::nvme::Behaviour {
        serve: super::nvme::Act::Exit(2),
        ..GOOD
    };
    for disks in [&[OTHER][..], &[OTHER; 3], &[OTHER, looked_at]] {
        let world = computer(1, holds_home());
        add_disks(&world, disks);
        let _init = start_with(&world, archive(""));
        check_found(&world);
        assert_eq!(world.time.get(), 1_000);
        // Nobody is in the log for a disk that was not used in the end.
        assert!(!world.notes.borrow().log.contains("lost"));
    }
}

#[test]
fn whatever_the_code_is_there_is_no_stick() {
    for code in [0, 1, 2, 3, PANICKED] {
        let end = Behaviour {
            decision: Decision::End(code),
            ..Behaviour::default()
        };
        let world = computer(2, end);
        let mut init = start_with(&world, archive(""));
        check_not_found(&world);
        assert_eq!(
            count(&world, &format!("stick-disk has ended with {code}")),
            1
        );
        assert_eq!(world.time.get(), 1_000);
        // The drivers go on, and have not been started again.
        assert_eq!(world.notes.borrow().usb_runs.len(), 2);

        // Nobody looks again, whatever happens.
        world.notes.borrow_mut().stick_disk = holds_home();
        for name in ["usb/1", "pci", "files", "clock", "stick", "log"] {
            end_later(&world, &mut init, name, PANICKED);
            check_not_found(&world);
            for driver in drivers(&world) {
                let is_new = !["files", "clock", "stick", "log"].contains(&name);
                assert!(!(is_new && driver == "usb/1" && asks_first(&world, &driver)));
            }
        }
    }
    // It crashes at once, before it offers anything.
    let world = computer(1, holds_home());
    let broken = BTreeMap::from([("stick-disk".to_owned(), u32::MAX)]);
    world.notes.borrow_mut().broken = broken;
    let _init = start_with(&world, archive(""));
    assert!(world.notes.borrow().stick_runs.is_empty());
    assert_eq!(count(&world, NOT_FOUND), 1);
    assert_eq!(world.time.get(), 0);
    assert!(!asks_first(&world, "usb/1") && !has_disk(&world));
    check_shells(&world);
}

#[test]
fn a_late_answer_counts_for_25_seconds() {
    let late = |offers, decides| Behaviour {
        offers_after: Some(offers),
        decides_after: decides,
        ..holds_home()
    };
    for (offers, decides) in [
        (0, 0),
        (0, 19_990),
        (500, 10_000),
        (4_990, 9_000),
        (5_000, 0),
    ] {
        let world = computer(2, late(offers, decides));
        let _init = start_with(&world, archive(""));
        check_found(&world);
        assert_eq!(world.time.get(), offers + decides);
        assert!(!world.notes.borrow().log.contains("ERROR"));
    }
    // It begins too late, so the drivers do not hear of it.
    let world = computer(2, late(5_010, 0));
    let _init = start_with(&world, archive(""));
    check_not_found(&world);
    assert_eq!(world.time.get(), 5_000);
    assert_eq!(count(&world, TOO_LATE), 1);
    assert!(!asks_first(&world, "usb/1") && !asks_first(&world, "usb/2"));
    // Its own 20 seconds.
    let world = computer(2, late(0, 24_000));
    let _init = start_with(&world, archive(""));
    check_not_found(&world);
    assert_eq!(world.time.get(), 20_000);
}

#[test]
fn a_stick_disk_that_never_answers_is_stopped() {
    let hangs = Behaviour {
        decision: Decision::Hang,
        ..Behaviour::default()
    };
    // Without `usb-disks`, the drivers would never find it, so nobody starts them for it.
    let silent = Behaviour {
        offers_after: None,
        ..hangs.clone()
    };
    for (behaviour, time) in [(hangs, 35_000), (silent, 5_000)] {
        let is_silent = behaviour.offers_after.is_none();
        let world = computer(2, behaviour);
        let _init = start_with(&world, archive(""));
        check_not_found(&world);
        assert_eq!(count(&world, TOO_LATE), 1);
        assert_eq!(world.time.get(), time);
        assert_eq!(drivers(&world), ["usb/1", "usb/2"]);
        assert_eq!(asks_first(&world, "usb/2"), !is_silent);
    }
}

/// "What `init` does" if somebody ends before step 5, at different moments.
#[test]
fn somebody_ends_during_the_search() {
    for name in [
        "stick-disk",
        "pci",
        "usb/1",
        "usb/2",
        "clock",
        "log",
        "stick",
    ] {
        for after in [0, 10, 500, 990] {
            let world = computer(2, holds_home());
            let end = (after, name.to_owned(), PANICKED);
            world.notes.borrow_mut().ends_in_search = vec![end];
            let mut init = start_with(&world, archive(""));
            init.step();
            world.check(&init);
            assert!(world.notes.borrow().ends_in_search.is_empty());
            let line = format!("{name} has ended with {PANICKED}");
            // At the start, a driver does not run yet.
            let is_early = after == 0 && (name.starts_with("usb/") || name == "stick");
            assert_eq!(
                count(&world, &line),
                usize::from(!is_early),
                "{name} {after}"
            );
            if ["stick-disk", "pci"].contains(&name) {
                check_not_found(&world);
                assert!(world.time.get() <= after + 20);
            } else {
                // Here, `stick-disk` has heard everything from the driver before its end.
                check_found(&world);
                assert_eq!(world.time.get(), 1_000, "{name} {after}");
            }
            // Everybody else runs again, and no driver asks `stick-disk` a second time.
            assert_eq!(drivers(&world), ["usb/1", "usb/2"]);
            for driver in ["usb/1", "usb/2"] {
                let runs = world.notes.borrow().usb_runs.clone();
                let number = format!("number={}", &driver[4..]);
                let asks = runs.iter().filter(|run| {
                    run.words.contains(&number) && run.words.contains(&"disks=yes".to_owned())
                });
                assert!(asks.count() <= 1);
                let was_restarted = name == driver || name == "pci";
                if was_restarted && !is_early {
                    assert!(!asks_first(&world, driver), "{name} {after}");
                }
            }
        }
    }
}

/// The time does not begin again.
#[test]
fn servers_that_end_again_and_again_do_not_prolong_the_search() {
    let hangs = Behaviour {
        decision: Decision::Hang,
        ..Behaviour::default()
    };
    for names in [["log", "clock"], ["stick", "log"]] {
        let world = computer(1, hangs.clone());
        world.notes.borrow_mut().ends_in_search = (1..=8)
            .map(|step| {
                let name = names[usize::try_from(step % 2).unwrap()];
                (step * 3_000, name.to_owned(), PANICKED)
            })
            .collect();
        let _init = start_with(&world, archive(""));
        check_not_found(&world);
        assert_eq!(world.time.get(), 35_000);
        assert_eq!(count(&world, TOO_LATE), 1);
        // Each time, the program ran again long before the end of the search.
        for name in names {
            let line = format!("{name} has ended with {PANICKED}");
            assert_eq!(count(&world, &line), 4, "{name}");
        }
    }
}

/// When `files` was started for the first time.
fn files_began(world: &World) -> u64 {
    world.notes.borrow().files_began.unwrap()
}

/// "Only after step 5 does `init` reset the controller". The reset hangs here, for 10 seconds. It
/// holds up neither the search nor `files`, whatever the search has found, and no shell either.
#[test]
fn a_slow_reset_comes_after_the_search() {
    let decides = |after, decision: &Decision| Behaviour {
        decides_after: after,
        decision: decision.clone(),
        ..Behaviour::default()
    };
    let home = holds_home().decision;
    for (behaviour, ends, files) in [
        (decides(4_000, &home), "usb/1", 4_000),
        (decides(4_000, &Decision::End(2)), "usb/1", 4_000),
        (decides(0, &Decision::Hang), "usb/1", 35_000),
        // The drivers have ended with it.
        (decides(4_000, &home), "pci", 2_000),
    ] {
        let world = computer(2, behaviour.clone());
        super::usb::let_resets_hang(&world, 1);
        let end = (2_000, ends.to_owned(), PANICKED);
        world.notes.borrow_mut().ends_in_search = vec![end];
        let _init = start_with(&world, archive(""));
        let began = files_began(&world);
        assert!(
            (files..=files + 200).contains(&began),
            "{began} {behaviour:?}"
        );
        let is_found = ends != "pci" && behaviour.decision == home;
        if is_found {
            check_found(&world);
        } else {
            check_not_found(&world);
        }
        // Then comes the reset. It fails, so this driver stays stopped, and the other one runs.
        assert_eq!(world.time.get(), began + 10_000);
        assert_eq!(drivers(&world), ["usb/2"]);
        let order = order(&world);
        let last = |name: &str| order.iter().rposition(|one| one == name).unwrap();
        assert!(last("shell/4") < last("usb/1"), "{order:?}");
    }
}

/// The 35 seconds begin when the last driver does, and not when `init` begins to prepare it.
#[test]
fn the_time_counts_from_the_last_driver() {
    let hangs = Behaviour {
        decision: Decision::Hang,
        ..Behaviour::default()
    };
    let world = computer(3, hangs);
    world.notes.borrow_mut().hand_over_takes = 2_000;
    let _init = start_with(&world, archive(""));
    check_not_found(&world);
    assert_eq!(files_began(&world), 6_000 + 35_000);
}

/// `stick-disk` misses a driver that has never run, and gives up after 20 seconds.
#[test]
fn a_driver_that_cannot_be_started() {
    let world = computer(2, holds_home());
    let place = controller(2).place;
    world.notes.borrow_mut().not_handed_over = vec![place];
    let _init = start_with(&world, archive(""));
    check_not_found(&world);
    assert_eq!(world.time.get(), 20_000);
    assert_eq!(count(&world, "stick-disk has ended with 2"), 1);
    assert_eq!(drivers(&world), ["usb/1"]);
}

/// "`init` leaves it stopped", and "`files` goes on with `/bin` alone".
#[test]
fn if_stick_disk_ends_later_it_stays_stopped() {
    for code in [0, 2, 3, PANICKED] {
        let world = computer(1, holds_home());
        // Until then, `init` never asks without a disk.
        world.notes.borrow_mut().may_lack_disk = false;
        let mut init = start_with(&world, archive(""));
        check_found(&world);
        let mut before = world.running();
        world.notes.borrow_mut().may_lack_disk = true;
        end_later(&world, &mut init, "stick-disk", code);
        before.remove("stick-disk");
        // Also `files` and the drivers.
        assert_eq!(world.running(), before, "{code}");
        let line = "ERROR somebody could have changed the stick with /home, so stick-disk is not \
                    started again";
        assert_eq!(count(&world, line), 1);
        for name in ["shell/1", "files", "usb/1", "pci"] {
            end_later(&world, &mut init, name, PANICKED);
            assert!(world.running().keys().eq(before.keys()), "{name}");
        }
        assert!(!has_disk(&world));
        assert_eq!(world.notes.borrow().stick_runs.len(), 1);
    }
}

/// `files` looks for its file system only once, so it must start again without the stick.
#[test]
fn stick_disk_ends_while_files_looks() {
    let world = computer(1, holds_home());
    world.notes.borrow_mut().ends_early = 1;
    let _init = start_with(&world, archive(""));
    check_shells(&world);
    assert!(!has_disk(&world));
    assert!(!world.running().contains_key("stick-disk"));
    assert_eq!(
        count(&world, "files was stopped, because it needs stick-disk"),
        1
    );
    assert_eq!(
        order(&world).iter().filter(|name| *name == "files").count(),
        2
    );
}

/// Without `pci`, all drivers are gone, and the stick with them. But `stick-disk` still answers.
#[test]
fn the_end_of_others_does_not_end_stick_disk() {
    let world = computer(2, holds_home());
    let mut init = start_with(&world, archive(""));
    let before = world.running()["stick-disk"];
    for name in ["pci", "usb/1", "stick", "clock", "log", "files", "keyboard"] {
        end_later(&world, &mut init, name, PANICKED);
        check_found(&world);
        assert_eq!(world.running()["stick-disk"], before, "{name}");
    }
    for driver in ["usb/1", "usb/2"] {
        assert!(!asks_first(&world, driver));
    }
    // Also if `pci` never comes back.
    for _ in 0..5 {
        world.end("pci", PANICKED);
        init.step();
        world.check(&init);
    }
    assert!(!world.running().contains_key("pci"));
    check_found(&world);
}

/// If `files` cannot live with what is on the stick, there is still a shell.
#[test]
fn a_damaged_stick_does_not_stop_the_shells() {
    let world = computer(1, holds_home());
    world.notes.borrow_mut().crashes_at_settings = true;
    let _init = start_with(&world, archive(""));
    check_shells(&world);
    assert!(!has_disk(&world));
    let line = "ERROR the disk makes files crash, so files are in RAM and will be lost";
    assert_eq!(count(&world, line), 1);
}

/// `init` asks `pci` for the controllers before it looks.
#[test]
fn pci_ends_or_refuses_before_the_search() {
    let next = pci::Place(controller(1).place.0 + 1);
    for (times, ends) in [(4, false), (u32::MAX, false), (1, true)] {
        let world = computer(1, holds_home());
        {
            let mut notes = world.notes.borrow_mut();
            notes.refused_questions = Some((next, times));
            // The search for other disks asks the same first.
            notes.answered_questions = 1;
            notes.ends_when_asked = ends;
        }
        let _init = start_with(&world, archive(""));
        if times == 4 {
            check_found(&world);
            continue;
        }
        check_shells(&world);
        assert!(!has_disk(&world));
        assert!(world.notes.borrow().stick_runs.is_empty());
        assert_eq!(count(&world, NOT_FOUND), usize::from(ends));
        assert_eq!(drivers(&world).len(), usize::from(ends));
    }
}

/// Whatever the root program refuses, there is a shell in the end, and nothing is left of a program
/// that could not be prepared.
#[test]
fn nothing_is_left_if_something_is_refused() {
    let world = computer(1, holds_home());
    let mut init = world.init(archive(""));
    let first = world.root.server().requests().len();
    init.step();
    let last = world.root.server().requests().len() - first;
    // The rest is the same as without a stick, and each pause only asks the same again.
    for refused in (0..200).chain(last.saturating_sub(200)..last) {
        let world = computer(1, holds_home());
        let mut init = world.init(archive(""));
        let mut root = world.root.server();
        root.refuse_program_after(ProgramNumber::INIT, refused, Error::OutOfMemory);
        drop(root);
        for _ in 0..3 {
            init.step();
        }
        world.check(&init);
        check_shells(&world);
        assert_eq!(drivers(&world), ["usb/1"], "{refused}");
        let is_there = world.running().contains_key("stick-disk");
        assert_eq!(has_disk(&world), is_there, "{refused}");
        let running = if is_there { 19 } else { 18 };
        assert_eq!(world.running().len(), running, "{refused}");
        assert_eq!(world.root.server().created(), running, "{refused}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(60))]

    /// Whoever ends during the search, and whatever `stick-disk` does: there are shells soon,
    /// `files` has the disk only if it is there, and nobody looks twice.
    #[test]
    fn every_search_ends(
        controllers in 1..4_u16,
        offers in 0..3_000_u64,
        decides in 0..30_000_u64,
        kind in 0..4_u64,
        ends in prop::collection::vec((0..35_000_u64, 0..7_usize, 0..4_u64), 0..6),
    ) {
        let behaviour = Behaviour {
            offers_after: Some(offers),
            decides_after: decides,
            decision: match kind {
                0 => Decision::Hang,
                1 => Decision::End(decides % 4),
                _ => Decision::Holds(BOOT_SETTING.to_owned()),
            },
        };
        let world = computer(controllers, behaviour);
        let names = ["stick-disk", "pci", "usb/1", "usb/2", "clock", "log", "stick"];
        world.notes.borrow_mut().ends_in_search = ends
            .into_iter()
            .map(|(after, name, code)| (after, names[name].to_owned(), code))
            .collect();
        let mut init = start_with(&world, archive(""));
        // Later ends would be another test.
        world.notes.borrow_mut().ends_in_search.clear();
        init.step();
        world.check(&init);
        check_shells(&world);
        prop_assert_eq!(world.notes.borrow().stick_runs.len(), 1);
        prop_assert!(world.time.get() <= 3_000 + 35_000);
        let is_there = world.running().contains_key("stick-disk");
        prop_assert_eq!(has_disk(&world), is_there);
        prop_assert_eq!(count(&world, NOT_FOUND), usize::from(!is_there));
        let runs = world.notes.borrow().usb_runs.clone();
        let asks = runs.iter().filter(|run| run.words.contains(&"disks=yes".to_owned()));
        prop_assert!(asks.count() <= usize::from(controllers));
    }
}
