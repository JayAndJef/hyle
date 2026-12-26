//! Sticks, keyboards and hubs that come and go at any time, a server that gives orders and ends now
//! and then, and a model that says what must be true at the end.

use std::collections::BTreeMap;

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::usb_devices::{Ending, Task};

use crate::bus::Training::{Compliance, Inactive, Unfinished};
use crate::bus::{Device, MS, Place, Reply, Speed, Step, Training};
use crate::controller::{Shape, Trouble};
use crate::offers::check_stick;
use crate::orders::stick;
use crate::server::Script;
use crate::stick::{Upset, Way, pattern};
use crate::world::Computer;

/// The half for USB 3 of the same hole in the case.
const HALF: u8 = 4;

/// Something that somebody does, or the server.
#[derive(Clone, Debug)]
enum Act {
    Wait(u64),
    /// Plugs in a hub at this root port. One of USB 3 is at both halves.
    Hub(u8, bool),
    /// Plugs in a keyboard.
    Keyboard(u8, u8),
    /// Plugs in a stick. Some requests to it fail, or the connection at first.
    Stick(u8, u8, Speed, Vec<(Step, Reply)>, Vec<Training>),
    /// Pulls out what is at this place.
    Pull(u8, u8),
    /// Exchanges the stick there for another one, so fast that the port never looks empty.
    Swap(u8, u8),
    /// The server gives an order to one of the sticks. It is about so many bytes, and something
    /// goes wrong after a part of them.
    Order(usize, Option<Way>, usize, Option<(usize, Upset)>),
    /// The server ends, and another one starts after so many milliseconds.
    End(u64),
}

fn act() -> impl Strategy<Value = Act> {
    let port = || 1..=HALF;
    let behind = || select(vec![0, 0, 1, 2, 3_u8]);
    let speed = select(vec![
        Speed::Full,
        Speed::High,
        Speed::Super(4),
        Speed::Super(5),
    ]);
    let step = select(vec![
        Step::Address,
        Step::First8,
        Step::Description,
        Step::Configuration,
        Step::Configure,
    ]);
    let reply = select(vec![Reply::Stall, Reply::Silent, Reply::Hang]);
    let faults = prop_oneof![3 => Just(Vec::new()), 1 => vec((step, reply), 1..=2)];
    let training = select(vec![Unfinished, Compliance, Inactive]);
    let trainings = prop_oneof![2 => Just(Vec::new()), 1 => vec(training, 1..=2)];
    let way = select(vec![Some(Way::Send), Some(Way::Receive), None]);
    let size = prop_oneof![1..600_usize, 1..5_000_usize, Just(65_536)];
    let upset = select(vec![
        Upset::Stall,
        Upset::Silent,
        Upset::Hang,
        Upset::Rest(30 * MS),
    ]);
    let upset = proptest::option::weighted(0.3, (0..200_usize, upset));
    prop_oneof![
        4 => prop_oneof![0..30_u64, 0..300_u64, 0..2_000_u64].prop_map(Act::Wait),
        1 => (port(), any::<bool>()).prop_map(|(port, is_super)| Act::Hub(port, is_super)),
        1 => (port(), behind()).prop_map(|(port, behind)| Act::Keyboard(port, behind)),
        4 => (port(), behind(), speed, faults, trainings).prop_map(
            |(port, behind, speed, faults, trainings)| {
                Act::Stick(port, behind, speed, faults, trainings)
            }
        ),
        2 => (port(), behind()).prop_map(|(port, behind)| Act::Pull(port, behind)),
        1 => (port(), behind()).prop_map(|(port, behind)| Act::Swap(port, behind)),
        8 => (0..20_usize, way, size, upset)
            .prop_map(|(stick, way, size, upset)| Act::Order(stick, way, size, upset)),
        1 => prop_oneof![0..10_u64, 0..3_000_u64].prop_map(Act::End),
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    Hub,
    /// The other half of a hub of USB 3.
    Half,
    Keyboard,
    /// Its model, its speed, and how often the server has ended while it had this one.
    Stick(u16, Speed, u8),
}

/// What the test knows about the devices.
#[derive(Default)]
struct Model {
    devices: BTreeMap<Place, What>,
    /// How many sticks and orders there have been.
    count: u16,
}

impl Model {
    fn new_stick(&mut self, speed: Speed) -> Device {
        self.count += 1;
        Device::stick(speed, self.count)
    }

    /// Returns where a device of this speed goes, if there is room.
    fn room(&self, port: u8, behind: u8, speed: Speed) -> Option<Place> {
        if self.devices.contains_key(&vec![port + HALF]) {
            // The other half of the same hole.
            let is_hub = self.devices.get(&vec![port]) == Some(&What::Hub);
            if behind == 0 || !is_hub {
                return None;
            }
        }
        let has_link = matches!(speed, Speed::Super(_));
        let place = match (behind, has_link) {
            (0, false) => vec![port],
            (0, true) if !self.devices.contains_key(&vec![port]) => vec![port + HALF],
            (_, false) if self.devices.get(&vec![port]) == Some(&What::Hub) => vec![port, behind],
            _ => return None,
        };
        (!self.devices.contains_key(&place)).then_some(place)
    }

    /// The place of what is there, at any of the two halves.
    fn find(&self, port: u8, behind: u8) -> Option<Place> {
        let mut places = vec![vec![port], vec![port + HALF]];
        if behind != 0 {
            places = vec![vec![port, behind]];
        }
        places.retain(|place| self.devices.contains_key(place));
        places.into_iter().next()
    }

    fn act(&mut self, act: &Act, computer: &mut Computer) {
        match act {
            Act::Wait(time) => computer.run(*time),
            Act::Hub(port, is_super) => {
                let Some(place) = self.room(*port, 0, Speed::High) else {
                    return;
                };
                computer.plug(&place, Device::hub(Speed::High, 3));
                self.devices.insert(place, What::Hub);
                if *is_super {
                    let other = vec![port + HALF];
                    computer.plug(&other, Device::super_hub());
                    self.devices.insert(other, What::Half);
                }
            }
            Act::Keyboard(port, behind) => {
                if let Some(place) = self.room(*port, *behind, Speed::Low) {
                    computer.plug(&place, Device::keyboard());
                    self.devices.insert(place, What::Keyboard);
                }
            }
            Act::Stick(port, behind, speed, faults, trainings) => {
                let Some(place) = self.room(*port, *behind, *speed) else {
                    return;
                };
                let mut stick = self.new_stick(*speed);
                for (step, reply) in faults {
                    stick = stick.fails(*step, 1, reply.clone());
                }
                if matches!(speed, Speed::Super(_)) && faults.is_empty() {
                    stick = stick.trains(trainings);
                }
                computer.plug(&place, stick);
                self.devices
                    .insert(place, What::Stick(self.count, *speed, 0));
                if trainings.contains(&Compliance) {
                    // Nobody hears of that without an event of another port.
                    computer.run(200);
                    self.nudge(computer);
                }
            }
            Act::Pull(port, behind) => {
                let Some(place) = self.find(*port, *behind) else {
                    return;
                };
                computer.pull(&place);
                self.devices.retain(|other, _| !other.starts_with(&place));
                let half = vec![port + HALF];
                if place == [*port] && self.devices.remove(&half).is_some() {
                    computer.pull(&half);
                }
            }
            Act::Swap(port, behind) => {
                let Some(place) = self.find(*port, *behind) else {
                    return;
                };
                if let What::Stick(_, speed, _) = self.devices[&place] {
                    let stick = self.new_stick(speed);
                    computer.get().swap(&place, stick);
                    self.devices
                        .insert(place, What::Stick(self.count, speed, 0));
                }
            }
            Act::Order(which, way, size, upset) => {
                self.order(computer, *which, *way, *size, *upset)
            }
            Act::End(pause) => {
                let models = computer.get().server.models();
                for what in self.devices.values_mut() {
                    if let What::Stick(model, _, ends) = what {
                        *ends += u8::from(models.contains(model));
                    }
                }
                computer.get().server.end();
                computer.run(*pause);
                computer.get().server.start();
            }
        }
    }

    /// Lets something change at the last port, where nothing else ever is.
    fn nudge(&self, computer: &mut Computer) {
        let last = computer.get().controller.shape.ports;
        computer.plug(&[last], Device::new(Speed::High, [255, 0, 0], 64, (1, 2)));
        computer.run(400);
        computer.pull(&[last]);
    }

    fn order(
        &mut self,
        computer: &Computer,
        which: usize,
        way: Option<Way>,
        size: usize,
        upset: Option<(usize, Upset)>,
    ) {
        let sticks = self.devices.iter().filter_map(|(place, what)| match what {
            What::Stick(model, ..) => Some((place.clone(), *model)),
            _ => None,
        });
        let sticks: Vec<(Place, u16)> = sticks.collect();
        let Some((place, model)) = sticks.get(which % sticks.len().max(1)) else {
            return;
        };
        self.count += 1;
        let bytes = pattern(usize::from(self.count), size);
        let world = &mut *computer.get();
        let packet = stick(world, place).sending.packet;
        let script = |ending, moved: usize| Script {
            gives: Vec::new(),
            is_ended: false,
            upset: None,
            result: (ending, moved as u64),
        };
        let Some(way) = way else {
            let script = script(Ending::Worked, 0);
            let server = &mut world.server;
            server.play(*model, Task::Reset, &[], 3_000, Some(script));
            return;
        };
        let upset = upset.map(|(after, upset)| (after % size.div_ceil(packet), upset));
        let (ending, moved) = match upset {
            Some((after, Upset::Stall)) => (Ending::Refused, after * packet),
            Some((after, Upset::Silent)) => (Ending::LineFailed, after * packet),
            Some((after, Upset::Hang)) => (Ending::TookTooLong, after * packet),
            _ => (Ending::Worked, size),
        };
        let mut script = script(ending, moved);
        script.upset = upset.map(|(after, upset)| (way, after, upset));
        let limit = if ending == Ending::TookTooLong {
            400
        } else {
            4_000
        };
        let clear = match way {
            Way::Send => {
                let send = Task::Send { bytes: size as u64 };
                world.server.play(*model, send, &bytes, limit, Some(script));
                Task::ClearSending
            }
            Way::Receive => {
                // Sometimes the stick has less than ordered.
                let ordered = (size + which % 3 * 700).min(65_536);
                script.gives = bytes;
                script.is_ended = ordered > size;
                let receive = Task::Receive {
                    bytes: ordered as u64,
                };
                world.server.play(*model, receive, &[], limit, Some(script));
                Task::ClearReceiving
            }
        };
        if ending != Ending::Worked {
            let clear = if which.is_multiple_of(2) {
                clear
            } else {
                Task::Reset
            };
            world.server.order(*model, clear, &[], 3_000);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn everything_works_in_the_end(
        acts in vec(act(), 1..60),
        delays in select(vec![(0, 0), (0, 0), (7, 0), (0, 2), (40, 1)]),
        is_quiet in any::<bool>(),
        has_power in any::<bool>(),
        lag in select(vec![0, 0, 0, 3, 25]),
        thinks in select(vec![0, 0, 2, 50]),
    ) {
        let mut computer = Computer::new(Shape {
            has_power,
            ports: 9,
            usb2: vec![(1, 4), (9, 1)],
            usb3: vec![(1 + HALF, 4)],
            ..Shape::default()
        });
        let mut world = computer.get();
        world.controller.trouble = Trouble {
            port_delay: delays.0 * MS,
            delay: delays.1 * MS,
            is_quiet,
            ..Trouble::default()
        };
        world.lag = lag * MS;
        world.server.delay = thinks * MS;
        drop(world);
        computer.start().unwrap();
        let mut model = Model::default();
        for act in &acts {
            model.act(act, &mut computer);
        }
        computer.run_until(120_000, |world| world.server.is_done() && world.controller.uses.is_empty());
        // A port whose connection has failed three times gets its next chance after 10 seconds.
        computer.run(60_000);
        computer.run_until(120_000, |world| world.server.is_done());
        computer.get().server.drop_plans();
        computer.keys();

        let mut slots = 0;
        let mut expected = Vec::new();
        for what in model.devices.values() {
            match what {
                What::Hub | What::Keyboard => slots += 1,
                What::Stick(number, _, 0 | 1) => {
                    slots += 1;
                    expected.push(*number);
                }
                What::Half | What::Stick(..) => {}
            }
        }
        expected.sort_unstable();
        prop_assert_eq!(computer.get().server.models(), expected, "{:?}", computer.lines());
        prop_assert_eq!(computer.get().controller.used_slots(), slots);
        for (place, what) in &model.devices {
            match what {
                What::Hub => prop_assert!(computer.is_in_use(place)),
                What::Half => {
                    prop_assert!(!computer.get().controller.bus.ports[place].has_power());
                }
                What::Keyboard => computer.check_keyboard(place),
                What::Stick(number, _, 0 | 1) => {
                    stick(&mut computer.get(), place).calm();
                    check_stick(&mut computer, place, *number);
                }
                What::Stick(..) => {}
            }
        }
    }
}
