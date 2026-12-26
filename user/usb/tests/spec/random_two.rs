//! Both servers for devices, with sticks, hubs and keyboards that come and go at any time, sticks
//! that hang, and servers that end at any step. A small model reads what the servers have heard, and
//! says for each stick who has to have it, and whether the driver may do what it does.

use std::collections::BTreeMap;

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::usb_devices::{ARRIVED, DONE, Ending, GONE, LOOKED, NEXT, Task};
use usb::Service::{self, Devices, Disks};

use crate::bus::{Device, MS, Place, Reply, Speed, Step};
use crate::controller::{Shape, Trouble};
use crate::orders::{stick, task};
use crate::server::{Crash, News, Script};
use crate::stick::{Upset, Way, pattern};
use crate::two_offers::check_at;
use crate::world::{Computer, World};

/// The half for USB 3 of the same hole in the case.
const HALF: u8 = 4;

/// What a server is to do with one of the sticks.
#[derive(Clone, Copy, Debug)]
enum Wish {
    Move(Way, usize, Option<(usize, Upset)>),
    Reset,
    Forget,
    PassOn,
}

#[derive(Clone, Debug)]
enum Act {
    Wait(u64),
    Hub(u8),
    Keyboard(u8, u8),
    /// A stick, which of the servers refuse it, and which requests to it fail.
    Stick(u8, u8, Speed, [bool; 2], Vec<(Step, Reply)>),
    Pull(u8, u8),
    /// The server that has this stick gives an order, or the other one if this says so.
    Order(usize, bool, Wish),
    /// `usb-disks` ends. A new one can start, and nobody asks it.
    EndDisks(bool),
    /// `usb-devices` ends, and another one starts after so many milliseconds.
    EndDevices(u64),
    /// A server ends by itself, at this operation and after so many others.
    Crash(Service, u16, usize, bool),
    Press(usize),
}

fn act() -> impl Strategy<Value = Act> {
    let port = || 1..=HALF;
    let behind = || select(vec![0, 0, 1, 2, 3_u8]);
    let speed = select(vec![Speed::Full, Speed::High, Speed::High, Speed::Super(4)]);
    let step = select(vec![
        Step::Address,
        Step::First8,
        Step::Description,
        Step::Configuration,
        Step::Configure,
    ]);
    let reply = select(vec![Reply::Stall, Reply::Silent, Reply::Hang]);
    let faults = prop_oneof![4 => Just(Vec::new()), 1 => vec((step, reply), 1..=2)];
    let refused = select(vec![
        [false, false],
        [false, false],
        [false, false],
        [true, false],
        [true, false],
        [false, true],
        [true, true],
    ]);
    let size = prop_oneof![1..600_usize, 1..5_000_usize, Just(65_536)];
    let upset = select(vec![
        Upset::Stall,
        Upset::Silent,
        Upset::Hang,
        Upset::Hang,
        Upset::Rest(30 * MS),
    ]);
    let upset = proptest::option::weighted(0.3, (0..200_usize, upset));
    let way = select(vec![Way::Send, Way::Receive]);
    let wish = prop_oneof![
        12 => (way, size, upset).prop_map(|(way, size, upset)| Wish::Move(way, size, upset)),
        2 => Just(Wish::Reset),
        2 => Just(Wish::Forget),
        4 => Just(Wish::PassOn),
    ];
    let operation = select(vec![ARRIVED, GONE, NEXT, DONE, LOOKED]);
    let service = select(vec![Disks, Devices]);
    prop_oneof![
        8 => prop_oneof![0..30_u64, 0..300_u64, 0..2_000_u64].prop_map(Act::Wait),
        2 => port().prop_map(Act::Hub),
        2 => (port(), behind()).prop_map(|(port, behind)| Act::Keyboard(port, behind)),
        14 => (port(), behind(), speed, refused, faults).prop_map(
            |(port, behind, speed, refused, faults)| {
                Act::Stick(port, behind, speed, refused, faults)
            }
        ),
        3 => (port(), behind()).prop_map(|(port, behind)| Act::Pull(port, behind)),
        20 => (0..20_usize, proptest::bool::weighted(0.05), wish)
            .prop_map(|(stick, is_other, wish)| Act::Order(stick, is_other, wish)),
        1 => proptest::bool::weighted(0.3).prop_map(Act::EndDisks),
        1 => prop_oneof![0..10_u64, 0..3_000_u64].prop_map(Act::EndDevices),
        2 => (service, operation, 0..3_usize, any::<bool>()).prop_map(
            |(service, operation, skip, has_answered)| {
                Act::Crash(service, operation, skip, has_answered)
            }
        ),
        2 => (0..8_usize).prop_map(Act::Press),
    ]
}

/// Where a stick is on its way through the servers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    /// Nobody has heard of it, or it goes to `usb-devices` next.
    New,
    Next,
    At(Service),
    /// Until somebody pulls it out.
    Ignored,
}

#[derive(Clone, Copy, Debug)]
struct Known {
    model: u16,
    fate: Fate,
    /// How often `usb-devices` has ended while it had this one.
    ends: u8,
}

#[derive(Clone, Copy, Debug)]
enum What {
    Hub,
    Keyboard,
    Stick(Known),
}

struct Model {
    devices: BTreeMap<Place, What>,
    /// What has become of the sticks that somebody has pulled out. The driver can hear late of that.
    old: Vec<Known>,
    count: u16,
    /// Whether `usb-disks` is one to be asked.
    has_disks: bool,
    /// When the next `usb-devices` starts, after one has ended by itself.
    is_missing: bool,
    has_looked: bool,
}

impl Model {
    fn room(&self, port: u8, behind: u8, speed: Speed) -> Option<Place> {
        let has_link = matches!(speed, Speed::Super(_));
        let half = vec![port + HALF];
        let is_hub = matches!(self.devices.get(&vec![port]), Some(What::Hub));
        let is_free = |place: &Place| !self.devices.contains_key(place);
        let place = match (behind, has_link) {
            (0, false) if is_free(&half) => vec![port],
            (0, true) if is_free(&vec![port]) => half,
            (_, false) if behind != 0 && is_hub => vec![port, behind],
            _ => return None,
        };
        is_free(&place).then_some(place)
    }

    fn known(&mut self, model: u16) -> &mut Known {
        let here = self.devices.values_mut().filter_map(|what| match what {
            What::Stick(known) => Some(known),
            _ => None,
        });
        let mut all = here.chain(&mut self.old);
        all.find(|known| known.model == model).unwrap()
    }

    /// The server ends, whether the driver knows that already or not.
    fn end(&mut self, service: Service) {
        let here = self.devices.values_mut().filter_map(|what| match what {
            What::Stick(known) => Some(known),
            _ => None,
        });
        for known in here.chain(&mut self.old) {
            if known.fate == Fate::At(service) {
                known.end(service);
            }
        }
        if service == Disks {
            self.has_disks = false;
        }
    }

    /// Reads what the servers have heard since the last time.
    fn read(&mut self, world: &mut World) {
        let mut all = Vec::new();
        for service in [Disks, Devices] {
            let news = std::mem::take(&mut world.server_of(service).news);
            all.extend(news.into_iter().map(|(at, news)| (at, service, news)));
        }
        // What happens at `usb-disks` leads to something at the other one, and never the other way
        // round. So that comes first if the times are the same.
        all.sort_by_key(|(at, ..)| *at);
        for (at, service, news) in all {
            let offers = &world.watch.offers;
            let model_of = |number| {
                let mut offers = offers.iter();
                offers.find(|offer| offer.number == number).unwrap().model
            };
            match news {
                News::Arrived { ids, is_wanted, .. } => {
                    self.offer(service, ids.1);
                    self.known(ids.1).fate = match (is_wanted, service) {
                        (true, _) => Fate::At(service),
                        (false, Disks) => Fate::Next,
                        (false, Devices) => Fate::Ignored,
                    };
                }
                News::Fetched(order) => {
                    let known = self.known(model_of(order.device));
                    assert_eq!(known.fate, Fate::At(service), "{order:?}");
                    known.fate = match order.task {
                        Task::PassOn if service == Disks => Fate::Next,
                        Task::PassOn | Task::Forget => Fate::Ignored,
                        _ => known.fate,
                    };
                }
                News::Gone(device) => {
                    let model = model_of(device);
                    assert!(
                        self.old.iter().any(|known| known.model == model),
                        "nobody has pulled out {model}"
                    );
                }
                News::Done(done) => {
                    let known = self.known(model_of(done.order.device));
                    assert_eq!(known.fate, Fate::At(service), "{done:?}");
                }
                News::Looked => {
                    assert!(service == Disks && !self.has_looked);
                    self.has_looked = true;
                }
                News::Crashed(operation) => {
                    let mut offers = offers.iter();
                    let offer = offers.find(|offer| {
                        offer.at == at && offer.who.0 == service && offer.is_wanted.is_none()
                    });
                    if operation == ARRIVED
                        && let Some(offer) = offer
                    {
                        self.offer(service, offer.model);
                        self.known(offer.model).end(service);
                    }
                    self.end(service);
                    self.is_missing |= service == Devices;
                }
            }
        }
    }

    /// Checks that it is the turn of this server.
    fn offer(&mut self, service: Service, model: u16) {
        let has_disks = self.has_disks;
        let known = self.known(model);
        let is_right = match service {
            Disks => known.fate == Fate::New && has_disks,
            Devices => known.fate == Fate::Next || known.fate == Fate::New && !has_disks,
        };
        assert!(is_right, "{service:?} got {known:?}, {has_disks}");
    }

    fn act(&mut self, act: &Act, computer: &mut Computer) {
        self.read(&mut computer.get());
        match act {
            Act::Wait(time) => computer.run(*time),
            Act::Hub(port) => {
                if let Some(place) = self.room(*port, 0, Speed::High) {
                    computer.plug(&place, Device::hub(Speed::High, 3));
                    self.devices.insert(place, What::Hub);
                }
            }
            Act::Keyboard(port, behind) => {
                if let Some(place) = self.room(*port, *behind, Speed::Low) {
                    computer.plug(&place, Device::keyboard());
                    self.devices.insert(place, What::Keyboard);
                }
            }
            Act::Stick(port, behind, speed, refused, faults) => {
                let Some(place) = self.room(*port, *behind, *speed) else {
                    return;
                };
                self.count += 1;
                let model = self.count;
                let mut stick = Device::stick(*speed, model);
                for (step, reply) in faults {
                    stick = stick.fails(*step, 1, reply.clone());
                }
                for (service, is_refused) in [Disks, Devices].into_iter().zip(refused) {
                    if *is_refused {
                        computer.get().server_of(service).refused.push(model);
                    }
                }
                computer.plug(&place, stick);
                let known = Known {
                    model,
                    fate: Fate::New,
                    ends: 0,
                };
                self.devices.insert(place, What::Stick(known));
            }
            Act::Pull(port, behind) => {
                let mut places = vec![vec![*port], vec![*port + HALF]];
                if *behind != 0 {
                    places = vec![vec![*port, *behind]];
                }
                let mut places = places.into_iter();
                let Some(place) = places.find(|place| self.devices.contains_key(place)) else {
                    return;
                };
                computer.pull(&place);
                let gone = self
                    .devices
                    .extract_if(.., |other, _| other.starts_with(&place));
                let gone = gone.filter_map(|(_, what)| match what {
                    What::Stick(known) => Some(known),
                    _ => None,
                });
                self.old.extend(gone);
            }
            Act::Order(which, is_other, wish) => self.order(computer, *which, *is_other, *wish),
            Act::EndDisks(starts) => {
                if computer.get().disks.is_connected {
                    computer.get().disks.end();
                    self.end(Disks);
                    if *starts {
                        computer.get().disks.start();
                    }
                }
            }
            Act::EndDevices(pause) => {
                self.revive(computer);
                computer.get().server.end();
                self.end(Devices);
                self.is_missing = true;
                computer.run(*pause);
                self.revive(computer);
            }
            Act::Crash(service, operation, skip, has_answered) => {
                let server = computer.get();
                let mut server = server;
                server.server_of(*service).crashes.push(Crash {
                    operation: *operation,
                    skip: *skip,
                    has_answered: *has_answered,
                });
            }
            Act::Press(which) => {
                let keyboards = self.devices.iter();
                let mut keyboards = keyboards.filter(|(place, what)| {
                    matches!(what, What::Keyboard) && computer.is_in_use(place)
                });
                if let Some((place, _)) = keyboards.nth(*which) {
                    // A late program would let go of the key so late that it comes again.
                    let lag = std::mem::take(&mut computer.get().lag);
                    computer.check_keyboard(place);
                    computer.get().lag = lag;
                }
            }
        }
        // One that has ended by itself is away for a while.
        if self.count.is_multiple_of(2) {
            self.revive(computer);
        }
    }

    /// Starts `usb-devices` again if it has ended.
    fn revive(&mut self, computer: &Computer) {
        self.read(&mut computer.get());
        if std::mem::take(&mut self.is_missing) && !computer.get().server.is_there {
            computer.get().server.start();
        }
    }

    fn order(&mut self, computer: &Computer, which: usize, is_other: bool, wish: Wish) {
        let sticks = self.devices.iter().filter_map(|(place, what)| match what {
            What::Stick(known) => Some((place.clone(), *known)),
            _ => None,
        });
        let sticks: Vec<(Place, Known)> = sticks.collect();
        let Some((place, known)) = sticks.get(which % sticks.len().max(1)) else {
            return;
        };
        let model = known.model;
        let service = match known.fate {
            Fate::At(Devices) | Fate::Next => Devices,
            _ => Disks,
        };
        // An order for a stick that it never gets is one that it never gives.
        let service = match (service, is_other) {
            (Disks, true) => Devices,
            (Devices, true) => Disks,
            _ => service,
        };
        self.count += 1;
        let world = &mut *computer.get();
        let packet = stick(world, place).sending.packet;
        let server = world.server_of(service);
        let (way, size, upset) = match wish {
            Wish::Move(way, size, upset) => (way, size, upset),
            Wish::Reset => return server.order(model, Task::Reset, &[], 3_000),
            Wish::Forget => return server.order(model, Task::Forget, &[], 100),
            Wish::PassOn => return server.order(model, Task::PassOn, &[], 100),
        };
        let bytes = pattern(usize::from(self.count), size);
        let upset = upset.map(|(after, upset)| (after % size.div_ceil(packet), upset));
        let (ending, moved) = match upset {
            Some((after, Upset::Stall)) => (Ending::Refused, after * packet),
            Some((after, Upset::Silent)) => (Ending::LineFailed, after * packet),
            Some((after, Upset::Hang)) => (Ending::TookTooLong, after * packet),
            _ => (Ending::Worked, size),
        };
        let ordered = if way == Way::Receive {
            // Sometimes the stick has less than ordered.
            (size + which % 3 * 700).min(65_536)
        } else {
            size
        };
        let script = Script {
            gives: if way == Way::Receive {
                bytes.clone()
            } else {
                Vec::new()
            },
            is_ended: ordered > size,
            upset: upset.map(|(after, upset)| (way, after, upset)),
            result: (ending, moved as u64),
        };
        let limit = if ending == Ending::TookTooLong {
            300
        } else {
            4_000
        };
        let data = if way == Way::Send { &bytes[..] } else { &[] };
        server.play(model, task(way, ordered as u64), data, limit, Some(script));
        if ending != Ending::Worked {
            let clear = match way {
                _ if which.is_multiple_of(2) => Task::Reset,
                Way::Send => Task::ClearSending,
                Way::Receive => Task::ClearReceiving,
            };
            server.order(model, clear, &[], 3_000);
        }
    }
}

impl Known {
    fn end(&mut self, service: Service) {
        self.fate = Fate::Next;
        if service == Devices {
            self.ends += 1;
            if self.ends == 2 {
                self.fate = Fate::Ignored;
            }
        }
    }
}

fn is_done(world: &World) -> bool {
    world.disks.is_done() && world.server.is_done() && world.controller.uses.is_empty()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn everybody_gets_the_right_sticks(
        early in vec(act(), 0..10),
        acts in vec(act(), 1..100),
        // Most of the time, both servers are there.
        (is_set, is_there) in select(vec![(true, true), (true, true), (true, true), (true, false), (false, true)]),
        delays in select(vec![(0, 0), (0, 0), (7, 0), (0, 2), (40, 1)]),
        is_quiet in any::<bool>(),
        has_power in any::<bool>(),
        is_steady in any::<bool>(),
        lag in select(vec![0, 0, 0, 3, 25]),
        thinks in select(vec![[0, 0], [0, 0], [2, 0], [0, 50], [7, 3]]),
    ) {
        let mut computer = Computer::new(Shape { has_power, ..Shape::default() });
        {
            let mut world = computer.get();
            world.settings.disks = is_set;
            if is_there {
                world.disks.start();
            }
            world.controller.trouble = Trouble {
                port_delay: delays.0 * MS,
                delay: delays.1 * MS,
                is_quiet,
                ..Trouble::default()
            };
            world.lag = lag * MS;
            world.is_steady = is_steady;
            world.disks.delay = thinks[0] * MS;
            world.server.delay = thinks[1] * MS;
        }
        let mut model = Model {
            devices: BTreeMap::new(),
            old: Vec::new(),
            count: 0,
            has_disks: is_set && is_there,
            is_missing: false,
            has_looked: false,
        };
        // Some devices are there before the driver.
        for act in &early {
            if let Act::Hub(_) | Act::Keyboard(..) | Act::Stick(..) = act {
                model.act(act, &mut computer);
            }
        }
        computer.start().unwrap();
        for act in &acts {
            model.act(act, &mut computer);
        }

        // From now on, nobody ends by themselves, and everything becomes quiet.
        for service in [Disks, Devices] {
            computer.get().server_of(service).crashes.clear();
        }
        model.revive(&computer);
        for _ in 0..2 {
            computer.run_until(200_000, |world| is_done(world));
            // Each of 16 devices can need 3 attempts of 5 seconds. Most need none.
            computer.run(20_000);
        }
        model.read(&mut computer.get());
        for service in [Disks, Devices] {
            computer.get().server_of(service).drop_plans();
        }
        computer.keys();

        let lines = computer.lines();
        let mut slots = 0;
        let mut expected = [Vec::new(), Vec::new()];
        for what in model.devices.values() {
            slots += 1;
            if let What::Stick(known) = what {
                match known.fate {
                    Fate::At(Disks) => expected[0].push(known.model),
                    Fate::At(Devices) => expected[1].push(known.model),
                    Fate::Ignored => slots -= 1,
                    Fate::New | Fate::Next => prop_assert!(false, "{known:?} is lost: {lines:?}"),
                }
            }
        }
        expected[0].sort_unstable();
        expected[1].sort_unstable();
        prop_assert_eq!(computer.get().disks.models(), &expected[0][..]);
        prop_assert_eq!(computer.get().server.models(), &expected[1][..]);
        prop_assert_eq!(computer.get().controller.used_slots(), slots);
        prop_assert!(model.has_looked || !model.has_disks, "it has never looked: {lines:?}");
        if !is_set {
            prop_assert_eq!(&computer.get().disks.attempts, &[]);
        }
        computer.get().lag = 0;
        for (place, what) in &model.devices {
            match what {
                What::Hub => prop_assert!(computer.is_in_use(place)),
                What::Keyboard => computer.check_keyboard(place),
                What::Stick(known) => {
                    if let Fate::At(service) = known.fate {
                        stick(&mut computer.get(), place).calm();
                        check_at(&mut computer, service, place, known.model);
                    }
                }
            }
        }
    }
}
