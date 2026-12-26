//! What the page says about NVMe disks, with a driver on paper that does whatever a test wants.

use std::collections::BTreeSet;

use partitions::Id;

use super::*;

/// The number of the boot disk on the page, with its bytes in the order of the GPT.
const BOOT_DISK: [u64; 2] = [0x4000_0000_5d1c_0a2e, 0x80];

/// What stands for it on the start page.
const BOOT_SETTING: &str = "boot-disk=5d1c0a2e-0000-4000-8000-000000000000";

const PARTITION: &str = "1b4e28ba-2fa1-41d2-883f-0016d3cca427";

/// What a driver does as soon as it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// It ends with this code.
    Exit(u64),
    /// It does nothing, for ever.
    Hang,
    /// It offers its service.
    Serve,
}

/// What `nvme` does at one disk.
#[derive(Clone, Copy, Debug)]
pub struct Behaviour {
    /// With `look=yes`.
    pub look: Act,
    /// Without a setting for something else.
    pub serve: Act,
    /// With `reset=yes`.
    pub reset: Act,
}

/// A disk with the partition that is meant.
const GOOD: Behaviour = Behaviour {
    look: Act::Exit(0),
    serve: Act::Serve,
    reset: Act::Exit(0),
};

/// A disk of another system.
const OTHER: Behaviour = Behaviour {
    look: Act::Exit(2),
    serve: Act::Exit(2),
    reset: Act::Exit(0),
};

/// A disk that never answers. The driver notices that.
const DEAD: Behaviour = Behaviour {
    look: Act::Exit(1),
    serve: Act::Exit(1),
    reset: Act::Exit(1),
};

/// A disk at which every driver hangs.
const STUCK: Behaviour = Behaviour {
    look: Act::Hang,
    serve: Act::Hang,
    reset: Act::Hang,
};

/// One run of the driver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub place: pci::Place,
    pub words: Vec<String>,
    pub program: ProgramNumber,
    pub act: Act,
}

impl Run {
    fn has(&self, word: &str) -> bool {
        self.words.iter().any(|one| one == word)
    }

    /// In one word what it was for.
    fn kind(&self) -> &'static str {
        if self.has("reset=yes") {
            "reset"
        } else if self.has("look=yes") {
            "look"
        } else {
            "serve"
        }
    }
}

impl World {
    /// Lets `nvme` run for the first time. Returns whether it serves.
    pub fn run_nvme(&self, program: ProgramNumber) -> bool {
        let words = self.words("nvme").0;
        let mut notes = self.notes.borrow_mut();
        assert_eq!(notes.driver, Some(program), "it does not have the disk");
        let place = notes.orders.iter().rev().find_map(|order| match order {
            pci::Request::HandOver { place, .. } => Some(*place),
            _ => None,
        });
        let place = place.unwrap();
        let behaviour = notes.nvme[&place];
        let mut run = Run {
            place,
            words,
            program,
            act: Act::Hang,
        };
        run.act = match run.kind() {
            "reset" => behaviour.reset,
            "look" => behaviour.look,
            _ => behaviour.serve,
        };
        let act = run.act;
        let ends_pci = notes.pci_ends_at_run == Some(notes.runs.len())
            || notes.pci_ends_at_disk == Some(place) && run.kind() != "reset";
        notes.runs.push(run);
        drop(notes);
        if ends_pci {
            self.end("pci", PANICKED);
        }
        match act {
            Act::Exit(code) => self.end("nvme", code),
            Act::Hang => {}
            Act::Serve => return true,
        }
        false
    }

    /// What each run was for, and at which disk.
    fn story(&self) -> Vec<(&'static str, u16)> {
        let notes = self.notes.borrow();
        let runs = notes.runs.iter();
        runs.map(|run| (run.kind(), run.place.0)).collect()
    }

    fn logs(&self, text: &str) -> bool {
        self.notes.borrow().log.contains(text)
    }

    /// The programs for which `init` has said that the device is off.
    fn freed(&self) -> BTreeSet<u64> {
        let requests = self.requests();
        let programs = requests.iter().filter_map(|request| match request {
            programs::Request::DeviceIsOff { program } => Some(*program),
            _ => None,
        });
        programs.collect()
    }

    /// Checks that no RAM is used again too early, and none kept without a reason. The disk can
    /// write into it until it is reset, unless something limits it.
    fn check_ram(&self, is_limited: bool) {
        let freed = self.freed();
        let runs = self.notes.borrow().runs.clone();
        let running = self.running();
        for (index, run) in runs.iter().enumerate() {
            if running.get("nvme") == Some(&run.program) {
                assert!(!freed.contains(&run.program.get()), "{run:?}");
                continue;
            }
            let has_reset = |run: &Run| match run.act {
                Act::Exit(0) => run.kind() != "serve",
                Act::Exit(2) => run.kind() != "reset",
                _ => false,
            };
            // Itself, or the reset right after it.
            let next = runs.get(index + 1).filter(|next| {
                run.kind() != "reset" && next.kind() == "reset" && next.place == run.place
            });
            let is_off = is_limited || has_reset(run) || next.is_some_and(has_reset);
            let is_free = freed.contains(&run.program.get());
            assert_eq!(is_free, is_off, "{run:?} in {runs:?}");
        }
    }
}

fn nvme_at(place: u16) -> pci::Device {
    pci::Device {
        place: pci::Place(place),
        maker: 0x144d,
        model: 0xa808,
        class: 0x01_0802,
    }
}

/// A computer that has started from a disk, with these NVMe disks at the places 0x100, 0x200 and
/// so on.
fn computer(disks: &[Behaviour]) -> World {
    let world = World::new(Some(screen()));
    world.root.server().set_boot_disk(BOOT_DISK);
    let mut notes = world.notes.borrow_mut();
    notes.devices = vec![BRIDGE];
    for (place, disk) in (1..).map(|number| number * 0x100).zip(disks) {
        notes.devices.push(nvme_at(place));
        notes.nvme.insert(pci::Place(place), *disk);
    }
    drop(notes);
    world
}

/// Starts `init` there. Whether a disk is used is up to the test.
fn start(world: &World, archive: Archive<'static>) -> InitOnPaper {
    let mut init = world.init(archive);
    init.step();
    world.check(&init);
    init
}

/// Checks that this disk is used, or none, and that everything else runs in any case.
fn check_used(world: &World, place: Option<u16>) {
    let running = world.running();
    assert_eq!(running.contains_key("nvme"), place.is_some());
    assert!(!running.contains_key("disk"));
    let count = if place.is_some() { 17 } else { 16 };
    assert_eq!(running.len(), count, "{running:?}");
    for shell in ["shell/1", "shell/2", "shell/3", "shell/4"] {
        assert!(running.contains_key(shell));
    }
    let expected = if place.is_some() {
        "disk=yes"
    } else {
        "disk=no"
    };
    assert_eq!(world.words("files").0[2], expected);
    if let Some(place) = place {
        let runs = &world.notes.borrow().runs;
        let last = runs.last().unwrap();
        assert_eq!((last.kind(), last.place.0), ("serve", place));
    }
    let has_line = world.logs("so files are in RAM and will be lost\n");
    assert_eq!(has_line, place.is_none());
}

/// Starts a computer with these disks, of which this one must be used.
fn started_on(disks: &[Behaviour], place: Option<u16>) -> (World, InitOnPaper) {
    let world = computer(disks);
    world.notes.borrow_mut().may_lack_disk = place.is_none();
    let init = start(&world, archive(""));
    check_used(&world, place);
    world.check_ram(true);
    (world, init)
}

#[test]
fn a_single_disk_serves_at_once() {
    let (world, _init) = started_on(&[GOOD], Some(0x100));
    assert_eq!(world.story(), [("serve", 0x100)]);
    let words = world.words("nvme").0;
    // `limited` is only for virtio disks.
    assert_eq!(words, ["nvme", "interrupt=128", BOOT_SETTING]);
    assert_eq!(world.notes.borrow().log, "");
    let running = world.running();
    let root = world.root.server();
    assert!(root.has_device(running["nvme"]));
    let interrupts = root.interrupts(running["nvme"]);
    assert_eq!(
        interrupts.iter().map(|one| one.get()).collect::<Vec<_>>(),
        [128]
    );
    assert_eq!(root.time(running["nvme"]).map(|time| time.get()), Some(60));
}

/// The settings that begin with `disk.` count for both drivers.
#[test]
fn it_has_the_settings_of_the_disk() {
    let world = computer(&[GOOD]);
    let file = format!("disk.interrupts = 130\ndisk.time = 50\ndisk.partition = {PARTITION}");
    let _init = start(&world, archive_with("", Some(&file)));
    check_used(&world, Some(0x100));
    let partition = format!("partition={PARTITION}");
    let words = world.words("nvme").0;
    // Not `boot-disk` too, because only one of them can count.
    assert_eq!(words, ["nvme", "interrupt=130", &partition]);
}

#[test]
fn a_named_partition_comes_before_a_virtio_disk() {
    let world = computer(&[OTHER, GOOD]);
    world.notes.borrow_mut().devices.insert(0, DISK);
    let file = format!("disk.partition = {PARTITION}");
    let _init = start(&world, archive_with("", Some(&file)));
    check_used(&world, Some(0x200));

    // Without the setting, the virtio disk is used, and nobody looks at the others.
    let world = computer(&[OTHER, GOOD]);
    world.notes.borrow_mut().devices.push(pci::Device {
        place: pci::Place(0x300),
        ..DISK
    });
    let _init = start(&world, archive(""));
    assert!(world.running().contains_key("disk"));
    assert_eq!(
        world.words("disk").0,
        ["disk", "interrupt=128", "limited=yes"]
    );
    assert_eq!(world.story(), []);
}

/// Otherwise, a typing mistake would lead to a disk that the user has not chosen.
#[test]
fn with_a_mistake_in_the_setting_no_disk_is_used() {
    let other = "1b4e28ba-2fa1-41d2-883f-0016d3cca428";
    for (file, mistake) in [
        (
            "disk.partition = 1b4e28ba".to_owned(),
            "line 1: wrong value",
        ),
        ("disk.partition 7".to_owned(), "line 1: this is no setting"),
        (
            format!("disk.partition = {PARTITION}\ndisk.partition = {other}"),
            "line 2: an earlier line names another partition",
        ),
    ] {
        let world = computer(&[GOOD]);
        world.notes.borrow_mut().devices.push(pci::Device {
            place: pci::Place(0x300),
            ..DISK
        });
        world.notes.borrow_mut().may_lack_disk = true;
        let _init = start(&world, archive_with("", Some(&file)));
        check_used(&world, None);
        assert_eq!(world.story(), []);
        assert!(world.logs(&format!("init: system.conf, {mistake}\n")));
        assert!(world.logs("init: disk.partition is wrong, so files are"));
    }
}

#[test]
fn without_the_number_of_the_boot_disk_no_nvme_disk_is_used() {
    let world = computer(&[GOOD]);
    world.root.server().set_boot_disk([0; 2]);
    world.notes.borrow_mut().may_lack_disk = true;
    let _init = start(&world, archive(""));
    check_used(&world, None);
    assert_eq!(world.story(), []);
    assert!(world.logs("nobody knows from which disk Hyle has started, so files are"));
}

/// Nobody knows whether it names a partition.
#[test]
fn without_a_readable_system_conf_no_nvme_disk_is_used() {
    let file = "\n".repeat(65_537);
    let world = computer(&[GOOD]);
    world.notes.borrow_mut().may_lack_disk = true;
    let _init = start(&world, archive_with("", Some(&file)));
    check_used(&world, None);
    assert_eq!(world.story(), []);
    assert!(world.logs("system.conf could name a partition, but cannot be read, so files are"));

    let world = computer(&[GOOD]);
    world.notes.borrow_mut().devices.push(pci::Device {
        place: pci::Place(0x300),
        ..DISK
    });
    let _init = start(&world, archive_with("", Some(&file)));
    assert!(world.running().contains_key("disk"));
}

#[test]
fn an_archive_without_the_driver_is_as_if_there_were_no_disk() {
    let world = computer(&[GOOD, GOOD]);
    world.notes.borrow_mut().may_lack_disk = true;
    let _init = start(&world, archive("nvme"));
    check_used(&world, None);
    assert!(world.logs("the archive has no driver for NVMe disks, so files are"));
    assert!(!world.logs("ERROR"));
}

#[test]
fn of_several_disks_the_only_one_that_fits_is_used() {
    let (world, _init) = started_on(&[OTHER, GOOD, OTHER], Some(0x200));
    let story = [
        ("look", 0x100),
        ("look", 0x200),
        ("look", 0x300),
        ("serve", 0x200),
    ];
    assert_eq!(world.story(), story);
    let runs = world.notes.borrow().runs.clone();
    let words = ["nvme", "interrupt=128", BOOT_SETTING, "look=yes"];
    assert_eq!(runs[0].words, words);
    assert!(!world.logs("ERROR"));
}

#[test]
fn a_disk_and_its_copy_are_not_used() {
    let (world, _init) = started_on(&[GOOD, OTHER, GOOD], None);
    // Nothing has served, so nothing was written.
    let story = [("look", 0x100), ("look", 0x200), ("look", 0x300)];
    assert_eq!(world.story(), story);
    assert!(world.logs("several NVMe disks have the partition for Hyle, so files are"));
}

#[test]
fn disks_of_others_keep_nobody_from_starting() {
    for others in [OTHER, DEAD, STUCK] {
        for count in 1..=3 {
            let (world, mut init) = started_on(&vec![others; count], None);
            let reason = if others.look == OTHER.look {
                "no NVMe disk has a partition that Hyle can use, so files are"
            } else {
                "nobody knows what is on one of the NVMe disks, so files are"
            };
            assert!(world.logs(reason));
            // At most 30 seconds for each run, and nothing twice.
            let limit = 60_000 * u64::try_from(count).unwrap();
            assert!(world.time.get() <= limit, "{}", world.time.get());
            // These ends are no crashes, and nobody tries again later.
            assert!(!world.logs("crashes too often"));
            let story = world.story();
            for _ in 0..3 {
                init.step();
            }
            world.end("pci", PANICKED);
            init.step();
            world.check(&init);
            assert_eq!(world.story(), story);
            assert_eq!(world.running().len(), 16);
        }
        // One that cannot be read could be the original, and the right one its backup.
        let is_known = others.look == OTHER.look;
        started_on(&[others, GOOD], is_known.then_some(0x200));
        started_on(&[GOOD, others], is_known.then_some(0x100));
    }
}

/// The table about each end, for a disk that nothing limits.
#[test]
fn after_each_end_the_ram_is_free_at_the_right_time() {
    let acts = [
        Act::Exit(0),
        Act::Exit(1),
        Act::Exit(2),
        Act::Exit(3),
        Act::Exit(PANICKED),
        Act::Hang,
    ];
    // `search.rs` has all combinations. A computer takes much memory, so these are fewer.
    for (number, act) in acts.into_iter().enumerate() {
        for reset in [Act::Exit(0), Act::Exit(1), Act::Hang] {
            for is_limited in [false, true] {
                let count = 1 + (number + usize::from(is_limited)) % 2;
                let is_used = act == Act::Exit(0) && count > 1;
                let disk = Behaviour {
                    look: act,
                    serve: if is_used { Act::Serve } else { act },
                    reset,
                };
                let world = computer(&[disk, OTHER][..count]);
                world.root.server().limit_devices(is_limited);
                world.notes.borrow_mut().may_lack_disk = !is_used;
                let _init = start(&world, archive(""));
                check_used(&world, is_used.then_some(0x100));
                world.check_ram(is_limited);
                // The reset comes after every end but two, and only once.
                let story = world.story();
                let resets = story.iter().filter(|(kind, _)| *kind == "reset").count();
                let has_reset = act == Act::Exit(2) || is_used;
                assert_eq!(resets, usize::from(!has_reset), "{act:?} {story:?}");
                let warnings = world.notes.borrow().log.matches("WARN").count();
                assert_eq!(warnings, usize::from(!is_limited));
            }
        }
    }
}

/// Each time, `pci` hears `take_back` between two drivers.
#[test]
fn the_disk_is_taken_back_after_each_driver() {
    let (world, _init) = started_on(&[DEAD, OTHER, GOOD], None);
    let orders = world.notes.borrow().orders.clone();
    let orders = orders.iter().map(|order| match order {
        pci::Request::HandOver { place, .. } => ("give", place.0),
        pci::Request::TakeBack { place } => ("take", place.0),
        _ => panic!("{order:?}"),
    });
    let expected = [
        ("give", 0x100),
        ("take", 0x100),
        ("give", 0x100),
        ("take", 0x100),
        ("give", 0x200),
        ("take", 0x200),
        ("give", 0x300),
        ("take", 0x300),
    ];
    assert_eq!(orders.collect::<Vec<_>>(), expected);
}

#[test]
fn with_a_disk_that_cannot_be_given_away_none_is_used() {
    // `pci` refuses it.
    for (disks, refused) in [
        (&[GOOD, GOOD][..], 0x100),
        (&[OTHER, GOOD], 0x100),
        (&[GOOD, OTHER], 0x200),
        (&[GOOD], 0x100),
    ] {
        let world = computer(disks);
        let place = pci::Place(refused);
        world.notes.borrow_mut().not_handed_over.push(place);
        world.notes.borrow_mut().may_lack_disk = true;
        let _init = start(&world, archive(""));
        check_used(&world, None);
        world.check_ram(true);
        // The disk has never known its driver, so that one's RAM is free.
        let given = world
            .requests()
            .iter()
            .filter(|request| matches!(request, programs::Request::GiveDevice { .. }))
            .count();
        assert_eq!(world.freed().len(), given);
        assert!(world.story().iter().all(|(_, place)| *place != refused));
        assert!(!world.logs("crashes too often"));
    }
}

/// The root program refuses one request at any moment. Then no disk is used, or all is as
/// always. Nothing keeps the shells from starting.
#[test]
fn whatever_the_root_program_refuses_the_shells_start() {
    // Which requests give a driver its disk? The ones around them concern it too. Tests without an
    // NVMe disk refuse all others, and each computer here takes much memory.
    let world = computer(&[OTHER, GOOD]);
    let mut init = world.init(archive(""));
    let given = |world: &World| {
        let root = world.root.server();
        let requests = root.requests().iter();
        let own = requests.filter(|(client, _)| *client == ProgramNumber::INIT);
        let is_gift = |request: &Either<_, programs::Request>| {
            matches!(
                request,
                Either::Second(programs::Request::GiveDevice { .. })
            )
        };
        own.map(|(_, request)| is_gift(request)).collect::<Vec<_>>()
    };
    let first = given(&world).len();
    init.step();
    let requests = given(&world).split_off(first);
    let start_of = requests.iter().position(|is_gift| *is_gift).unwrap() - 25;
    let end = requests.iter().rposition(|is_gift| *is_gift).unwrap() + 25;
    let mut without = 0;
    for refused in start_of..end {
        let world = computer(&[OTHER, GOOD]);
        world.notes.borrow_mut().may_lack_disk = true;
        let mut init = world.init(archive(""));
        let mut root = world.root.server();
        root.refuse_program_after(ProgramNumber::INIT, refused, Error::OutOfMemory);
        drop(root);
        init.step();
        world.check(&init);
        let running = world.running();
        assert!(running.contains_key("shell/4"), "{refused}");
        assert!(running.len() >= 16, "{refused}");
        let number = u64::try_from(running.len()).unwrap();
        assert_eq!(world.root.server().created() as u64, number, "{refused}");
        without += usize::from(!running.contains_key("nvme"));
    }
    // After the decision, everything is tried again.
    let all = end - start_of;
    assert!(without > 0 && without < all, "{without} of {all}");
}

/// `pci` ends while a driver runs, at any point of the search.
#[test]
fn after_the_end_of_pci_the_search_begins_again() {
    for (disks, used) in [
        (&[OTHER, DEAD, GOOD][..], None),
        (&[GOOD, OTHER], Some(0x100)),
        (&[STUCK, OTHER], None),
        (&[GOOD], Some(0x100)),
        (&[DEAD], None),
    ] {
        let world = computer(disks);
        world.notes.borrow_mut().may_lack_disk = true;
        let _init = start(&world, archive(""));
        let whole = world.story();
        for ends_at in 0..whole.len() {
            // A computer takes much memory, so not both each time.
            for is_limited in [(ends_at + whole.len()).is_multiple_of(2)] {
                let world = computer(disks);
                world.root.server().limit_devices(is_limited);
                world.notes.borrow_mut().may_lack_disk = true;
                world.notes.borrow_mut().pci_ends_at_run = Some(ends_at);
                let mut init = start(&world, archive(""));
                assert!(world.logs("init: pci has ended with 357\n"));
                check_used(&world, used);
                // The new `pci` first helps to reset the disk at which it was.
                let reset = [("reset", whole[ends_at].1)];
                let expected = [&whole[..=ends_at], &reset, &whole].concat();
                assert_eq!(world.story(), expected, "{ends_at}");
                assert!(!world.logs("nvme crashes too often"));
                // Before that, it switches the disk off.
                let orders = world.notes.borrow().orders.clone();
                let resetter = world.notes.borrow().runs[ends_at + 1].clone();
                let place = resetter.place;
                let program = resetter.program;
                let give = pci::Request::HandOver { place, program };
                let at = orders.iter().position(|order| *order == give).unwrap();
                assert_eq!(orders[at - 1], pci::Request::TakeBack { place });
                // Every disk but a dead one was reset since, so all RAM is free.
                let runs = world.notes.borrow().runs.clone();
                let freed = world.freed();
                for run in &runs {
                    let disk = world.notes.borrow().nvme[&run.place];
                    let is_running = world.running().get("nvme") == Some(&run.program);
                    let is_free = !is_running && (disk.reset == Act::Exit(0) || is_limited);
                    assert_eq!(freed.contains(&run.program.get()), is_free, "{run:?}");
                }
                let time = world.time.get();
                init.step();
                assert_eq!(world.time.get(), time);
            }
        }
    }
}

/// Each search takes a minute, so there are never five crashes of `pci` within a minute.
#[test]
fn a_pci_that_always_ends_does_not_hold_up_the_shells() {
    let world = computer(&[STUCK, GOOD]);
    world.notes.borrow_mut().may_lack_disk = true;
    world.notes.borrow_mut().pci_ends_at_disk = Some(pci::Place(0x200));
    let _init = start(&world, archive(""));
    assert_eq!(world.running().len(), 16);
    assert!(world.logs("ERROR pci ends again and again, so files are in RAM and will be lost\n"));
    assert!(world.time.get() <= 6 * 61_000);
    // Six searches with 3 runs each, and a reset between them.
    assert_eq!(world.story().len(), 18 + 5);

    // Without the first disk, `init` leaves `pci` stopped, and with it the driver.
    let world = computer(&[GOOD, OTHER]);
    world.notes.borrow_mut().may_lack_disk = true;
    world.notes.borrow_mut().pci_ends_at_disk = Some(pci::Place(0x200));
    let _init = start(&world, archive(""));
    assert_eq!(world.running().len(), 15);
    assert!(world.logs("ERROR pci crashes too often, and is not started again\n"));
}

/// Other servers end during the search too, and start again before it goes on.
#[test]
fn others_that_end_during_the_search_start_again() {
    for other in ["log", "clock"] {
        let world = computer(&[OTHER, GOOD]);
        {
            let mut notes = world.notes.borrow_mut();
            // `World::is_late` ends the other one while `init` waits.
            notes.late.insert("nvme".to_owned(), 20);
            notes.ends_meanwhile = Some(("nvme".to_owned(), other.to_owned()));
        }
        let _init = start(&world, archive(""));
        check_used(&world, Some(0x200));
        assert!(world.logs(&format!("init: {other} has ended with 357\n")));
    }
}

/// A driver whose share of the time is used up offers its service only later.
#[test]
fn it_waits_for_a_driver_that_takes_its_time() {
    for late in [1, 100, 2_990] {
        let world = computer(&[GOOD]);
        world
            .notes
            .borrow_mut()
            .late
            .insert("nvme".to_owned(), late);
        let _init = start(&world, archive(""));
        check_used(&world, Some(0x100));
        assert!(!world.logs("ERROR"));
    }
}

// After the first service.

/// Ends the driver, and returns its number.
fn crash(world: &World, init: &mut InitOnPaper, code: u64) -> u64 {
    let number = world.running()["nvme"].get();
    world.end("nvme", code);
    init.step();
    world.check(init);
    number
}

#[test]
fn after_a_crash_the_same_disk_is_reset_and_used_again() {
    let (world, mut init) = started_on(&[OTHER, GOOD], Some(0x200));
    let files = world.running()["files"];
    for round in 1..=3 {
        world.time.set(world.time.get() + 60_000);
        let before = world.story().len();
        let old = crash(&world, &mut init, PANICKED);
        let story = world.story();
        assert_eq!(story[before..], [("reset", 0x200), ("serve", 0x200)]);
        assert!(world.freed().contains(&old), "{round}");
        check_used(&world, Some(0x200));
        assert_eq!(world.running()["files"], files);
    }
    assert!(world.logs("init: nvme has ended with 357\n"));
}

/// Until a reset works, the RAM of every driver stays unused. Then all of it is free at once.
#[test]
fn a_late_reset_frees_the_ram_of_all_earlier_drivers() {
    let world = computer(&[GOOD]);
    world.root.server().limit_devices(false);
    let mut init = start(&world, archive(""));
    let set_reset = |reset| {
        let disk = Behaviour { reset, ..GOOD };
        world
            .notes
            .borrow_mut()
            .nvme
            .insert(pci::Place(0x100), disk);
    };
    set_reset(Act::Exit(1));
    for _ in 0..2 {
        crash(&world, &mut init, PANICKED);
        assert!(world.freed().is_empty());
    }
    set_reset(Act::Exit(0));
    crash(&world, &mut init, PANICKED);
    // Three that have crashed, and three resets.
    let runs = world.notes.borrow().runs.clone();
    let earlier = runs[..runs.len() - 1].iter().map(|run| run.program.get());
    assert_eq!(world.freed(), earlier.collect());
    assert_eq!(world.freed().len(), 6);
}

#[test]
fn a_disk_that_has_changed_is_never_used_again() {
    // The other disk would fit now. But `files` remembers what was on the first one.
    let (world, mut init) = started_on(&[OTHER, GOOD], Some(0x200));
    let before = world.story();
    {
        let mut notes = world.notes.borrow_mut();
        notes.nvme.insert(pci::Place(0x100), GOOD);
        notes.nvme.insert(pci::Place(0x200), OTHER);
        notes.may_lack_disk = true;
    }
    crash(&world, &mut init, PANICKED);
    let story = world.story();
    assert_eq!(story[before.len()..], [("reset", 0x200), ("serve", 0x200)]);
    assert!(world.logs("ERROR the disk has changed, so nvme is not started again\n"));
    for name in ["files", "pci", "shell/1"] {
        world.time.set(world.time.get() + 60_000);
        world.end(name, PANICKED);
        init.step();
        world.check(&init);
        assert_eq!(world.story(), story, "{name}");
        assert_eq!(world.running().len(), 16);
    }
    // A new `files` does without.
    assert_eq!(world.words("files").0[2], "disk=no");
}

#[test]
fn five_crashes_within_a_minute_are_the_end_of_it() {
    let (world, mut init) = started_on(&[GOOD], Some(0x100));
    let files = world.running()["files"];
    for number in 1..=5 {
        world.notes.borrow_mut().may_lack_disk = number == 5;
        crash(&world, &mut init, PANICKED);
        assert_eq!(world.running().contains_key("nvme"), number < 5);
    }
    assert!(world.logs("ERROR nvme crashes too often, and is not started again\n"));
    assert_eq!(world.running()["files"], files);
    assert_eq!(world.running().len(), 16);
}

/// Each try takes so long that there are never five crashes within a minute.
#[test]
fn a_disk_that_dies_does_not_hold_up_the_others_for_ever() {
    for act in [Act::Exit(1), Act::Hang] {
        let (world, mut init) = started_on(&[GOOD], Some(0x100));
        world.notes.borrow_mut().nvme.insert(
            pci::Place(0x100),
            Behaviour {
                look: act,
                serve: Act::Exit(1),
                reset: act,
            },
        );
        world.notes.borrow_mut().may_lack_disk = true;
        // The driver takes 25 seconds each time.
        world
            .notes
            .borrow_mut()
            .late
            .insert("nvme".to_owned(), 2_500);
        world.time.set(1_000_000);
        for name in ["shell/1", "terminal/2"] {
            world.end(name, PANICKED);
        }
        crash(&world, &mut init, 1);
        for _ in 0..10 {
            init.step();
        }
        world.check(&init);
        assert_eq!(world.running().len(), 16);
        assert!(world.time.get() < 1_000_000 + 5 * 60_000);
    }
}

#[test]
fn a_new_driver_that_is_silent_does_not_hold_up_the_others() {
    let (world, mut init) = started_on(&[GOOD], Some(0x100));
    world.notes.borrow_mut().nvme.insert(
        pci::Place(0x100),
        Behaviour {
            serve: Act::Hang,
            ..GOOD
        },
    );
    world.end("shell/1", PANICKED);
    crash(&world, &mut init, PANICKED);
    assert_eq!(world.running().len(), 17);
    assert_eq!(world.time.get(), 30_000);
}

/// The driver serves and ends while `files` looks for its file system.
#[test]
fn if_the_driver_ends_while_files_looks_both_start_again() {
    let world = computer(&[GOOD]);
    world.notes.borrow_mut().ends_early = 1;
    let _init = start(&world, archive(""));
    check_used(&world, Some(0x100));
    let story = [("serve", 0x100), ("reset", 0x100), ("serve", 0x100)];
    assert_eq!(world.story(), story);
    assert!(world.logs("init: files was stopped, because it needs nvme\n"));
}

/// It has offered its service, but then the disk is another one. `files` has not used it yet.
#[test]
fn if_the_disk_changes_while_files_looks_files_does_without() {
    let world = computer(&[GOOD]);
    {
        let mut notes = world.notes.borrow_mut();
        notes.ends_early = 1;
        notes.early_code = Some(2);
        notes.may_lack_disk = true;
    }
    let _init = start(&world, archive(""));
    assert_eq!(world.running().len(), 16);
    assert_eq!(world.words("files").0[2], "disk=no");
    assert_eq!(world.story(), [("serve", 0x100)]);
    assert!(world.logs("ERROR the disk has changed, so nvme is not started again\n"));
}

/// Whatever the code is, also 0.
#[test]
fn every_other_end_after_the_first_offer_is_a_crash() {
    for code in [0, 1, 3, PANICKED] {
        let (world, mut init) = started_on(&[GOOD], Some(0x100));
        for number in 1..=5 {
            world.notes.borrow_mut().may_lack_disk = number == 5;
            crash(&world, &mut init, code);
            assert_eq!(world.running().contains_key("nvme"), number < 5, "{code}");
        }
    }
}

#[test]
fn the_number_of_the_boot_disk_keeps_its_order() {
    let bytes: Vec<u8> = BOOT_DISK.into_iter().flat_map(u64::to_le_bytes).collect();
    assert_eq!(bytes[..4], [0x2e, 0x0a, 0x1c, 0x5d]);
    let id = Id::from_bytes(bytes.try_into().unwrap());
    assert_eq!(format!("boot-disk={id}"), BOOT_SETTING);
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        3 => Just(Act::Exit(0)),
        3 => Just(Act::Exit(2)),
        1 => Just(Act::Exit(1)),
        1 => Just(Act::Exit(3)),
        1 => Just(Act::Exit(PANICKED)),
        1 => Just(Act::Hang),
    ]
}

prop_compose! {
    fn behaviour()(
        look in act(),
        serve in prop_oneof![3 => Just(Act::Serve), 1 => act()],
        reset in act(),
    ) -> Behaviour {
        Behaviour { look, serve, reset }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        // Each computer stays in memory until the tests end.
        cases: 25,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Whatever the disks do, and whoever ends meanwhile: the shells run, the time has a limit,
    /// and only a disk that alone fits is used.
    #[test]
    fn whatever_the_disks_do_the_shells_start(
        disks in prop::collection::vec(behaviour(), 0..5),
        is_limited in any::<bool>(),
        pci_ends_at in prop::option::of(0..8_usize),
        ends in prop::collection::vec((0..ALL.len(), any::<bool>()), 0..4),
    ) {
        let world = computer(&disks);
        world.root.server().limit_devices(is_limited);
        world.notes.borrow_mut().may_lack_disk = true;
        world.notes.borrow_mut().pci_ends_at_run = pci_ends_at;
        let mut init = start(&world, archive(""));
        // `pci` ends only once, so there are at most two searches.
        let limit = 60_000 * (2 * disks.len() as u64 + 3);
        prop_assert!(world.time.get() <= limit);
        prop_assert!(world.running().contains_key("shell/1"));
        let used = world.notes.borrow().runs.iter().rev().find_map(|run| {
            (run.act == Act::Serve).then_some(run.place)
        });
        if pci_ends_at.is_none() {
            let mut others = disks.clone();
            others.retain(|disk| disk.look != Act::Exit(2));
            let expected = match (&disks[..], &others[..]) {
                ([disk], _) => disk.serve == Act::Serve,
                (_, [disk]) => disk.look == Act::Exit(0) && disk.serve == Act::Serve,
                _ => false,
            };
            prop_assert_eq!(world.running().contains_key("nvme"), expected);
            world.check_ram(is_limited);
        }
        for (index, _) in ends {
            world.time.set(world.time.get() + 60_000);
            let name = if ALL[index] == "disk" { "nvme" } else { ALL[index] };
            if world.running().contains_key(name) {
                world.end(name, PANICKED);
            }
            init.step();
            world.check(&init);
            prop_assert!(world.running().contains_key("shell/1"));
        }
        // Never another one.
        let serving = world.notes.borrow().runs.iter().filter(|run| run.act == Act::Serve)
            .map(|run| run.place).collect::<BTreeSet<_>>();
        prop_assert!(serving.len() <= 1);
        prop_assert_eq!(serving.first().copied(), used);
    }
}
