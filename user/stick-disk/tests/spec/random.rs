//! Everything together, at random moments.
//!
//! The [judge](crate::judge) is the model: it knows what each block can hold, and the stick asks it
//! after every step. Here, a second small model says which stick must be chosen.
//!
//! `STICK_DISK_FIRST` and `STICK_DISK_SEEDS` choose the first seed and how many there are. Every
//! world leaves about 1 MiB of memory behind, so 2,000 seeds at once are enough.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use protocol::disk::{DISK_FAILED, Request};
use protocol::{Error, TypedRequest};
use stick_disk::{ALARM, End, GONE};

use crate::driver::{Driver, Habits, Handle};
use crate::files::{Files, ask};
use crate::finding::photos;
use crate::image::{HOME_BLOCKS, Image};
use crate::judge::Judge;
use crate::stick::*;
use crate::world::{MS, Random, World, boot_disk, partition, run_with};

/// What a stick is, before the decision.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Home,
    Photos,
    NoDisk,
    NoCard,
    Broken,
    Huge,
    Copy,
    BadSector,
    NeverReady,
}

impl Kind {
    /// Returns whether it fits. `None` if nobody can know that.
    fn fits(self) -> Option<bool> {
        match self {
            Self::Home | Self::Copy => Some(true),
            Self::BadSector | Self::NeverReady => None,
            _ => Some(false),
        }
    }

    /// Returns about how many thousandths of a second the look at it takes.
    fn time(self) -> u64 {
        match self {
            Self::NoCard => 2_000,
            Self::NeverReady => 5_000,
            _ => 0,
        }
    }

    fn make(self, random: &mut Random, judge: &Judge) -> Stick {
        let sector = random.pick(&[512, 4096]);
        let mut image = Image::new(sector);
        if self == Self::Broken {
            match random.below(5) {
                0 => image.header_error = 1,
                1 => image.list_error = 1,
                2 => image.kinds[1] = 0x83,
                3 => image.home().last = image.sectors - 1,
                _ => image.parts[0].last += 1,
            }
        }
        if self == Self::Huge {
            image = Image::with_sectors(512, (1 << 32) + random.between(0, 1 << 20));
        }
        let mut stick = match self {
            Self::Photos => photos(judge),
            _ => Stick::new(&image, self == Self::Home, judge),
        };
        match self {
            Self::NoDisk => stick.kind = random.pick(&[5, 0x1f, 1]),
            Self::NoCard => stick.card_after = None,
            Self::BadSector => {
                stick.bad_sectors = {
                    let first = random.pick(&[0, 1, 2]);
                    first..first + 1
                }
            }
            Self::NeverReady => stick.ready_after = None,
            _ => {}
        }
        stick.seed(random.next());
        stick.counts_wrong = random.one_in(5);
        stick.refuses_missing = random.one_in(2);
        stick.has_modes = !random.one_in(5);
        stick.tells_of_reset = random.one_in(2);
        stick.loses_at_reset = !random.one_in(4);
        if self == Self::Home {
            stick.cache = random.pick(&[
                Cache::Works,
                Cache::Works,
                Cache::Works,
                Cache::Works,
                Cache::Unknown,
                Cache::Hangs,
                Cache::Refuses,
            ]);
            // Something small goes wrong before the decision.
            if stick.cache == Cache::Works && random.one_in(3) {
                let format = random.pick(&[0x71, 0x73]);
                let trouble = random.pick(&[
                    Trouble::Fail(RESTARTED),
                    Trouble::Fail(OTHER_ATTENTION),
                    Trouble::Hang(Part::Status),
                    Trouble::Slow(Part::Status, 2_500),
                    Trouble::Slow(Part::Status, 3_500),
                    Trouble::RefuseCommand,
                    Trouble::Line(Part::Status),
                    Trouble::Deferred(format, (3, 0x0c)),
                ]);
                stick.fail(SYNCHRONIZE, 0, 1, trouble);
            }
        }
        stick
    }
}

/// What a seed means for the search.
struct Plan {
    drivers: usize,
    /// The sticks, each with its driver.
    sticks: Vec<(Kind, usize)>,
    /// When each driver says that it has looked. `None` if it never does.
    looks: Vec<Option<u64>>,
    /// Whether a driver ends before that.
    ends: bool,
}

impl Plan {
    fn new(random: &mut Random) -> Self {
        let drivers = random.below(3) + 1;
        let mut sticks = Vec::new();
        let is_calm = !random.one_in(4);
        let harmless = [
            Kind::Photos,
            Kind::NoDisk,
            Kind::NoCard,
            Kind::Broken,
            Kind::Huge,
        ];
        let bad = [Kind::Copy, Kind::BadSector, Kind::NeverReady];
        for _ in 0..random.below(4) {
            sticks.push((random.pick(&harmless), random.below(drivers)));
        }
        if is_calm || random.one_in(2) {
            sticks.insert(
                random.below(sticks.len() + 1),
                (Kind::Home, random.below(drivers)),
            );
        }
        if !is_calm && random.one_in(2) {
            sticks.insert(
                random.below(sticks.len() + 1),
                (random.pick(&bad), random.below(drivers)),
            );
        }
        // A single copy is as good as the original.
        if !sticks.iter().any(|(kind, _)| *kind == Kind::Home) {
            for (kind, _) in sticks.iter_mut().filter(|(kind, _)| *kind == Kind::Copy) {
                *kind = Kind::Home;
            }
        }
        let looks = (0..drivers).map(|_| match random.below(if is_calm { 8 } else { 12 }) {
            0..=5 => Some(random.between(0, 50)),
            6 | 7 => Some(random.between(0, 15_000)),
            8 => Some(random.between(15_000, 25_000)),
            9 => None,
            _ => Some(0),
        });
        Self {
            drivers,
            looks: looks.collect(),
            sticks,
            ends: !is_calm && random.one_in(6),
        }
    }

    /// Returns whether a stick must be chosen. `None` if it depends on a few milliseconds.
    fn is_chosen(&self) -> Option<bool> {
        let results: Vec<_> = self.sticks.iter().map(|(kind, _)| kind.fits()).collect();
        let count = results.iter().filter(|fits| **fits == Some(true)).count();
        let is_clear = results.iter().all(Option::is_some);
        let looking: u64 = self.sticks.iter().map(|(kind, _)| kind.time()).sum();
        let last = self.looks.iter().map(|look| look.unwrap_or(u64::MAX)).max();
        // A stick can arrive at the end of this time only.
        let time = last.unwrap().saturating_add(looking);
        if self.ends || count != 1 || !is_clear || last > Some(20_100) {
            Some(false)
        } else if time < 19_000 {
            Some(true)
        } else {
            None
        }
    }
}

/// Lets things go wrong, one after another, until somebody says that it is enough.
async fn make_trouble(
    world: World,
    drivers: Vec<Driver>,
    owner: usize,
    home: Handle,
    mut random: Random,
    is_enough: Rc<Cell<bool>>,
) {
    let pause = random.pick(&[3, 30, 300, 3_000]);
    // Most of the worlds keep their stick until the end.
    let can_end = random.one_in(3);
    let now = || world.now();
    while !is_enough.get() {
        let time = random.between(0, pause);
        world.sleep(time).await;
        if is_enough.get() {
            return;
        }
        match random.below(24) {
            0 => home.borrow_mut().restart(now()),
            1 => {
                let format = random.pick(&[0x71, 0x73]);
                home.borrow_mut().defer(now(), format, (3, 0x0c));
            }
            2 => {
                let mut stick = home.borrow_mut();
                stick.lose_cache();
                stick.attend(now(), OTHER_ATTENTION);
            }
            3..=13 => fail_somewhere(&home, &mut random),
            14 => world.disturb(random.pick(&[ALARM, GONE, ALARM | GONE])),
            15 => {
                let length = random.pick(&[1, 20, 500, 3_000]);
                world.stop_clock(now(), now() + length * MS);
            }
            16 => {
                let driver = &drivers[owner];
                driver.set_silent(true);
                let time = random.pick(&[1, 100, 2_000, 9_000]);
                world.sleep(time).await;
                driver.set_silent(false);
            }
            17 | 18 => {
                // Another stick arrives, or a copy.
                let mut other = Stick::new(&Image::new(512), false, world.judge());
                other.seed(random.next());
                let other = Rc::new(RefCell::new(other));
                assert!(!random.pick_ref(&drivers).offer(&other).await);
                assert_eq!(other.borrow().orders, 0);
            }
            19 => {
                // Programs that ask for something that they cannot get.
                assert!(ask(&world, 90, Request::Describe).await.is_ok());
                let answer = ask(&world, 90, Request::Flush).await;
                assert_eq!(answer, Err(Error::NotAllowed));
                world.send_raw(90, Request::Size.encode());
            }
            20 if can_end => {
                let mut image = Image::new(home.borrow().sector_size());
                image.disk[3] ^= 1;
                home.borrow_mut().swap_later(image.build());
            }
            21 if can_end => {
                let card = Image::new(home.borrow().sector_size()).build();
                home.borrow_mut().change_card(now(), card);
            }
            22 if can_end => drivers[owner].pull(&home),
            23 if can_end => drivers[owner].end(),
            _ => {}
        }
        if world.judge().dead().is_some() || home.borrow().is_gone {
            return;
        }
    }
}

/// Arms the stick with one more fault.
fn fail_somewhere(home: &Handle, random: &mut Random) {
    let mut stick = home.borrow_mut();
    let code = random.pick(&[
        READ,
        READ,
        WRITE,
        WRITE,
        WRITE,
        SYNCHRONIZE,
        SYNCHRONIZE,
        READ_TABLE,
        REQUEST_SENSE,
    ]);
    let part = random.pick(&[Part::Command, Part::Data, Part::Status]);
    let sense = random.pick(&[
        RESTARTED,
        RESTARTED,
        OTHER_ATTENTION,
        (3, 0x0c),
        UNREADABLE,
        (4, 0),
        NOT_READY_YET,
    ]);
    let mut trouble = match random.below(16) {
        0 | 1 => Trouble::Line(part),
        2 | 3 => Trouble::Lost(part),
        4 | 5 => Trouble::Fail(sense),
        6 => Trouble::Deferred(random.pick(&[0x71, 0x73]), (3, 0x0c)),
        7 => Trouble::Hang(part),
        8 => Trouble::Slow(part, random.between(1, 12_000)),
        9 => Trouble::RefuseCommand,
        10 => Trouble::RefuseStatus(random.below(2) + 1),
        11 => Trouble::Status(random.pick(&[2, 3, 0x80])),
        12 => Trouble::StatusLength(random.below(12) + 1),
        13 => random.pick(&[Trouble::WrongSignature, Trouble::WrongNumber]),
        14 => Trouble::RefuseData(
            random.below(20) * 512,
            random.pick(&[None, Some(UNREADABLE)]),
        ),
        // Nobody notices that at a stick that has always counted wrong.
        _ if stick.counts_wrong => Trouble::Line(part),
        _ => Trouble::Less(random.below(9_000) + 1),
    };
    let has_data = code != SYNCHRONIZE;
    if !has_data {
        // Nothing moves here but the command and its status.
        let is_plain = matches!(trouble, Trouble::RefuseData(..) | Trouble::Less(_));
        if is_plain || part == Part::Data {
            trouble = Trouble::Lost(Part::Status);
        }
    }
    let times = if random.one_in(12) { 2 } else { 1 };
    stick.fail(code, random.below(3), times, trouble);
}

/// Uses the disk as the protocol allows, until it has done enough.
async fn use_disk(files: Files, mut random: Random, steps: usize, has_ended: Rc<Cell<bool>>) {
    // Few blocks, so that writes often meet.
    let start = random.between(0, HOME_BLOCKS - 40);
    for _ in 0..steps {
        let free: Vec<u64> = (0..8).filter(|place| files.is_free(*place)).collect();
        let taken = files.taken();
        let first = start + random.between(0, 24);
        let count = random.pick(&[1, 1, 2, 7, 16]);
        match random.below(12) {
            0..=3 if !free.is_empty() => {
                let _ = files.begin_write(first, count, random.pick(&free)).await;
            }
            4 | 5 if !free.is_empty() => {
                let _ = files.begin_read(first, count, random.pick(&free)).await;
            }
            6..=8 if !taken.is_empty() => {
                let _ = files.finish(random.pick(&taken)).await;
            }
            9 => {
                let _ = files.flush().await;
            }
            10 => break_rules(&files, &mut random).await,
            _ => {
                let time = random.pick(&[0, 1, 10, 200]);
                files.world.sleep(time).await;
            }
        }
    }
    for place in files.taken() {
        let _ = files.finish(place).await;
    }
    has_ended.set(true);
    files.world.poke();
}

/// Asks for something that is always wrong. It must not change anything.
async fn break_rules(files: &Files, random: &mut Random) {
    let (first, count, place) = match random.below(4) {
        0 => (HOME_BLOCKS - random.between(0, 5), 16, random.between(0, 7)),
        1 => (random.next() | 1 << 40, 1, random.between(0, 7)),
        2 => (0, random.pick(&[0, 17, u64::MAX]), random.between(0, 9)),
        _ => (0, 1, random.pick(&[8, 9, u64::MAX])),
    };
    let request = if random.one_in(2) {
        Request::BeginWrite {
            first,
            count,
            place,
        }
    } else {
        Request::BeginRead {
            first,
            count,
            place,
        }
    };
    assert!(files.ask(request).await.is_err(), "{request:?} begins");
}

impl Random {
    fn pick_ref<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.below(all.len())]
    }
}

fn run_seed(seed: u64) {
    let mut random = Random::new(seed);
    let plan = Plan::new(&mut random);
    let wanted = random.pick(&[boot_disk(), partition()]);
    let expected = plan.is_chosen();
    let count = plan.drivers;
    let sticks = Rc::new(RefCell::new(Vec::new()));
    let all = sticks.clone();
    let over = run_with(wanted, count, |world| {
        let drivers: Vec<Driver> = (0..count as u64)
            .map(|index| {
                let driver = Driver::new(&world, 51 + index);
                let lies = random.pick(&[None, None, Some(300)]);
                let habits = Habits {
                    delay: random.pick(&[0, 0, 1, 4]),
                    mistakes: random.pick(&[None, Some(10)]),
                    lies: None,
                    notices_after: random.pick(&[0, 1, 50]),
                };
                driver.behave(habits, random.next());
                // Before the decision, a lie can make a stick unknown.
                let (liar, clock) = (driver.clone(), world.clone());
                let seed = random.next();
                world.spawn(async move {
                    clock.offered().await;
                    liar.behave(Habits { lies, ..habits }, seed);
                });
                driver
            })
            .collect();
        let mut home = None;
        for (kind, driver) in &plan.sticks {
            let stick = kind.make(&mut random, world.judge());
            let handle = drivers[*driver].plug(stick);
            if *kind == Kind::Home {
                home = Some((handle.clone(), *driver));
            }
            all.borrow_mut().push((*kind, handle));
        }
        for (driver, look) in drivers.iter().zip(plan.looks.clone()) {
            let (driver, clock) = (driver.clone(), world.clone());
            if let Some(time) = look {
                world.spawn(async move {
                    clock.sleep(time).await;
                    driver.look();
                });
            }
        }
        if plan.ends {
            // Once it is connected, but before it has looked.
            let (driver, clock) = (drivers[0].clone(), world.clone());
            world.spawn(async move {
                clock.sleep(0).await;
                driver.end();
            });
        }
        main_part(world, drivers, home, random)
    });
    let is_chosen = over.world.judge().offered().is_some();
    if let Some(expected) = expected {
        assert_eq!(
            is_chosen,
            expected,
            "{:?}\n{:#?}",
            plan.sticks,
            over.world.lines()
        );
    }
    assert_eq!(over.end, (!is_chosen).then_some(End::NoStick));
    for (kind, handle) in sticks.borrow().iter() {
        let stick = handle.borrow();
        if *kind == Kind::Home {
            // The last power cut.
            drop(stick);
            handle.borrow_mut().lose_cache();
        } else {
            assert_eq!(stick.count(WRITE) + stick.count(SYNCHRONIZE), 0);
        }
    }
}

async fn main_part(
    world: World,
    drivers: Vec<Driver>,
    home: Option<(Handle, usize)>,
    mut random: Random,
) {
    world.offered().await;
    let (home, owner) = home.expect("it has chosen a stick that nobody has offered");
    let is_enough = Rc::new(Cell::new(false));
    // Some worlds are calm, and there everything must work.
    if !random.one_in(6) {
        let random = Random::new(random.next());
        let (other, stick, drivers) = (world.clone(), home.clone(), drivers.clone());
        let trouble = make_trouble(other, drivers, owner, stick, random, is_enough.clone());
        world.spawn(trouble);
    }
    let mut number = 60;
    for _ in 0..random.below(3) + 1 {
        let files = Files::connect(&world, number, &home).await.unwrap();
        let steps = random.between(1, 60) as usize;
        let has_ended = Rc::new(Cell::new(false));
        let work = use_disk(files, Random::new(random.next()), steps, has_ended.clone());
        world.spawn(work);
        // Some end in the middle of a request.
        let limit = random
            .one_in(2)
            .then(|| world.now() + random.between(0, 2_000) * MS);
        world.until(limit, || has_ended.get()).await;
        world.end(number);
        number += 1;
    }
    is_enough.set(true);
    home.borrow_mut().stop_failing();
    let honest = Habits {
        delay: 0,
        mistakes: None,
        lies: None,
        notices_after: 0,
    };
    drivers[owner].behave(honest, 1);
    // In the end, everything works again, or the stick is gone for good.
    let files = Files::connect(&world, number, &home).await.unwrap();
    for attempt in 0.. {
        if files.write(3, 5).await.is_ok() && files.flush().await.is_ok() {
            break;
        }
        if world.count_lines("is gone") > 0 {
            assert_eq!(files.flush().await, Err(DISK_FAILED));
            assert!(files.size().await.is_err());
            return;
        }
        assert!(
            attempt < 12,
            "it never works again\n{}",
            world.judge().story()
        );
    }
    assert!(
        world.judge().dead().is_none(),
        "it uses a stick that is gone"
    );
    files.read(0, 16).await.unwrap();
}

/// Everything at once, with many seeds.
#[test]
fn everything_together() {
    let number = |name: &str| std::env::var(name).ok().and_then(|text| text.parse().ok());
    let first: u64 = number("STICK_DISK_FIRST").unwrap_or(0);
    let count: u64 = number("STICK_DISK_SEEDS").unwrap_or(1_000);
    let threads: Vec<_> = (0..4)
        .map(|part| {
            std::thread::spawn(move || {
                for seed in (first..first + count).filter(|seed| seed % 4 == part) {
                    let result = std::panic::catch_unwind(|| run_seed(seed));
                    assert!(result.is_ok(), "the seed {seed} has failed");
                }
            })
        })
        .collect();
    let results: Vec<_> = threads
        .into_iter()
        .map(std::thread::JoinHandle::join)
        .collect();
    assert!(results.iter().all(Result::is_ok));
}
