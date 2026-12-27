//! What the page says about network cards, with a driver on paper that does whatever a test wants.

use super::*;

/// What the driver does.
#[derive(Clone, Copy, Debug, Default)]
pub struct Behaviour {
    /// The code with which it ends as soon as it runs. Otherwise it serves.
    pub serve: Option<u64>,
    /// The same with `reset=yes`. Otherwise, the reset works.
    pub reset: Option<u64>,
    /// How many thousandths of a second a reset takes.
    pub takes: u64,
}

/// One run of the driver.
#[derive(Clone, Debug)]
pub struct Run {
    pub words: Vec<String>,
    pub program: ProgramNumber,
    /// When it began.
    pub start: u64,
    /// How it has ended by itself.
    pub code: Option<u64>,
}

impl Run {
    fn is_reset(&self) -> bool {
        self.words.contains(&"reset=yes".to_owned())
    }
}

const PLACE: pci::Place = pci::Place(0x20);

/// The card of a virtual computer.
pub const CARD: pci::Device = pci::Device {
    place: PLACE,
    maker: 0x1af4,
    model: 0x1041,
    class: 0x02_0000,
};

pub const NAMES: [&str; 3] = ["net", "random", "virtio-net"];

/// The code of `random` without a good source.
pub const NO_SOURCE: u64 = 2;

/// Longer than any reset may take.
const FOR_EVER: u64 = u64::MAX;

pub const TOO_OFTEN: &str = "crashes too often, and is not started again";

/// The registers of a card: 16 KiB, somewhere else for each.
pub fn area(devices: &[pci::Device], place: pci::Place, number: u8) -> Option<(u64, u64)> {
    let device = devices.iter().find(|device| device.place == place)?;
    (device.class == CARD.class).then_some(match number {
        4 => (0x20_0000_0000 + (u64::from(place.0) << 16), 0x4000),
        _ => (0, 0),
    })
}

impl World {
    /// Notes when a program was there for the first time.
    pub fn note_new(&self, running: &BTreeMap<String, ProgramNumber>) {
        let mut notes = self.notes.borrow_mut();
        for number in running.values() {
            notes.seen.entry(*number).or_insert(self.time.get());
        }
    }

    /// Lets the driver of the card run for the first time.
    pub fn run_card(&self, program: ProgramNumber) {
        let words = self.words("virtio-net").0;
        let mut notes = self.notes.borrow_mut();
        assert_eq!(
            notes
                .drivers
                .values()
                .filter(|one| **one == program)
                .count(),
            1
        );
        let run = Run {
            words,
            program,
            start: self.time.get(),
            code: None,
        };
        let is_reset = run.is_reset();
        // The card must have forgotten everything before a new driver uses it.
        if let Some(last) = notes.card_runs.last()
            && !is_reset
        {
            assert!(last.is_reset() && last.code == Some(0), "{last:?}");
        }
        notes.card_runs.push(run);
        let behaviour = notes.card;
        drop(notes);
        if !is_reset && let Some(code) = behaviour.serve {
            self.end_card(code);
        }
    }

    /// Ends the reset of the card when its time has come, and whoever ends meanwhile.
    pub fn go_on_with_card(&self) {
        loop {
            let running = self.running();
            let notes = self.notes.borrow();
            let run = running
                .get("virtio-net")
                .and_then(|number| notes.card_runs.iter().find(|run| run.program == *number));
            let Some(run) = run.filter(|run| run.is_reset()) else {
                return;
            };
            let passed = self.time.get() - run.start;
            let mut ends = notes.ends_in_reset.iter();
            let index =
                ends.position(|(after, name, _)| *after <= passed && running.contains_key(name));
            let is_over = passed >= notes.card.takes;
            let code = notes.card.reset.unwrap_or(0);
            drop(notes);
            if let Some(index) = index {
                let (_, name, code) = self.notes.borrow_mut().ends_in_reset.remove(index);
                self.end(&name, code);
            } else if is_over {
                self.end_card(code);
                let other = self.notes.borrow_mut().ends_after_card_reset.take();
                if let Some(other) = other {
                    self.end(other, PANICKED);
                }
                return;
            } else {
                return;
            }
        }
    }

    pub fn end_card(&self, code: u64) {
        let program = self.running()["virtio-net"];
        let mut notes = self.notes.borrow_mut();
        let mut runs = notes.card_runs.iter_mut();
        if let Some(run) = runs.find(|run| run.program == program) {
            run.code = Some(code);
        }
        drop(notes);
        self.end("virtio-net", code);
    }

    /// Checks that the RAM of no driver is free while the card could still write into it, and
    /// that a driver that runs has the card.
    pub fn check_card(&self) {
        let freed = freed(self);
        let running = self.running();
        let notes = self.notes.borrow();
        let is_limited = !notes.log.contains("can write to all RAM");
        for (index, run) in notes.card_runs.iter().enumerate() {
            let runs = running.values().any(|number| *number == run.program);
            if runs {
                assert!(!run.is_reset());
                assert_eq!(
                    notes
                        .drivers
                        .values()
                        .filter(|one| **one == run.program)
                        .count(),
                    1
                );
                assert!(self.root.server().has_device(run.program));
            }
            let mut later = notes.card_runs[index..].iter();
            let is_reset = later.any(|other| other.is_reset() && other.code == Some(0));
            let is_off = is_reset || run.code == Some(2) && !run.is_reset();
            if runs || !is_off && !is_limited {
                assert!(!freed.contains(&run.program.get()), "{run:?}");
            }
        }
    }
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

/// A computer with the usual disk, so many USB controllers, and a network card.
pub fn computer(controllers: u16, is_limited: bool) -> World {
    let world = usb::computer(controllers, is_limited);
    world.notes.borrow_mut().devices.insert(2, CARD);
    world
}

fn start(controllers: u16) -> (World, InitOnPaper) {
    let world = computer(controllers, true);
    let init = usb::start_with(&world, archive(""));
    (world, init)
}

fn log(world: &World) -> String {
    world.notes.borrow().log.clone()
}

/// The programs for the network that run.
pub fn network(world: &World) -> Vec<String> {
    let running = world.running().into_keys();
    running.filter(|name| NAMES.contains(&&**name)).collect()
}

/// What has happened with the card, in one line.
fn story(world: &World) -> String {
    story_at(world, PLACE)
}

fn story_at(world: &World, at: pci::Place) -> String {
    let notes = world.notes.borrow();
    let steps = notes.orders.iter().filter_map(|order| match order {
        pci::Request::HandOver { place, program } if *place == at => {
            let mut runs = notes.card_runs.iter();
            let run = runs.find(|run| run.program == *program);
            Some(match run {
                Some(run) if run.is_reset() => "reset",
                Some(_) => "serve",
                None => "nothing",
            })
        }
        pci::Request::TakeBack { place } if *place == at => Some("back"),
        _ => None,
    });
    steps.collect::<Vec<_>>().join(", ")
}

/// The numbers of the programs that had the card.
fn drivers(world: &World) -> Vec<u64> {
    let notes = world.notes.borrow();
    notes
        .card_runs
        .iter()
        .map(|run| run.program.get())
        .collect()
}

/// Lets `init` react, and once more to what the new programs do.
pub fn react(world: &World, init: &mut InitOnPaper) {
    for _ in 0..2 {
        init.step();
        world.clone().settle(1);
    }
    init.step();
    world.check(init);
}

/// Ends any program long after everything else, and lets `init` react.
pub fn end(world: &World, init: &mut InitOnPaper, name: &str, code: u64) {
    world.time.set(world.time.get() + 60_000);
    end_now(world, name, code);
    react(world, init);
}

pub fn end_now(world: &World, name: &str, code: u64) {
    match name {
        "virtio-net" => world.end_card(code),
        _ if name.starts_with("usb/") => world.end_usb(name, code),
        _ => world.end(name, code),
    }
}

#[test]
fn the_three_come_after_the_shells() {
    for controllers in [0, 2] {
        let (world, _init) = start(controllers);
        assert_eq!(log(&world), "");
        assert_eq!(network(&world), NAMES);
        let requests = world.requests();
        let names = requests.iter().filter_map(|request| match request {
            programs::Request::SetName { name, .. } => Some(name.as_str().to_owned()),
            _ => None,
        });
        let names: Vec<_> = names.collect();
        assert_eq!(
            names[names.len() - 4..],
            ["shell/4", "random", "net", "virtio-net"]
        );
        let priorities = requests.iter().filter_map(|request| match request {
            programs::Request::Create { priority, .. } => Some(priority.get()),
            _ => None,
        });
        let priorities: Vec<_> = priorities.collect();
        assert_eq!(priorities[priorities.len() - 4..], [40, 57, 53, 52]);

        let times = times(&world);
        assert_eq!(times["random"], 2);
        assert_eq!(times["net"], 20);
        assert_eq!(times["virtio-net"], 10);
        for shell in 1..=4 {
            let expected = if controllers == 0 { 117 } else { 109 };
            assert_eq!(times[&format!("shell/{shell}")], expected);
        }
        assert_eq!(times.values().sum::<u64>(), 920);
        let limits = usb::limits(&world);
        assert_eq!(limits["random"], 500);
        assert_eq!(limits["net"], 2_700);
        assert_eq!(limits["virtio-net"], 400);
    }
}

#[test]
fn each_one_gets_what_the_page_lists() {
    for is_limited in [false, true] {
        let world = computer(0, is_limited);
        let _init = usb::start_with(&world, archive(""));
        assert_eq!(world.words("random").0, ["random"]);
        assert_eq!(world.words("net").0, ["net"]);
        let mut words = vec!["virtio-net", "interrupt=137"];
        words.extend(is_limited.then_some("limited=yes"));
        assert_eq!(world.words("virtio-net").0, words);

        let running = world.running();
        let root = world.root.server();
        let names = |name: &str| {
            let names = root.names(running[name]).iter();
            let mut names: Vec<_> = names.map(|(name, _)| name.as_str().to_owned()).collect();
            names.sort_unstable();
            names
        };
        assert_eq!(names("random"), ["log", "random"]);
        assert_eq!(
            names("net"),
            [
                "clock",
                "log",
                "network",
                "network-cards",
                "network-listen",
                "random"
            ]
        );
        assert_eq!(
            names("virtio-net"),
            ["clock", "log", "network-cards", "pci"]
        );
        assert_eq!(
            names("shell/2"),
            [
                "clock",
                "files",
                "log",
                "network",
                "network-listen",
                "pipes",
                "power",
                "random",
                "terminal/2"
            ]
        );
        for name in NAMES {
            let number = running[name];
            assert_eq!(root.ports(number), None);
            let interrupts = root.interrupts(number).iter().map(|one| one.get());
            let expected = (name == "virtio-net").then_some(137);
            assert!(interrupts.eq(expected), "{name}");
            let devices = root.devices(number).iter();
            let devices = devices.map(|one| (one.address().get(), one.pages()));
            let expected = (name == "virtio-net").then_some((0x20_0020_0000, 4));
            assert!(devices.eq(expected), "{name}");
            assert_eq!(root.has_device(number), name == "virtio-net");
        }
        drop(root);
        let line = "WARN the network card 00:04.0 can write to all RAM, so trust its driver like \
                    the kernel";
        assert_eq!(usb::count(&world, line), usize::from(!is_limited));
    }
}

/// "`init` waits for none of them", whatever they do.
#[test]
fn nobody_waits_for_the_network() {
    for name in NAMES {
        let world = computer(1, true);
        let late = BTreeMap::from([(name.to_owned(), u32::MAX)]);
        world.notes.borrow_mut().late = late;
        let mut init = usb::start_with(&world, archive(""));
        assert_eq!(world.time.get(), 0, "{name}");
        assert_eq!(network(&world), NAMES);
        for other in ["shell/1", "files", "disk", "net"] {
            let before = world.time.get() + 60_000;
            end(&world, &mut init, other, PANICKED);
            assert_eq!(world.time.get(), before, "{name}: {other}");
        }
        assert!(!log(&world).contains("ERROR"));
    }
}

/// Checks that Hyle does not use the network, and that the card stays as it is.
fn check_without(world: &World, init: &mut InitOnPaper) {
    assert_eq!(network(world), [""; 0]);
    assert_eq!(story(world), "");
    if world.running().contains_key("shell/1") {
        assert_eq!(times(world)["shell/1"], 125);
        end(world, init, "shell/1", 0);
        assert_eq!(times(world)["shell/1"], 125);
    }
    end(world, init, "log", PANICKED);
    assert_eq!(network(world), [""; 0]);
    assert_eq!(story(world), "");
}

#[test]
fn without_a_card_or_a_file_there_is_no_network() {
    // No card.
    let (world, mut init) = started();
    assert_eq!(log(&world), "");
    check_without(&world, &mut init);
    assert_eq!(world.notes.borrow().lacks_card, 1);

    // Not allowed, whichever cards there are.
    for world in [
        computer(0, true),
        usb::computer(0, true),
        with_cards(&[UNKNOWN]),
    ] {
        let mut init = usb::start_with(&world, archive_with("", Some("network = no")));
        let line = "init: there is no network, because system.conf says so\n";
        assert_eq!(log(&world), line);
        check_without(&world, &mut init);
        assert_eq!(log(&world).matches("no network").count(), 1);
        assert_eq!(world.notes.borrow().lacks_card, 0);
    }

    // A missing file.
    for name in NAMES {
        let world = computer(0, true);
        let mut init = usb::start_with(&world, archive(name));
        let line = format!("ERROR there is no network, because the archive has no file {name}");
        assert_eq!(log(&world), format!("init: {line}\n"));
        check_without(&world, &mut init);
        assert_eq!(world.notes.borrow().lacks_card, 0);
        // Without a card, nobody misses it.
        let world = usb::computer(0, true);
        let _init = usb::start_with(&world, archive(name));
        assert_eq!(log(&world), "");
        assert_eq!(world.notes.borrow().lacks_card, 1);
    }

    // No screen.
    let world = World::new(None);
    world.notes.borrow_mut().devices.push(CARD);
    let mut init = usb::start_with(&world, archive(""));
    check_without(&world, &mut init);

    // No PCI devices, or nobody who knows them.
    for is_known in [false, true] {
        let world = computer(0, true);
        world.notes.borrow_mut().may_lack_disk = true;
        if is_known {
            let broken = BTreeMap::from([("pci".to_owned(), u32::MAX)]);
            world.notes.borrow_mut().broken = broken;
        } else {
            world.root.server().set_pci_area(None);
        }
        let mut init = usb::start_with(&world, archive(""));
        assert_eq!(world.running().len(), 15);
        check_without(&world, &mut init);
    }
}

/// The card of a real computer.
const UNKNOWN: pci::Device = pci::Device {
    place: pci::Place(0xfe),
    maker: 0x8086,
    model: 0x15f3,
    class: 0x02_0000,
};

/// A computer with the usual disk and these cards.
fn with_cards(cards: &[pci::Device]) -> World {
    let world = usb::computer(0, true);
    world.notes.borrow_mut().devices.extend(cards);
    world
}

/// "There is a network card, but none that Hyle knows."
#[test]
fn the_log_names_the_first_card_without_a_driver() {
    let line = "init: there is no network, because Hyle has no driver for the network card \
                8086:15f3 at 00:1f.6\n";
    let other = pci::Device {
        place: pci::Place(0x100),
        maker: 0x0a,
        model: 0x0b,
        // One without a cable.
        class: 0x02_8000,
    };
    for cards in [&[UNKNOWN][..], &[UNKNOWN, other]] {
        let world = with_cards(cards);
        let mut init = usb::start_with(&world, archive(""));
        assert_eq!(log(&world), line);
        check_without(&world, &mut init);
        // Nobody says it again, also after an end of `pci`.
        end(&world, &mut init, "pci", PANICKED);
        assert_eq!(log(&world).matches(line).count(), 1);
        assert_eq!(world.notes.borrow().lacks_card, 0);
    }
    let world = with_cards(&[other]);
    let _init = usb::start_with(&world, archive(""));
    assert!(log(&world).ends_with("network card 000a:000b at 01:00.0\n"));

    // With one that Hyle knows, there is a network, and nothing to say.
    let last = pci::Device {
        place: pci::Place(0x200),
        ..CARD
    };
    for cards in [&[CARD, UNKNOWN][..], &[UNKNOWN, last]] {
        let world = with_cards(cards);
        let _init = usb::start_with(&world, archive(""));
        assert_eq!(network(&world), NAMES);
        assert_eq!(log(&world), "");
        assert_eq!(world.notes.borrow().lacks_card, 0);
    }
}

/// Neither needs the other.
#[test]
fn the_card_works_without_usb() {
    let world = computer(2, true);
    let _init = usb::start_with(&world, archive_with("", Some("usb.interrupts = none")));
    assert_eq!(network(&world), NAMES);
    assert_eq!(times(&world)["shell/1"], 117);
    let world = computer(2, true);
    let _init = usb::start_with(&world, archive("usb"));
    assert_eq!(network(&world), NAMES);
    assert_eq!(times(&world)["shell/1"], 117);
}

#[test]
fn only_the_first_card_is_used() {
    let device = |place, maker, model| pci::Device {
        place: pci::Place(place),
        maker,
        model,
        ..CARD
    };
    let world = World::new(Some(screen()));
    world.notes.borrow_mut().devices.extend([
        // Nobody has a driver for these two.
        device(0x20, 0x8086, 0x1041),
        device(0x28, 0x1af4, 0x1050),
        device(0x30, 0x1af4, 0x1000),
        device(0x38, 0x1af4, 0x1041),
        device(0x40, 0x1af4, 0x1000),
    ]);
    let _init = usb::start_with(&world, archive(""));
    assert_eq!(network(&world), NAMES);
    let line = "network cards without a driver, because Hyle uses only one: 2";
    assert_eq!(log(&world), format!("init: {line}\n"));
    assert_eq!(story_at(&world, pci::Place(0x30)), "serve");
    for other in [0x20, 0x28, 0x38, 0x40] {
        assert_eq!(story_at(&world, pci::Place(other)), "");
    }
}

#[test]
fn they_have_settings() {
    let text = "network = maybe\nrandom.time = 1\nnet.time = 19\nvirtio-net.time = 9\n\
                net.memory = 2800\nvirtio-net.interrupts = 150\nvirtio-net.priority = 51\n";
    let world = computer(1, true);
    let _init = usb::start_with(&world, archive_with("", Some(text)));
    assert_eq!(log(&world), "init: system.conf, line 1: wrong value\n");
    assert_eq!(network(&world), NAMES);
    let times = times(&world);
    assert_eq!(
        [times["random"], times["net"], times["virtio-net"]],
        [1, 19, 9]
    );
    assert_eq!(usb::limits(&world)["net"], 2_800);
    assert_eq!(world.words("virtio-net").0[1], "interrupt=150");
    // Whoever uses a server stays below it.
    for text in [
        "random.priority = 53",
        "net.priority = 57",
        "net.priority = 52",
        "virtio-net.priority = 53",
        "random.priority = 58",
    ] {
        let world = computer(1, true);
        let _init = usb::start_with(&world, archive_with("", Some(text)));
        let expected = "init: system.conf, line 1: a program needs a lower priority than each \
                        server that it uses\n";
        assert_eq!(log(&world), expected, "{text}");
    }
}

/// Every end but two counts as a crash, and nobody is stopped with them.
#[test]
fn after_an_end_only_this_one_starts_again() {
    for is_limited in [false, true] {
        for name in NAMES {
            let world = computer(1, is_limited);
            let mut init = usb::start_with(&world, archive(""));
            let expected = times(&world);
            for code in [PANICKED, 0, 1, 3] {
                let before = world.running();
                let time = world.time.get() + 60_000;
                end(&world, &mut init, name, code);
                assert_eq!(changed(&before, &world), [name], "{code}");
                assert_eq!(times(&world), expected);
                assert_eq!(world.time.get(), time);
            }
            let is_driver = name == "virtio-net";
            let again = ", back, reset, back, serve".repeat(if is_driver { 4 } else { 0 });
            assert_eq!(story(&world), format!("serve{again}"));
            let all = drivers(&world);
            assert_eq!(freed(&world), all[..all.len() - 1]);
            if is_driver {
                let runs = world.notes.borrow().card_runs.clone();
                assert_eq!(runs[1].words[..2], ["virtio-net", "interrupt=137"]);
                assert!(runs[1].is_reset());
            }
        }
    }
}

#[test]
fn whoever_ends_leaves_the_network_alone() {
    for name in ALL {
        let (world, mut init) = start(1);
        let before = world.running();
        end(&world, &mut init, name, PANICKED);
        let changed = changed(&before, &world);
        for one in NAMES {
            // Nobody else could switch the card off.
            let is_stopped = name == "pci" && one == "virtio-net";
            assert_eq!(changed.contains(&one.to_owned()), is_stopped, "{name}");
        }
        let expected = if name == "pci" {
            assert!(log(&world).contains("virtio-net was stopped, because it needs pci\n"));
            assert!(!log(&world).contains("virtio-net has"));
            "serve, back, reset, back, serve"
        } else {
            "serve"
        };
        assert_eq!(story(&world), expected, "{name}");
    }
}

/// "Of `random`, `net` and `virtio-net`, only the one that crashes is left stopped, and the shells
/// go on."
#[test]
fn five_crashes_in_a_minute_are_too_many() {
    for name in NAMES {
        let (world, mut init) = start(1);
        let mut before = world.running();
        for crash in 1..=5 {
            assert_eq!(network(&world), NAMES, "{crash}");
            world.time.set(world.time.get() + 1_000);
            end_now(&world, name, 1);
            react(&world, &mut init);
        }
        before.remove(name);
        let mut after = world.running();
        assert!(after.keys().eq(before.keys()), "{name}");
        // The two others are the same as before too.
        assert_eq!(after, before, "{name}");
        assert_eq!(usb::count(&world, &format!("ERROR {name} {TOO_OFTEN}")), 1);
        end(&world, &mut init, "pci", PANICKED);
        after = world.running();
        assert!(after.keys().eq(before.keys()), "{name}");

        // The same from the start on.
        let world = computer(1, true);
        if name == "virtio-net" {
            // Its resets work.
            world.notes.borrow_mut().card.serve = Some(1);
        } else {
            world.notes.borrow_mut().ends_at_once = vec![(name.to_owned(), 1); 5];
        }
        let mut init = usb::start_with(&world, archive(""));
        for _ in 0..5 {
            react(&world, &mut init);
        }
        assert!(world.running().keys().eq(before.keys()), "{name}");
        assert_eq!(usb::count(&world, &format!("ERROR {name} {TOO_OFTEN}")), 1);
        assert_eq!(times(&world)["shell/1"], 109);
    }
}

#[test]
fn a_failed_reset_is_the_last_one() {
    for is_limited in [false, true] {
        for (reset, takes) in [(1, 0), (2, 0), (3, 40), (PANICKED, 9_000), (0, FOR_EVER)] {
            let world = computer(1, is_limited);
            let mut init = usb::start_with(&world, archive(""));
            world.notes.borrow_mut().card = Behaviour {
                reset: Some(reset),
                takes,
                ..Behaviour::default()
            };
            let before = world.time.get() + 60_000;
            end(&world, &mut init, "virtio-net", 1);
            assert_eq!(world.time.get() - before, takes.min(10_000));
            assert_eq!(network(&world), ["net", "random"]);
            assert_eq!(story(&world), "serve, back, reset, back");
            let ram = if is_limited {
                ""
            } else {
                ", and the RAM of its driver stays unused"
            };
            let line = format!(
                "ERROR the network card 00:04.0 cannot be reset, so virtio-net is not started \
                 again{ram}"
            );
            assert_eq!(usb::count(&world, &line), 1, "{}", log(&world));
            let expected = if is_limited { drivers(&world) } else { vec![] };
            assert_eq!(freed(&world), expected);
            // Also a new `pci` changes nothing.
            end(&world, &mut init, "pci", PANICKED);
            assert_eq!(network(&world), ["net", "random"]);
            assert_eq!(story(&world), "serve, back, reset, back");
        }
    }
}

/// "That stays so if `pci` ends at the same moment", also if there never is another one.
#[test]
fn a_failed_reset_is_the_last_one_also_without_pci() {
    for is_limited in [false, true] {
        for broken in [0, u32::MAX] {
            let world = computer(1, is_limited);
            let mut init = usb::start_with(&world, archive(""));
            {
                let mut notes = world.notes.borrow_mut();
                notes.may_lack_disk = broken > 0;
                notes.broken = BTreeMap::from([("pci".to_owned(), broken)]);
                notes.card.reset = Some(1);
                notes.ends_after_card_reset = Some("pci");
            }
            end(&world, &mut init, "virtio-net", 1);
            assert_eq!(network(&world), ["net", "random"]);
            let had = log(&world).matches("cannot be reset").count();
            assert_eq!(had, 1, "{}", log(&world));
            world.notes.borrow_mut().card.reset = None;
            if broken == 0 {
                // The next `pci` has switched it off.
                assert_eq!(story(&world), "serve, back, reset, back");
                end(&world, &mut init, "pci", PANICKED);
                assert_eq!(story(&world), "serve, back, reset, back");
            }
            assert_eq!(network(&world), ["net", "random"]);
        }
    }

    // After a reset that has worked, the driver starts again.
    let (world, mut init) = start(1);
    world.notes.borrow_mut().ends_after_card_reset = Some("pci");
    end(&world, &mut init, "virtio-net", 1);
    assert_eq!(network(&world), NAMES);
    assert!(!log(&world).contains("cannot be reset"));
}

/// "After the last crash of `virtio-net`, there is no further reset […], and the RAM of the driver
/// stays unused." For the three, every end but the code 2 of two of them is a crash.
#[test]
fn after_the_last_crash_there_is_no_reset() {
    for is_limited in [false, true] {
        let world = computer(1, is_limited);
        let mut init = usb::start_with(&world, archive(""));
        for code in [0, 1, 3, PANICKED, 0] {
            end_now(&world, "virtio-net", code);
            react(&world, &mut init);
        }
        assert_eq!(network(&world), ["net", "random"]);
        let again = ", back, reset, back, serve".repeat(4);
        assert_eq!(story(&world), format!("serve{again}"));
        let all = drivers(&world);
        assert_eq!(freed(&world), all[..all.len() - 1]);
    }
    for (name, codes) in [("net", [0, 1, 2, 3, 2]), ("random", [0, 1, 3, PANICKED, 0])] {
        let (world, mut init) = start(1);
        for code in codes {
            assert_eq!(network(&world), NAMES, "{name}");
            end_now(&world, name, code);
            react(&world, &mut init);
        }
        assert_eq!(usb::count(&world, &format!("ERROR {name} {TOO_OFTEN}")), 1);
    }
}

#[test]
fn a_card_that_cannot_be_used_is_left_alone() {
    let line = "ERROR virtio-net cannot use the network card 00:04.0, and is not started again";
    for is_limited in [false, true] {
        // At the start, it has never switched the card on.
        let world = computer(1, is_limited);
        let serve = Some(2);
        let useless = Behaviour {
            serve,
            ..Behaviour::default()
        };
        world.notes.borrow_mut().card = useless;
        let mut init = usb::start_with(&world, archive(""));
        react(&world, &mut init);
        assert_eq!(network(&world), ["net", "random"]);
        assert_eq!(story(&world), "serve, back");
        assert_eq!(freed(&world), drivers(&world));
        assert_eq!(usb::count(&world, line), 1);

        // After a crash and a reset that has worked.
        let world = computer(1, is_limited);
        let mut init = usb::start_with(&world, archive(""));
        world.notes.borrow_mut().card = useless;
        end(&world, &mut init, "virtio-net", 1);
        assert_eq!(network(&world), ["net", "random"]);
        assert_eq!(story(&world), "serve, back, reset, back, serve, back");
        assert_eq!(freed(&world), drivers(&world));
        assert_eq!(usb::count(&world, line), 1);
        assert!(!log(&world).contains("too often"));
    }
}

/// Checks that nothing for the network runs any more, and that nothing brings it back.
pub fn check_over(world: &World, init: &mut InitOnPaper) {
    let line = "ERROR the processor has no good source of random numbers, so the network stays off";
    let expected = world.running().len();
    for name in ["shell/1", "pci", "log", "keyboard", "shell/1"] {
        assert_eq!(network(world), [""; 0], "{name}");
        // Their time stays unused.
        assert_eq!(times(world)["shell/1"], 109, "{name}");
        assert_eq!(usb::count(world, line), 1);
        assert_eq!(world.running().len(), expected);
        end(world, init, name, PANICKED);
    }
    assert!(!world.notes.borrow().drivers.contains_key(&PLACE));
    assert!(!log(world).contains("too often"));
}

/// "If `random` ends with the code 2", at the start, later, and after a crash.
#[test]
fn without_random_numbers_the_network_ends() {
    for is_limited in [false, true] {
        let world = computer(1, is_limited);
        world.notes.borrow_mut().ends_at_once = vec![("random".to_owned(), NO_SOURCE)];
        let mut init = usb::start_with(&world, archive(""));
        react(&world, &mut init);
        check_over(&world, &mut init);

        for crashes in 0..3 {
            let world = computer(1, is_limited);
            let mut init = usb::start_with(&world, archive(""));
            let before = world.running();
            for _ in 0..crashes {
                end(&world, &mut init, "random", PANICKED);
            }
            world.notes.borrow_mut().ends_at_once = vec![("random".to_owned(), NO_SOURCE)];
            end(
                &world,
                &mut init,
                "random",
                if crashes == 0 { 2 } else { 1 },
            );
            assert_eq!(network(&world), [""; 0]);
            assert_eq!(story(&world), "serve, back, reset, back");
            assert_eq!(freed(&world), drivers(&world));
            let after = world.running();
            for (name, number) in before {
                let is_gone = NAMES.contains(&&*name);
                assert_eq!(
                    after.get(&name).copied(),
                    (!is_gone).then_some(number),
                    "{name}"
                );
            }
            for name in ["net", "virtio-net"] {
                let line = format!("{name} was stopped, because it needs random");
                assert_eq!(usb::count(&world, &line), 1);
            }
            check_over(&world, &mut init);
        }
    }
}

/// A program can end before `init` has asked to hear of its end. The code counts all the same.
#[test]
fn a_program_can_end_before_init_watches_it() {
    let random = Name::new("random").unwrap();
    // At the start.
    let world = computer(1, true);
    world.root.server().end_at_begin(random, NO_SOURCE);
    let mut init = usb::start_with(&world, archive(""));
    assert_eq!(story(&world), "");
    assert_eq!(usb::count(&world, "random has ended with 2"), 1);
    check_over(&world, &mut init);

    // After a crash.
    for is_limited in [false, true] {
        let world = computer(1, is_limited);
        let mut init = usb::start_with(&world, archive(""));
        world.root.server().end_at_begin(random, NO_SOURCE);
        end(&world, &mut init, "random", PANICKED);
        assert_eq!(story(&world), "serve, back, reset, back");
        assert_eq!(freed(&world), drivers(&world));
        check_over(&world, &mut init);
    }

    // Any other end is a crash, and the next one runs.
    for name in ["random", "net"] {
        let world = computer(1, true);
        let mut root = world.root.server();
        root.end_at_begin(Name::new(name).unwrap(), PANICKED);
        drop(root);
        let _init = usb::start_with(&world, archive(""));
        assert_eq!(network(&world), NAMES);
        assert_eq!(usb::count(&world, &format!("{name} has ended with 357")), 1);
    }
}

/// The card must be off in the end, also if it was being reset or the driver had crashed.
#[test]
fn random_ends_while_the_card_is_reset() {
    for (reset, takes) in [(0, 500), (1, 500), (0, FOR_EVER)] {
        for is_limited in [false, true] {
            let world = computer(1, is_limited);
            let mut init = usb::start_with(&world, archive(""));
            {
                let mut notes = world.notes.borrow_mut();
                notes.card = Behaviour {
                    reset: Some(reset),
                    takes,
                    ..Behaviour::default()
                };
                notes.ends_in_reset = vec![(100, "random".to_owned(), NO_SOURCE)];
            }
            end(&world, &mut init, "virtio-net", PANICKED);
            assert_eq!(story(&world), "serve, back, reset, back");
            let is_off = reset == 0 && takes < FOR_EVER;
            let expected = if is_off || is_limited {
                drivers(&world)
            } else {
                vec![]
            };
            assert_eq!(freed(&world), expected);
            check_over(&world, &mut init);
        }
    }
}

/// "If `disk` or `pci` ends while a controller is being reset, `init` stops this reset, starts
/// `pci` and `disk` first, and then resets the controller again, with the full 10 seconds."
#[test]
fn a_reset_gives_way_to_the_disk() {
    for name in ["disk", "pci"] {
        for is_limited in [false, true] {
            let world = computer(1, is_limited);
            let mut init = usb::start_with(&world, archive(""));
            {
                let mut notes = world.notes.borrow_mut();
                notes.card.takes = 9_900;
                notes.ends_in_reset = vec![(9_800, name.to_owned(), PANICKED)];
            }
            end(&world, &mut init, "virtio-net", 1);
            assert_eq!(network(&world), NAMES);
            assert_eq!(
                story(&world),
                "serve, back, reset, back, reset, back, serve"
            );
            assert!(!log(&world).contains("cannot be reset"));
            assert!(!log(&world).contains("does not answer"));
            let (all, disk) = (drivers(&world), world.running()["disk"].get());
            assert!(all[1] < disk && disk < all[2], "{all:?} {disk}");
            assert_eq!(
                freed(&world).iter().filter(|one| all.contains(one)).count(),
                3
            );
        }
    }
}

/// "Nothing here may hold up a restart of another program."
#[test]
fn nobody_waits_for_a_reset() {
    let others = ALL.into_iter().chain(["stick", "usb/1", "random", "net"]);
    for name in others {
        for after in [0, 10, 3_000, 9_990] {
            let world = computer(1, false);
            let mut init = usb::start_with(&world, archive(""));
            {
                let mut notes = world.notes.borrow_mut();
                notes.card.takes = FOR_EVER;
                notes.ends_in_reset = vec![(after, name.to_owned(), PANICKED)];
            }
            let start = world.time.get() + 60_000;
            end(&world, &mut init, "virtio-net", 1);
            let running = world.running();
            let seen = world.notes.borrow().seen[&running[name]];
            assert!(
                seen <= start + after + 20,
                "{name}: {after}, {}",
                seen - start
            );
            // The reset has had its time all the same.
            let waited = world.time.get() - start;
            let begins_again = ["disk", "pci"].contains(&name);
            let expected = 10_000 + if begins_again { after } else { 0 };
            assert!(
                (expected..expected + 40).contains(&waited),
                "{name}: {waited}"
            );
            let resets = story(&world).matches("reset").count();
            assert_eq!(resets, if begins_again { 2 } else { 1 }, "{name}");
            assert_eq!(network(&world), ["net", "random"], "{name}");
        }
    }
}

/// Without a disk, only the network needs `pci`. A slow one holds up nobody.
#[test]
fn nobody_waits_for_pci() {
    let world = computer(0, true);
    world.notes.borrow_mut().devices.retain(|one| *one != DISK);
    world.notes.borrow_mut().may_lack_disk = true;
    let mut init = usb::start_with(&world, archive(""));
    for count in [50, u32::MAX] {
        let late = BTreeMap::from([("pci".to_owned(), count)]);
        world.notes.borrow_mut().late = late;
        let before = world.time.get() + 60_000;
        world.time.set(before);
        world.end("pci", PANICKED);
        world.end("shell/1", PANICKED);
        init.step();
        let shell = world.running()["shell/1"];
        assert_eq!(world.notes.borrow().seen[&shell], before);
        let waited = world.time.get() - before;
        if count == u32::MAX {
            assert_eq!(waited, 30_000);
            assert_eq!(usb::count(&world, "ERROR pci does not answer"), 1);
        } else {
            assert_eq!(network(&world), NAMES);
            assert!((400..600).contains(&waited), "{waited}");
        }
    }
}

/// The time of a slow `pci` begins anew if that one ends too.
#[test]
fn each_pci_has_its_own_time() {
    let world = computer(0, true);
    world.notes.borrow_mut().devices.retain(|one| *one != DISK);
    world.notes.borrow_mut().may_lack_disk = true;
    let mut init = usb::start_with(&world, archive(""));
    {
        let mut notes = world.notes.borrow_mut();
        // It ends at the 10th last step, so the next one has these left.
        notes.late = BTreeMap::from([("pci".to_owned(), 3_005)]);
        notes.ends_meanwhile = Some(("pci".to_owned(), "pci".to_owned()));
    }
    let before = world.time.get() + 60_000;
    end(&world, &mut init, "pci", PANICKED);
    let waited = world.time.get() - before;
    assert!((30_010..31_000).contains(&waited), "{waited}");
    assert_eq!(network(&world), NAMES);
    assert!(!log(&world).contains("does not answer"));
}

/// `pci` refuses the card. All others work, and it is asked only five times.
#[test]
fn a_card_that_nobody_can_get_is_given_up() {
    let world = computer(1, false);
    world.notes.borrow_mut().not_handed_over = vec![PLACE];
    let _init = usb::start_with(&world, archive(""));
    assert_eq!(network(&world), ["net", "random"]);
    assert_eq!(
        usb::count(&world, &format!("ERROR virtio-net {TOO_OFTEN}")),
        1
    );
    assert_eq!(freed(&world).len(), 5);
    assert_eq!(world.running().len(), 21);
}

/// Whatever the root program refuses once, everything runs in the end.
#[test]
fn one_refused_request_stops_nobody() {
    // At the start, from the last shell on. Without a card, another test looks at what is before.
    let world = computer(0, false);
    let mut init = world.init(archive(""));
    let first = world.root.server().requests().len();
    init.step();
    let (count, last_shell) = {
        let root = world.root.server();
        let requests = &root.requests()[first..];
        let is_shell = |(_, request): &(ProgramNumber, Either<_, programs::Request>)| {
            matches!(request, Either::Second(programs::Request::SetName { name, .. })
                if name.as_str() == "shell/4")
        };
        (requests.len(), requests.iter().position(is_shell).unwrap())
    };
    for refused in last_shell..count {
        let world = computer(0, false);
        let mut init = world.init(archive(""));
        let mut root = world.root.server();
        root.refuse_program_after(ProgramNumber::INIT, refused, Error::OutOfMemory);
        drop(root);
        react(&world, &mut init);
        assert_eq!(network(&world), NAMES, "{refused}");
        assert_eq!(world.running().len(), 20, "{refused}");
    }
    // After an end. `init` cannot go on without the result of a program that has ended.
    for name in NAMES {
        for refused in 0..40 {
            let world = computer(0, false);
            let mut init = usb::start_with(&world, archive(""));
            world.time.set(60_000);
            end_now(&world, name, PANICKED);
            let mut root = world.root.server();
            let first = root.requests().len();
            root.refuse_program_after(ProgramNumber::INIT, refused, Error::OutOfMemory);
            drop(root);
            init.step();
            let request = world.root.server().requests()[first..]
                .iter()
                .filter(|(client, _)| *client == ProgramNumber::INIT)
                .nth(refused)
                .map(|(_, request)| *request);
            if let Some(Either::Second(
                programs::Request::NextGone
                | programs::Request::Wait { .. }
                | programs::Request::DeviceIsOff { .. },
            )) = request
            {
                continue;
            }
            react(&world, &mut init);
            assert_eq!(network(&world), NAMES, "{name}, {refused}: {}", log(&world));
        }
    }
}

/// Everything ends once, and the time is always enough.
#[test]
fn the_time_is_enough_for_all_after_each_end() {
    let (world, mut init) = start(8);
    let expected = times(&world);
    assert_eq!(expected.values().sum::<u64>(), 916);
    for name in expected.keys() {
        end(&world, &mut init, name, PANICKED);
        assert_eq!(times(&world), expected, "{name}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(100))]

    /// Any programs end together, and others at any moment of the reset that may follow. In the end
    /// everything runs, except for the network after the code 2 of `random`.
    #[test]
    fn whatever_ends_at_any_moment(
        is_limited: bool,
        has_disk: bool,
        takes in 0..3_000_u64,
        rounds in prop::collection::vec(
            (
                prop::collection::vec(any::<prop::sample::Index>(), 0..4),
                prop::collection::vec((0..3_000_u64, any::<prop::sample::Index>()), 0..4),
                prop::option::weighted(0.1, 0..3_000_u64),
            ),
            1..8,
        ),
    ) {
        let world = computer(2, is_limited);
        if !has_disk {
            world.notes.borrow_mut().devices.retain(|one| *one != DISK);
            world.notes.borrow_mut().may_lack_disk = true;
        }
        let mut init = usb::start_with(&world, archive(""));
        let all: Vec<_> = world.running().into_keys().collect();
        let mut is_over = false;
        for (now, later, code_2) in rounds {
            world.notes.borrow_mut().card.takes = takes;
            world.time.set(world.time.get() + 60_000);
            let mut ends: Vec<_> = later
                .iter()
                .map(|(after, index)| (*after, index.get(&all).clone(), PANICKED))
                // Its own end is the one that is tested.
                .filter(|(_, name, _)| name != "virtio-net" && !name.starts_with("usb/"))
                .collect();
            ends.extend(code_2.map(|after| (after, "random".to_owned(), NO_SOURCE)));
            world.notes.borrow_mut().ends_in_reset = ends;
            for index in now {
                let name = index.get(&all);
                if world.running().contains_key(name) {
                    end_now(&world, name, PANICKED);
                }
            }
            react(&world, &mut init);
            world.notes.borrow_mut().ends_in_reset.clear();
            is_over |= log(&world).contains("no good source");
            let running = world.running();
            for name in &all {
                let is_gone = is_over && NAMES.contains(&&**name);
                prop_assert_eq!(running.contains_key(name), !is_gone, "{}\n{}", name, log(&world));
            }
            prop_assert!(!log(&world).contains("cannot be reset"));
            // Nobody but the last driver can still have the card.
            let mut had: Vec<_> = drivers(&world);
            had.retain(|one| !freed(&world).contains(one));
            prop_assert_eq!(had.len(), usize::from(!is_over));
        }
    }
}
