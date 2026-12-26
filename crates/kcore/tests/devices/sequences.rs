//! Random programs, compared with the model after every call and every step of the IOMMU.
//!
//! The first program has four Untypeds of 64 KiB, four DeviceSpaces, some Pages and PageTables,
//! and a CapTable that sometimes dies. It works on few slots, so capabilities are copied, moved,
//! revoked and made again all the time, and RAM is used again quickly.

use std::hash::{BuildHasher, Hasher, RandomState};

use crate::fault::Fault;
use crate::intel;
use crate::numbers::*;
use crate::os::{GOOD_PAGES, Os, Subject, TRIED_PLACES};

/// The Untypeds that are revoked and used again.
const UNTYPEDS: [u64; 4] = [10, 11, 12, 13];
const SPACES: [u64; 6] = [20, 21, 22, 23, 24, 25];
const PAGES: [u64; 8] = [30, 31, 32, 33, 34, 35, 36, 37];
const TABLES: [u64; 10] = [40, 41, 42, 43, 44, 45, 46, 47, 48, 49];
/// A CapTable with 7 slots.
const INNER: u64 = 50;
/// Two parts of Devices.
const PARTS: [u64; 2] = [51, 52];
const NUMBERS: [u64; 3] = [128, 135, 175];
const AREA: Area = (0x0040, 0x3f_f000, 2);

/// Chooses a slot. Some lie in the inner table.
fn slot(dice: &mut Dice, all: &[u64]) -> u64 {
    if dice.once_in(6) {
        INNER << 32 | (1 + dice.below(7))
    } else {
        dice.one_of(all)
    }
}

/// Chooses one of these that is empty, if there is one.
fn free(os: &Os, dice: &mut Dice, all: &[u64]) -> u64 {
    let empty = |slot: &&u64| os.model.is_empty(**slot);
    let empty: Vec<u64> = all.iter().filter(empty).copied().collect();
    if empty.is_empty() || dice.once_in(20) {
        slot(dice, all)
    } else {
        dice.one_of(&empty)
    }
}

/// Chooses one of these that is not empty, if there is one.
fn used(os: &Os, dice: &mut Dice, all: &[u64]) -> u64 {
    let used = |slot: &&u64| !os.model.is_empty(**slot);
    let used: Vec<u64> = all.iter().filter(used).copied().collect();
    if used.is_empty() || dice.once_in(8) {
        slot(dice, all)
    } else {
        dice.one_of(&used)
    }
}

fn place(dice: &mut Dice) -> u64 {
    if dice.once_in(8) {
        dice.one_of(&[AREA.0, AREA.0, AREA.0, intel::GRAPHICS])
            .into()
    } else {
        dice.one_of(&TRIED_PLACES).into()
    }
}

/// Which spaces a sequence uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spaces {
    OfDevices,
    /// The same with IOMMUs of Intel, on one of the computers of [`intel::scenes`].
    AtIntel(usize),
    /// AddressSpaces instead, and no call that needs an IOMMU or Devices. This compares all of
    /// the model but the devices with the core.
    OfPrograms,
}

impl Spaces {
    /// Changes a call, or leaves it out.
    fn adapt(self, number: u64, mut arguments: Vec<u64>) -> Option<(u64, Vec<u64>)> {
        if self == Self::OfPrograms {
            let needs_devices = matches!(number, CONNECT_DEVICE | MESSAGE_OF | NARROW);
            if needs_devices || arguments[0] == DEVICES {
                return None;
            }
            if number == RETYPE && arguments[1] == DEVICE_SPACE {
                arguments[1] = ADDRESS_SPACE;
            }
        }
        Some((number, arguments))
    }
}

/// How many calls a sequence makes.
const LENGTH: u32 = if cfg!(miri) { 30 } else { 120 };

/// Chooses a call. Returns its number and its arguments.
fn choose(os: &Os, dice: &mut Dice) -> (u64, Vec<u64>) {
    // Few addresses, so that most of them have their tables soon.
    let address = |dice: &mut Dice| {
        if dice.once_in(3) {
            dice.one_of(&GOOD_PAGES)
        } else {
            dice.one_of(&GOOD_PAGES[2..4])
        }
    };
    match dice.below(100) {
        0..=9 => {
            let (kind, slots) = dice.one_of(&[
                (DEVICE_SPACE, &SPACES[..]),
                (PAGE, &PAGES),
                (PAGE_TABLE, &TABLES),
                (PAGE_TABLE, &TABLES),
            ]);
            let target = free(os, dice, slots);
            (RETYPE, vec![dice.one_of(&UNTYPEDS), kind, 0, 1, target])
        }
        10..=11 => (RETYPE, vec![dice.one_of(&UNTYPEDS), CAP_TABLE, 9, 1, INNER]),
        12..=31 => {
            let table = used(os, dice, &TABLES);
            (
                MAP_TABLE,
                vec![table, used(os, dice, &SPACES), address(dice)],
            )
        }
        32..=51 => {
            let page = used(os, dice, &PAGES);
            let access = dice.one_of(&[READ, READ | WRITE, READ | WRITE]);
            let space = used(os, dice, &SPACES);
            (MAP_PAGE, vec![page, space, address(dice), access])
        }
        52..=63 => {
            let space = if dice.once_in(6) {
                0
            } else {
                used(os, dice, &SPACES)
            };
            let devices = dice.one_of(&[DEVICES, DEVICES, PARTS[0], PARTS[1]]);
            (CONNECT_DEVICE, vec![devices, place(dice), space])
        }
        64..=69 => {
            let number = dice.one_of(&NUMBERS);
            (MESSAGE_OF, vec![INTERRUPTS, number, DEVICES, place(dice)])
        }
        70..=75 => {
            let slots = dice.one_of(&[&SPACES[..], &PAGES, &PAGES]);
            let source = used(os, dice, slots);
            let rights = dice.one_of(&[READ, READ | WRITE, 7]);
            (COPY, vec![source, free(os, dice, slots), rights, 0])
        }
        76..=80 => {
            let slots = dice.one_of(&[&SPACES[..], &PAGES, &TABLES]);
            (MOVE, vec![slot(dice, slots), free(os, dice, slots)])
        }
        81..=85 => {
            let slots = dice.one_of(&[&PAGES[..], &TABLES]);
            (UNMAP, vec![slot(dice, slots)])
        }
        86..=91 => {
            let slots = dice.one_of(&[&SPACES[..], &PAGES, &TABLES, &[INNER], &PARTS]);
            (DELETE, vec![slot(dice, slots)])
        }
        92..=96 => {
            let slots = dice.one_of(&[&SPACES[..], &SPACES, &PAGES, &PAGES, &UNTYPEDS, &[DEVICES]]);
            let wanted = slot(dice, slots);
            // What is left then is open.
            if os.model.may_lose_itself(wanted) {
                (UNMAP, vec![wanted])
            } else {
                (REVOKE, vec![wanted])
            }
        }
        _ => {
            let first = dice.one_of(&[0, 24, 25, 0x100]);
            let count = dice.one_of(&[1, 10, 0x1000]);
            (NARROW, vec![DEVICES, dice.one_of(&PARTS), first, count])
        }
    }
}

/// Most sequences begin with these calls, so that a device can soon reach something.
fn beginning() -> Vec<(u64, Vec<u64>)> {
    let mut calls = vec![(RETYPE, vec![POOL, UNTYPED, 16, 4, UNTYPEDS[0]])];
    let objects = [
        (DEVICE_SPACE, 2, SPACES[0]),
        (PAGE, 3, PAGES[0]),
        (PAGE_TABLE, 4, TABLES[0]),
    ];
    calls.extend(
        { objects.into_iter().zip(UNTYPEDS) }
            .map(|((kind, count, first), untyped)| (RETYPE, vec![untyped, kind, 0, count, first])),
    );
    calls.extend(
        { TABLES[..3].iter() }.map(|table| (MAP_TABLE, vec![*table, SPACES[0], GOOD_PAGES[2]])),
    );
    calls.push((CONNECT_DEVICE, vec![DEVICES, 24, SPACES[0]]));
    calls
}

fn scene_with_area() -> Scene {
    Scene {
        areas: vec![AREA],
        ..Scene::with_iommu()
    }
}

/// Runs one sequence. What is wrong comes with everything that is needed to repeat it.
pub fn sequence(
    seed: u64,
    spaces: Spaces,
    subject: Subject,
    fault: Option<Fault>,
) -> Result<(), String> {
    let mut dice = Dice(seed);
    let scene = match spaces {
        Spaces::OfDevices => scene_with_area(),
        Spaces::AtIntel(computer) => intel::scenes(&scene_with_area()).swap_remove(computer),
        Spaces::OfPrograms => Scene::without_iommu(),
    };
    let mut os = Os::boot(&scene, subject, fault);
    let mut log = Vec::new();
    let mut run = |os: &mut Os, number: u64, arguments: Vec<u64>, steps| {
        let Some((number, arguments)) = spaces.adapt(number, arguments) else {
            return Ok(0);
        };
        log.push(format!("{number} {arguments:x?}"));
        let result = os.try_to_call(number, &arguments, steps);
        result.map_err(|problem| {
            let first = log.len().saturating_sub(40);
            let calls = log[first..].join("\n");
            format!("KCORE_SEED={seed} {spaces:?}\n{calls}\n\n{problem}")
        })
    };
    let start = beginning();
    // Some begin with nothing but the four Untypeds.
    let count = if dice.once_in(4) { 1 } else { start.len() };
    for (number, arguments) in start.into_iter().take(count) {
        run(&mut os, number, arguments, 1000)?;
    }
    for _ in 0..LENGTH {
        if dice.once_in(20) {
            let swept = os.try_to_sweep();
            swept.map_err(|problem| format!("KCORE_SEED={seed} {spaces:?}\nsweep: {problem}"))?;
            continue;
        }
        let (number, arguments) = choose(&os, &mut dice);
        let steps = dice.one_of(&[1, 3, 1000]);
        run(&mut os, number, arguments, steps)?;
    }
    Ok(())
}

fn number(name: &str) -> Option<u64> {
    let text = std::env::var(name).ok()?;
    Some(text.parse().expect("a number"))
}

/// Runs many sequences, or the one that `KCORE_SEED` names.
fn run_many(spaces: Spaces, subject: Subject, count: u64) {
    if let Some(seed) = number("KCORE_SEED") {
        sequence(seed, spaces, subject, None).unwrap_or_else(|problem| panic!("{problem}"));
        return;
    }
    let mut seeds = Dice(RandomState::new().build_hasher().finish());
    for _ in 0..number("KCORE_CASES").unwrap_or(if cfg!(miri) { 1 } else { count }) {
        let seed = seeds.below(u64::MAX);
        // Some checks panic in the middle. Without the seed, nobody could repeat that.
        let result = std::panic::catch_unwind(|| sequence(seed, spaces, subject, None));
        let result = result.unwrap_or_else(|_| Err(format!("KCORE_SEED={seed} {spaces:?}")));
        result.unwrap_or_else(|problem| panic!("{problem}"));
    }
}

/// The model, the stand-in and the paper IOMMU agree.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn the_stand_in_behaves_like_the_page() {
    run_many(Spaces::OfDevices, Subject::Pretend, 20);
}

/// The core does what the pages say.
#[test]
fn the_core_behaves_like_the_page() {
    run_many(Spaces::OfDevices, Subject::Core, 60);
}

/// The same with IOMMUs of Intel. A seed counts only for one of the computers.
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn the_stand_in_behaves_like_the_page_at_intel() {
    for computer in 0..3 {
        run_many(Spaces::AtIntel(computer), Subject::Pretend, 8);
    }
}

#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn the_core_behaves_like_the_page_at_intel() {
    for computer in 0..3 {
        run_many(Spaces::AtIntel(computer), Subject::Core, 6);
    }
}

/// The core and the model agree about capabilities, objects and tables. This needs nothing of
/// what `kcore` does for devices, so a mistake that it finds has another reason.
#[test]
fn the_core_and_the_model_agree_about_programs() {
    run_many(Spaces::OfPrograms, Subject::Core, 40);
}

/// The sequences are worth something: devices reach Pages in most of them, and calls succeed.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn sequences_reach_something() {
    let scene = Scene::with_iommu();
    let mut reached = 0;
    let mut succeeded = [0_u32; 40];
    for seed in 0..20 {
        let mut dice = Dice(seed);
        let mut os = Os::boot(&scene, Subject::Pretend, None);
        for (number, arguments) in beginning() {
            os.does(number, &arguments);
        }
        for _ in 0..120 {
            let (number, arguments) = choose(&os, &mut dice);
            if os.call(number, &arguments) == 0 {
                succeeded[usize::try_from(number).unwrap()] += 1;
            }
            let targets = TRIED_PLACES.map(|place| {
                let mut pages = GOOD_PAGES.iter();
                pages.any(|page| os.model.target(place, *page).is_some())
            });
            reached += u32::from(targets.contains(&true));
        }
    }
    assert!(reached > 600, "only after {reached} of 2,400 calls");
    for call in [
        RETYPE,
        COPY,
        MOVE,
        DELETE,
        REVOKE,
        MAP_PAGE,
        MAP_TABLE,
        UNMAP,
        MESSAGE_OF,
        CONNECT_DEVICE,
    ] {
        let count = succeeded[usize::try_from(call).unwrap()];
        assert!(count >= 20, "call {call} succeeded only {count} times");
    }
}
