//! Any controller, any devices that come and go at any time, and a model that says what must be
//! true at the end.

use std::collections::{BTreeMap, BTreeSet};

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;

use crate::bus::{Device, MS, Packet, Place, Reply, Speed, Step};
use crate::controller::{Before, Firmware, Shape, Trouble, Ways};
use crate::world::Computer;

/// Something that somebody does with the devices.
#[derive(Clone, Debug)]
enum Act {
    Wait(u64),
    /// Plugs in a hub at this root port.
    Hub(u8, Speed, bool),
    /// Plugs in a keyboard at a root port, or behind a hub. Some requests to it fail.
    Keyboard(u8, u8, Speed, Vec<(Step, Reply)>),
    /// Pulls out what is at this place.
    Pull(u8, u8),
    /// Presses some of the three keys of this keyboard, after so many errors.
    Press(u8, u8, u8, u8),
}

/// The place with these two numbers. 0 stands for the root port itself.
fn place(port: u8, behind: u8) -> Place {
    if behind == 0 {
        vec![port]
    } else {
        vec![port, behind]
    }
}

/// The report of a keyboard with these of its keys. Every place has keys of its own, so nobody can
/// mix them up.
fn report(place: &Place, which: u8) -> Vec<u8> {
    let first = 4 + 16 * (place[0] - 1) + 4 * place.get(1).copied().unwrap_or(0);
    let key = |bit: u8| {
        if which >> bit & 1 != 0 {
            first + bit
        } else {
            0
        }
    };
    vec![0, 0, key(0), key(1), key(2), 0, 0, 0]
}

fn act() -> impl Strategy<Value = Act> {
    let speed = || select(vec![Speed::Low, Speed::Full, Speed::High]);
    let step = select(vec![
        Step::Address,
        Step::First8,
        Step::Description,
        Step::Configuration,
        Step::Configure,
        Step::Protocol,
    ]);
    let reply = select(vec![Reply::Stall, Reply::Silent, Reply::Hang]);
    let faults = prop_oneof![2 => Just(Vec::new()), 1 => vec((step, reply), 1..=2)];
    let hub = (
        1..=4_u8,
        select(vec![Speed::Full, Speed::High]),
        any::<bool>(),
    );
    prop_oneof![
        3 => prop_oneof![0..200_u64, 0..2_000_u64].prop_map(Act::Wait),
        1 => hub.prop_map(|(port, speed, is_multi)| Act::Hub(port, speed, is_multi)),
        3 => (1..=4_u8, 0..=3_u8, speed(), faults)
            .prop_map(|(port, behind, speed, faults)| Act::Keyboard(port, behind, speed, faults)),
        2 => (1..=4_u8, 0..=3_u8).prop_map(|(port, behind)| Act::Pull(port, behind)),
        4 => (1..=4_u8, 0..=3_u8, 0..8_u8, 0..=2_u8)
            .prop_map(|(port, behind, which, errors)| Act::Press(port, behind, which, errors)),
    ]
}

fn shape() -> impl Strategy<Value = Shape> {
    let ways = select(vec![Ways::MsiX, Ways::MsiXApart, Ways::Msi, Ways::Both]);
    let firmware = select(vec![
        Firmware::Unknown,
        Firmware::Away,
        Firmware::LetsGo(30 * MS),
    ]);
    let before = select(vec![Before::Stopped, Before::Running, Before::Broken]);
    let scratchpad = select(vec![0, 1, 6, 33, 128_u16]);
    let numbers = (scratchpad, 17..=255_u8, 0..3_u8);
    (ways, firmware, before, numbers, any::<[bool; 4]>()).prop_map(
        |(ways, firmware, before, (scratchpad, slots, gap), flags)| Shape {
            ways,
            firmware,
            before,
            scratchpad,
            slots,
            has_wide_contexts: flags[0],
            takes_64_bits: flags[1],
            counts_down: flags[2],
            has_power: flags[3],
            ports: 8 + gap,
            usb2: vec![(1, 4)],
            usb3: vec![(5 + gap, 4)],
            ..Shape::default()
        },
    )
}

/// What the test knows about the devices.
#[derive(Default)]
struct Model {
    /// All devices, and whether they are hubs.
    devices: BTreeMap<Place, bool>,
    /// What each keyboard has reported last.
    held: BTreeMap<Place, u8>,
}

impl Model {
    fn act(&mut self, act: &Act, computer: &mut Computer) {
        match act {
            Act::Wait(time) => computer.run(*time),
            Act::Hub(port, speed, is_multi) => {
                let place = vec![*port];
                if self.devices.contains_key(&place) {
                    return;
                }
                let hub = if *is_multi && *speed == Speed::High {
                    Device::multi_hub(3)
                } else {
                    Device::hub(*speed, 3)
                };
                computer.plug(&place, hub);
                self.devices.insert(place, true);
            }
            Act::Keyboard(port, behind, speed, faults) => {
                let place = place(*port, *behind);
                let has_hub = *behind == 0 || self.devices.get(&vec![*port]) == Some(&true);
                if self.devices.contains_key(&place) || !has_hub {
                    return;
                }
                let hub = if *behind == 0 {
                    Speed::High
                } else {
                    computer.get().controller.bus.device(&[*port]).speed
                };
                // Behind a slower hub, a fast device is a slower one too.
                let speed = if hub == Speed::Full && *speed == Speed::High {
                    Speed::Full
                } else {
                    *speed
                };
                let packet = if speed == Speed::High { 64 } else { 8 };
                let mut keyboard = Device::keyboard_with(speed, packet, 8, 4);
                for (step, reply) in faults {
                    keyboard = keyboard.fails(*step, 1, reply.clone());
                }
                computer.plug(&place, keyboard);
                self.devices.insert(place, false);
            }
            Act::Pull(port, behind) => {
                let place = place(*port, *behind);
                if self.devices.contains_key(&place) {
                    computer.pull(&place);
                    self.devices.retain(|other, _| !other.starts_with(&place));
                    self.held.retain(|other, _| !other.starts_with(&place));
                }
            }
            Act::Press(port, behind, which, errors) => {
                let place = place(*port, *behind);
                let is_ready = self.devices.get(&place) == Some(&false)
                    && computer.is_in_use(&place)
                    && computer.get().controller.bus.is_reachable(&place);
                if !is_ready {
                    return;
                }
                let mut world = computer.get();
                for _ in 0..*errors {
                    let queue = &mut world.controller.bus.device(&place).queue;
                    queue.push_back(Packet::Silent);
                }
                world.report(&place, &report(&place, *which));
                self.held.insert(place, *which);
                drop(world);
                // The next errors would count towards the same row otherwise.
                computer.run(60);
            }
        }
    }

    /// Which keys must be down at the end.
    fn down(&self) -> BTreeSet<u8> {
        let held = self.held.iter();
        let keys = held.flat_map(|(place, which)| report(place, *which));
        keys.filter(|key| *key != 0).collect()
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn everything_works_in_the_end(
        shape in shape(),
        acts in vec(act(), 1..60),
        delays in select(vec![(0, 0), (0, 0), (7, 0), (0, 2), (40, 1)]),
        is_quiet in any::<bool>(),
        is_steady in any::<bool>(),
        lag in select(vec![0, 0, 0, 3, 25]),
    ) {
        let mut computer = Computer::new(shape);
        let mut world = computer.get();
        world.controller.trouble = Trouble {
            port_delay: delays.0 * MS,
            delay: delays.1 * MS,
            is_quiet,
            ..Trouble::default()
        };
        world.is_steady = is_steady;
        world.lag = lag * MS;
        drop(world);
        computer.start().unwrap();
        let mut model = Model::default();
        for act in &acts {
            model.act(act, &mut computer);
        }
        // At most 16 devices, each with 3 attempts.
        computer.run(60_000);

        // A key goes up only if it is down, and comes down again only as a repetition.
        let mut down = BTreeSet::new();
        for (key, is_down) in computer.keys() {
            if is_down {
                down.insert(key);
            } else {
                prop_assert!(down.remove(&key), "{key} was not down");
            }
        }
        prop_assert_eq!(down, model.down());

        prop_assert_eq!(computer.get().controller.used_slots(), model.devices.len());
        for (place, is_hub) in &model.devices {
            prop_assert!(computer.is_in_use(place), "{place:?}: {:?}", computer.lines());
            if !is_hub {
                let now = report(place, 0);
                computer.get().report(place, &now);
            }
        }
        computer.run(400);
        computer.keys();
        for place in model.devices.iter().filter(|(_, is_hub)| !**is_hub).map(|(place, _)| place) {
            let keys = report(place, 0b101);
            computer.get().report(place, &keys);
            computer.run(100);
            computer.get().report(place, &report(place, 0));
            computer.run(100);
            let expected = [(keys[2], true), (keys[4], true), (keys[2], false), (keys[4], false)];
            prop_assert_eq!(computer.keys(), expected);
        }
    }
}
