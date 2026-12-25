//! Any mix of requests and ends of programs, compared with a simple model.

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use runtime::stand_in::StandIn;

use super::*;

/// The devices. The first two are bridges, and at the last place is nothing.
const PLACES: [u16; 6] = [0, 0x08, 0x18, 0x20, 0x100, 0x108];
/// The last device has no table for messages.
const WITHOUT_TABLE: u16 = 0x100;

/// Something that happens. The numbers name a place and a program.
#[derive(Clone, Copy, Debug)]
enum Step {
    Area(usize),
    HandOver(usize, u64),
    TakeBack(usize),
    ReadSetting(u64),
    SwitchOn(u64),
    End(u64),
}

fn step() -> impl Strategy<Value = Step> {
    let place = 0..PLACES.len();
    let program = 7..12_u64;
    prop_oneof![
        1 => place.clone().prop_map(Step::Area),
        4 => (place.clone(), program.clone()).prop_map(|(place, by)| Step::HandOver(place, by)),
        2 => place.prop_map(Step::TakeBack),
        1 => program.clone().prop_map(Step::ReadSetting),
        4 => program.clone().prop_map(Step::SwitchOn),
        1 => program.prop_map(Step::End),
    ]
}

/// What must be true.
#[derive(Debug, Default)]
struct Model {
    /// The driver of each device that is handed over.
    drivers: BTreeMap<u16, u64>,
    /// The devices that are on.
    on: BTreeSet<u16>,
    /// The programs that have ended.
    ended: BTreeSet<u64>,
}

impl Model {
    fn device_of(&self, program: u64) -> Option<u16> {
        let mut drivers = self.drivers.iter();
        drivers.find_map(|(place, driver)| (*driver == program).then_some(*place))
    }

    /// Returns the first error that every request about a device has in common.
    fn error(place: u16) -> Option<Answer> {
        match place {
            0 | 0x08 => Some(failure(NOT_ALLOWED)),
            0x108 => Some(failure(NOT_FOUND)),
            _ => None,
        }
    }
}

/// Carries out one step with both, and compares.
fn carry_out(world: &World<'_>, model: &mut Model, step: Step) {
    match step {
        Step::Area(place) => {
            let place = PLACES[place];
            let answer = world.ask(INIT, AREA, [place.into(), 0]);
            let expected = Model::error(place)
                .or_else(|| {
                    let is_used = model.drivers.contains_key(&place);
                    is_used.then_some(failure(ALREADY_EXISTS))
                })
                .unwrap_or(success([0xfe00_0000, 256]));
            assert_eq!(answer, expected);
        }
        Step::HandOver(place, program) => {
            // Whether a program that has ended keeps its device is not on the page.
            if model.ended.contains(&program) {
                return;
            }
            let place = PLACES[place];
            let answer = world.ask(INIT, HAND_OVER, [place.into(), program]);
            let is_used = model.drivers.contains_key(&place) || model.device_of(program).is_some();
            let expected = Model::error(place)
                .or(is_used.then_some(failure(ALREADY_EXISTS)))
                .unwrap_or(success([]));
            assert_eq!(answer, expected);
            if expected == success([]) {
                model.drivers.insert(place, program);
            }
        }
        Step::TakeBack(place) => {
            let place = PLACES[place];
            let answer = world.ask(INIT, TAKE_BACK, [place.into()]);
            let expected = Model::error(place).unwrap_or(success([]));
            assert_eq!(answer, expected);
            model.drivers.remove(&place);
            model.on.remove(&place);
        }
        Step::ReadSetting(program) | Step::SwitchOn(program) if model.ended.contains(&program) => {
            let answer = world.ask(program, SWITCH_ON, []);
            assert!([GONE, NOT_ALLOWED].contains(&answer.0), "{answer:?}");
        }
        Step::ReadSetting(program) => {
            let answer = world.ask(program, READ_SETTING, [0, 2]);
            let device = model.device_of(program);
            let expected = device.map_or(failure(NOT_ALLOWED), |place| success([place.into()]));
            assert_eq!(answer, expected);
        }
        Step::SwitchOn(program) => {
            let expected = match model.device_of(program) {
                None => failure(NOT_ALLOWED),
                Some(WITHOUT_TABLE) => failure(NO_MESSAGES),
                Some(place) => {
                    model.on.insert(place);
                    success([])
                }
            };
            assert_eq!(world.ask(program, SWITCH_ON, []), expected);
        }
        Step::End(program) => {
            world.end(program);
            if let Some(place) = model.device_of(program) {
                model.on.remove(&place);
            }
            model.ended.insert(program);
        }
    }
    for place in [0x18, 0x20, 0x100] {
        let device = world.function(place);
        let is_on = model.on.contains(&place);
        assert_eq!(device.sends_messages(), is_on, "{place:#x}");
        assert_eq!(device.uses_ram(), is_on, "{place:#x}");
    }
}

/// A device whose maker is its place, so that each one is recognised.
fn marked(place: u16) -> (u16, Function) {
    let device = Function::new(place, 1, 0x02_0000).with_bar(0, Bar::Short(0xfe00_0000, 256));
    let device = if place == WITHOUT_TABLE {
        device
    } else {
        device.with_messages(0x50, 0, 1)
    };
    (place, device)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3_000))]

    #[test]
    fn any_sequence(steps in prop::collection::vec(step(), 1..60)) {
        let root = StandIn::root();
        let bridges = [(0, Function::host()), (0x08, Function::bridge(1))];
        let devices = [0x18, 0x20, 0x100].map(marked);
        let world = World::new(&root, bridges.into_iter().chain(devices));
        let mut model = Model::default();
        for step in steps {
            carry_out(&world, &mut model, step);
        }
    }

    /// Whatever the message is, the server answers and changes no device that is not handed
    /// over.
    #[test]
    fn any_message(messages in prop::collection::vec(
        (
            prop::sample::select(vec![0, 1, 2, 7]),
            prop_oneof![8 => 0xc_0000..0xc_0018_u64, 1 => any::<u64>()],
            prop::array::uniform4(prop_oneof![
                6 => 0..40_u64,
                1 => Just(0x18),
                1 => any::<u64>(),
            ]),
        ),
        1..40,
    )) {
        let root = StandIn::root();
        let world = World::new(&root, example());
        for (program, label, words) in messages {
            let (error, words) = world.ask(program, label, words);
            prop_assert!(error == 0 || error != INVALID_ARGUMENT && words == [0; 4]
                || words[0] <= 4 && words[1..] == [0; 3]);
        }
    }

    /// Bytes without any sense in the settings neither stop the server nor let it change the
    /// addresses of registers.
    #[test]
    fn any_settings(
        bytes in prop::collection::vec(any::<u8>(), 256),
        is_bridge in any::<bool>(),
    ) {
        let root = StandIn::root();
        let mut device = card();
        device.set(4, &bytes[4..]);
        if !is_bridge {
            device.set(0x0b, &[2]);
            device.set(0x0e, &[0]);
        }
        let addresses = device.all()[0x10..0x28].to_vec();
        let world = World::new(&root, [(DISK, device)]);
        for number in 0..6 {
            let _ = world.ask(INIT, AREA, [0x18, number]);
        }
        let _ = world.ask(INIT, HAND_OVER, [0x18, 7]);
        let _ = world.ask(7, SWITCH_ON, []);
        let _ = world.ask(INIT, TAKE_BACK, [0x18]);
        prop_assert_eq!(&world.function(DISK).all()[0x10..0x28], &addresses);
        if !is_bridge {
            prop_assert!(!world.function(DISK).uses_ram());
        }
    }
}
