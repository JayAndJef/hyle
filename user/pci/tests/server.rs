//! Tests of the PCI server on any system. The devices are on paper.
#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use pci::{Area, Buses, PciServer, Problem, Registers};
use proptest::prelude::*;
use protocol::pci::{
    Answer, Device, MAX_HANDED_OVER, NO_MESSAGES, Place, Request, Setting, VERSION, Width,
};
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::root::Root;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, StandIn};

/// The number of the server as a program.
const SERVER: u64 = 5;

/// Switches a device on that has its messages in a table.
const TABLE: Request = Request::SwitchOn {
    address: 0,
    value: 0,
};

/// Places in the settings.
const COMMAND: usize = 0x04;
const STATUS: usize = 0x06;
const CLASS: usize = 0x08;
const LAYOUT: usize = 0x0e;
const AREAS: usize = 0x10;
const BUS_BEHIND: usize = 0x19;
const FIRST_CAPABILITY: usize = 0x34;

/// Bits of `COMMAND`.
const PORTS: u16 = 1;
const MEMORY: u16 = 2;
const USE_RAM: u16 = 4;
const NO_LINE: u16 = 1 << 10;

/// One device on paper.
#[derive(Clone)]
struct Paper {
    settings: Vec<u8>,
    /// Which bits of its six registers with addresses can change.
    masks: [u32; 6],
    /// How many more times it says that something is on its way.
    busy: u32,
    /// Where it says so.
    express: Option<usize>,
}

impl Paper {
    fn new(model: u16, class: u32) -> Self {
        let mut paper = Self {
            settings: vec![0; 4_096],
            masks: [0; 6],
            busy: 0,
            express: None,
        };
        paper.set(0, &0x1af4_u16.to_le_bytes());
        paper.set(2, &model.to_le_bytes());
        paper.set(CLASS, &(class << 8 | 1).to_le_bytes());
        paper
    }

    /// A bridge to another bus.
    fn bridge(behind: u8) -> Self {
        let mut paper = Self::new(0xb, 0x06_0400);
        paper.settings[LAYOUT] = 1;
        paper.settings[BUS_BEHIND] = behind;
        paper
    }

    /// The disk of the example, which the firmware has left on.
    fn disk() -> Self {
        Self::new(0x1042, 0x01_0000)
            .with_area(1, 0xfebd_1000, !0xfff)
            .with_area(4, 0xc000_000c, !0x3fff | 0xc)
            .with_area(5, 0, u32::MAX)
            .with_capabilities(&[(0x40, 0x09), (0x98, 0x05), (0x60, 0x10), (0x84, 0x11)])
            .with_command(PORTS | MEMORY | USE_RAM)
    }

    fn set(&mut self, place: usize, bytes: &[u8]) {
        self.settings[place..place + bytes.len()].copy_from_slice(bytes);
    }

    fn get(&self, place: usize) -> u16 {
        u16::from_le_bytes([self.settings[place], self.settings[place + 1]])
    }

    fn with_area(mut self, number: usize, value: u32, mask: u32) -> Self {
        self.set(AREAS + 4 * number, &value.to_le_bytes());
        self.masks[number] = mask;
        self
    }

    /// Each one is a place and a kind, in the order of the list.
    fn with_capabilities(mut self, list: &[(u8, u8)]) -> Self {
        self.settings[STATUS] |= 0x10;
        let mut link = FIRST_CAPABILITY;
        for (place, kind) in list {
            self.settings[link] = *place;
            let place = usize::from(*place);
            self.settings[place] = *kind;
            link = place + 1;
            if *kind == 0x10 {
                self.express = Some(place + 0x0a);
            }
        }
        self.settings[link] = 0;
        self
    }

    fn with_command(mut self, command: u16) -> Self {
        self.set(COMMAND, &command.to_le_bytes());
        self
    }

    fn with_more(mut self) -> Self {
        self.settings[LAYOUT] |= 0x80;
        self
    }

    fn command(&self) -> u16 {
        self.get(COMMAND)
    }

    fn uses_ram(&self) -> bool {
        self.command() & USE_RAM != 0
    }

    fn read(&mut self, place: usize) -> u8 {
        if self.express == Some(place) {
            let is_busy = self.busy > 0;
            self.busy = self.busy.saturating_sub(1);
            return if is_busy { 1 << 5 } else { 0 };
        }
        self.settings[place]
    }

    fn write(&mut self, place: usize, bytes: &[u8]) {
        if (AREAS..AREAS + 24).contains(&place) {
            assert_eq!((bytes.len(), place % 4), (4, 0), "a whole address");
            assert_eq!(
                self.command() & (PORTS | MEMORY),
                0,
                "registers must not answer while their address changes"
            );
            let mask = self.masks[(place - AREAS) / 4];
            let value = u32::from_le_bytes(bytes.try_into().unwrap());
            let before = self.settings[place..place + 4].try_into().unwrap();
            let value = value & mask | u32::from_le_bytes(before) & !mask;
            self.set(place, &value.to_le_bytes());
        } else {
            let is_command = place == COMMAND && bytes.len() == 2;
            let is_control = self.settings[STATUS] & 0x10 != 0 && place >= 0x42;
            assert!(is_command || is_control, "nothing else changes");
            self.set(place, bytes);
        }
    }
}

/// All devices on paper, and what the server has mapped.
#[derive(Default)]
struct World {
    devices: BTreeMap<u16, Paper>,
    /// How many Pages are mapped, and the most ever.
    mapped: u16,
    most: u16,
    /// How many more times something can be mapped. `None` means always.
    left: Option<u32>,
    /// How many milliseconds the server has waited.
    waited: u32,
    /// After how many of them all devices disappear.
    vanish: Option<u32>,
}

#[derive(Clone, Default)]
struct Shared(Rc<RefCell<World>>);

/// Settings that are mapped.
struct Mapped {
    shared: Shared,
    first: u16,
    count: u16,
}

impl Area for Shared {
    type Registers = Mapped;

    fn open(&mut self, first: Place, count: u16) -> Option<Mapped> {
        assert!(count == 1 || count == 256 && first.0.is_multiple_of(256));
        let mut world = self.0.borrow_mut();
        if let Some(left) = &mut world.left {
            *left = left.checked_sub(1)?;
        }
        world.mapped += count;
        world.most = world.most.max(world.mapped);
        Some(Mapped {
            shared: self.clone(),
            first: first.0,
            count,
        })
    }

    fn close(&mut self, registers: Mapped) {
        self.0.borrow_mut().mapped -= registers.count;
    }

    fn wait(&mut self) {
        let mut world = self.0.borrow_mut();
        world.waited += 1;
        if world.vanish == Some(world.waited) {
            world.devices.clear();
        }
    }
}

impl Mapped {
    fn find(&self, place: u32, width: Width) -> (u16, usize) {
        let width = u32::from(width.bytes());
        assert!(place.is_multiple_of(width));
        assert!(place + width <= u32::from(self.count) * 4_096);
        let device = self.first + u16::try_from(place / 4_096).unwrap();
        (device, usize::try_from(place % 4_096).unwrap())
    }
}

impl Registers for Mapped {
    fn read(&self, place: u32, width: Width) -> u32 {
        let (device, place) = self.find(place, width);
        let mut world = self.shared.0.borrow_mut();
        let mut bytes = [0; 4];
        let count = usize::from(width.bytes());
        for (index, byte) in bytes[..count].iter_mut().enumerate() {
            let device = world.devices.get_mut(&device);
            *byte = device.map_or(0xff, |device| device.read(place + index));
        }
        u32::from_le_bytes(bytes)
    }

    fn write(&self, place: u32, width: Width, value: u32) {
        let (device, place) = self.find(place, width);
        let mut world = self.shared.0.borrow_mut();
        if let Some(device) = world.devices.get_mut(&device) {
            let count = usize::from(width.bytes());
            device.write(place, &value.to_le_bytes()[..count]);
        }
    }
}

impl Shared {
    fn new(devices: impl IntoIterator<Item = (u16, Paper)>) -> Self {
        let shared = Self::default();
        shared.0.borrow_mut().devices.extend(devices);
        shared
    }

    fn device<T>(&self, place: u16, look: impl FnOnce(&mut Paper) -> T) -> T {
        look(self.0.borrow_mut().devices.get_mut(&place).unwrap())
    }
}

type Pci<'a> = StandIn<PciServer<Shared, Client<'a, RootStandIn>>>;

/// Starts the server for all 256 buses.
fn start<'a>(root: &'a StandIn<RootStandIn>, world: &Shared) -> Pci<'a> {
    let all = Buses {
        first: 0,
        count: 256,
    };
    start_with(root, world, all, |problem| panic!("{problem}"))
}

fn start_with<'a>(
    root: &'a StandIn<RootStandIn>,
    world: &Shared,
    buses: Buses,
    report: impl FnMut(Problem),
) -> Pci<'a> {
    let notification = root.notification();
    let paper = Root::with_calls(root.client(SERVER));
    let server = PciServer::new(paper, notification, world.clone(), Some(buses), report);
    StandIn::new(server.unwrap())
}

/// All places that `init` hears of.
fn list(server: &Pci<'_>) -> Vec<u16> {
    let mut places = Vec::new();
    let mut from = Some(0);
    while let Some(place) = from {
        let from_here = Place(place);
        let answer = server
            .client(1)
            .ask(Request::NextDevice { from: from_here });
        let Ok(Answer::NextDevice(device)) = answer else {
            panic!("{answer:?}");
        };
        from = device.and_then(|device| {
            places.push(device.place.0);
            device.place.0.checked_add(1)
        });
    }
    places
}

fn hand_over(place: u16, program: u64) -> Request {
    Request::HandOver {
        place: Place(place),
        program: ProgramNumber::new(program).unwrap(),
    }
}

fn take_back(place: u16) -> Request {
    let place = Place(place);
    Request::TakeBack { place }
}

fn area(place: u16, number: u8) -> Request {
    let place = Place(place);
    Request::Area { place, number }
}

fn read(first: u16, width: Width) -> Request {
    Request::ReadSetting(Setting::new(first, width).unwrap())
}

fn error<T>(error: Error) -> Result<T, Failure> {
    Err(Failure::Error(error))
}

#[test]
fn the_example_of_the_page() {
    let root = StandIn::root();
    let world = Shared::new([(0, Paper::new(0x29c0, 0x06_0000)), (0x18, Paper::disk())]);
    let server = start(&root, &world);
    let init = server.client(1);
    let bridge = Device {
        place: Place(0),
        maker: 0x1af4,
        model: 0x29c0,
        class: 0x06_0000,
    };
    let disk = Device {
        place: Place(0x18),
        model: 0x1042,
        class: 0x01_0000,
        ..bridge
    };
    for (from, device) in [(0, Some(bridge)), (1, Some(disk)), (0x19, None)] {
        let answer = init.ask(Request::NextDevice { from: Place(from) });
        assert_eq!(answer, Ok(Answer::NextDevice(device)));
    }
    for number in 0..6 {
        let (address, size) = match number {
            1 => (0xfebd_1000, 4_096),
            4 => (0xc000_0000, 16_384),
            _ => (0, 0),
        };
        let answer = init.ask(area(0x18, number));
        assert_eq!(answer, Ok(Answer::Area { address, size }));
    }
    assert_eq!(init.ask(hand_over(0x18, 7)), Ok(Answer::HandOver));

    let driver = server.client(7);
    let answer = driver.ask(read(0, Width::Two));
    assert_eq!(answer, Ok(Answer::ReadSetting { value: 0x1af4 }));
    assert_eq!(driver.ask(TABLE), Ok(Answer::SwitchOn));
    assert!(world.device(0x18, |disk| disk.uses_ram()));
    root.end(7);
    server.signal(1);
    assert!(!world.device(0x18, |disk| disk.uses_ram()));
    assert_eq!(init.ask(take_back(0x18)), Ok(Answer::TakeBack));

    assert_eq!(init.ask(hand_over(0x18, 8)), Ok(Answer::HandOver));
    let describe = server.client(8).ask(Request::Describe);
    assert_eq!(describe, Ok(Answer::Describe { version: VERSION }));
}

#[test]
fn it_follows_bridges_and_functions() {
    let world = Shared::new([
        // Two functions, with a hole in between.
        (0x0000, Paper::disk().with_more()),
        (0x0003, Paper::disk()),
        // The first function does not mention the second one.
        (0x0008, Paper::disk()),
        (0x0009, Paper::disk()),
        // No first function, so no device.
        (0x0011, Paper::disk()),
        (0x0018, Paper::bridge(5)),
        (0x0020, Paper::bridge(2)),
        (0x00ff, Paper::disk()),
        // Behind another bridge.
        (0x0200, Paper::bridge(3)),
        (0x03f8, Paper::disk()),
        (0x0500, Paper::disk()),
        // No bridge leads there.
        (0x0600, Paper::disk()),
    ]);
    let root = StandIn::root();
    let server = start(&root, &world);
    let expected = [0, 3, 8, 0x18, 0x20, 0x200, 0x3f8, 0x500];
    assert_eq!(list(&server), expected);
    assert_eq!(server.server().count(), expected.len());
    let world = world.0.borrow();
    assert_eq!((world.mapped, world.most), (0, 256), "one bus at a time");
}

#[test]
fn a_wrong_bridge_does_not_make_the_search_endless() {
    let world = Shared::new([
        // To itself, twice to the same bus, and out of the area.
        (0x1000, Paper::bridge(0x10)),
        (0x1008, Paper::bridge(0x12)),
        (0x1010, Paper::bridge(0x12)),
        (0x1018, Paper::bridge(0x14)),
        (0x1020, Paper::bridge(3)),
        // Back to the start, and on.
        (0x1200, Paper::bridge(0x10)),
        (0x1208, Paper::bridge(0x13)),
        (0x1300, Paper::disk()),
        (0x1400, Paper::disk()),
        (0x0300, Paper::disk()),
    ]);
    let root = StandIn::root();
    let buses = Buses {
        first: 0x10,
        count: 4,
    };
    let server = start_with(&root, &world, buses, |problem| panic!("{problem}"));
    let expected = [
        0x1000, 0x1008, 0x1010, 0x1018, 0x1020, 0x1200, 0x1208, 0x1300,
    ];
    assert_eq!(list(&server), expected);
}

#[test]
fn only_init_decides_and_only_a_driver_drives() {
    let world = Shared::new([(8, Paper::disk())]);
    let root = StandIn::root();
    let server = start(&root, &world);
    let not_allowed = || error(Error::NotAllowed);
    assert_eq!(server.client(1).ask(hand_over(8, 7)), Ok(Answer::HandOver));
    for client in [7, 9] {
        let client = server.client(client);
        let from = Place(0);
        assert_eq!(client.ask(Request::NextDevice { from }), not_allowed());
        // Also for a place without a device.
        assert_eq!(client.ask(area(9, 0)), not_allowed());
        assert_eq!(client.ask(hand_over(9, 9)), not_allowed());
        assert_eq!(client.ask(take_back(8)), not_allowed());
    }
    for client in [1, 9] {
        let client = server.client(client);
        assert_eq!(client.ask(read(0, Width::One)), not_allowed());
        assert_eq!(client.ask(TABLE), not_allowed());
    }
}

#[test]
fn it_measures_areas() {
    let paper = Paper::new(1, 0x02_0000)
        // Ports, whose second half is no area.
        .with_area(0, 0xc001, !0x1f | 1)
        // 64 bits, above 4 GiB, and 8 GiB large.
        .with_area(1, 0x0000_000c, 0)
        .with_area(2, 0x0000_0008, !1)
        // As old as the ISA bus.
        .with_area(3, 0x000d_0002, !0xffff)
        // 64 bits, but there is no register for the second half.
        .with_area(5, 0x8000_0004, !0xfff)
        .with_command(MEMORY | PORTS);
    let before = paper.settings.clone();
    let world = Shared::new([(8, paper)]);
    let root = StandIn::root();
    let server = start(&root, &world);
    let expected = [
        (0, 0),
        (0x8_0000_0000, 0x2_0000_0000),
        (0, 0),
        (0x000d_0000, 0x1_0000),
        (0, 0),
        (0, 0),
    ];
    for (number, (address, size)) in (0..).zip(expected) {
        let answer = server.client(1).ask(area(8, number));
        assert_eq!(answer, Ok(Answer::Area { address, size }), "area {number}");
    }
    assert_eq!(world.device(8, |device| device.settings.clone()), before);
    assert_eq!(world.0.borrow().mapped, 0);
}

#[test]
fn errors_count_in_the_order_of_the_page() {
    let world = Shared::new([
        (0, Paper::bridge(0)),
        (8, Paper::disk()),
        (16, Paper::disk()),
    ]);
    let root = StandIn::root();
    let server = start(&root, &world);
    let init = server.client(1);
    for request in [area(9, 0), hand_over(9, 7), take_back(9)] {
        assert_eq!(init.ask(request), error(Error::NotFound));
    }
    for request in [area(0, 0), hand_over(0, 7), take_back(0)] {
        assert_eq!(init.ask(request), error(Error::NotAllowed));
    }
    assert_eq!(init.ask(hand_over(8, 7)), Ok(Answer::HandOver));
    // The same device, and the same program.
    for request in [hand_over(8, 8), hand_over(16, 7), area(8, 0)] {
        assert_eq!(init.ask(request), error(Error::AlreadyExists));
    }
    assert_eq!(init.ask(take_back(8)), Ok(Answer::TakeBack));
    assert_eq!(init.ask(hand_over(16, 7)), Ok(Answer::HandOver));

    let driver = server.client(7);
    let wrong = |argument| error(Error::InvalidArgument(argument));
    let mut message = protocol::TypedRequest::encode(&read(0, Width::One));
    for (words, argument) in [
        ([4_096, 3], Argument::Word1),
        ([4_095, 3], Argument::Word2),
        ([4_095, 2], Argument::Word1),
    ] {
        [message.words[0], message.words[1]] = words;
        // Somebody who may not read at all hears the same.
        for client in [7, 9] {
            let answer = server.message(client, message).unwrap();
            assert_eq!(answer.results::<1>().map(drop), wrong(argument));
        }
    }
    let answer = driver.ask(read(4_095, Width::One));
    assert_eq!(answer, Ok(Answer::ReadSetting { value: 0 }));
}

#[test]
fn thirty_two_devices_can_have_drivers() {
    let count = u16::try_from(MAX_HANDED_OVER).unwrap();
    let mut devices: Vec<_> = (0..32).map(|n| (n * 8, Paper::disk())).collect();
    devices[0].1 = Paper::disk().with_more();
    devices.push((1, Paper::disk()));
    let world = Shared::new(devices);
    let root = StandIn::root();
    let server = start(&root, &world);
    let init = server.client(1);
    for number in 0..count {
        let program = 100 + u64::from(number);
        assert_eq!(
            init.ask(hand_over(number * 8, program)),
            Ok(Answer::HandOver)
        );
        let answer = server.client(program).ask(TABLE);
        assert_eq!(answer, Ok(Answer::SwitchOn));
    }
    assert_eq!(init.ask(hand_over(1, 99)), error(Error::LimitReached));
    assert_eq!(init.ask(take_back(0)), Ok(Answer::TakeBack));
    assert_eq!(init.ask(hand_over(1, 99)), Ok(Answer::HandOver));
    assert_eq!(server.client(99).ask(TABLE), Ok(Answer::SwitchOn));
}

#[test]
fn off_means_no_ram_and_no_interrupts() {
    let world = Shared::new([(8, Paper::disk())]);
    world.device(8, |disk| {
        // The firmware has used both kinds of messages, and holds those of the table back.
        disk.set(0x9a, &0x0081_u16.to_le_bytes());
        disk.set(0x86, &0xc003_u16.to_le_bytes());
    });
    let root = StandIn::root();
    let server = start(&root, &world);
    let state = || world.device(8, |disk| (disk.command(), disk.get(0x9a), disk.get(0x86)));
    let off = (PORTS | MEMORY | NO_LINE, 0x0080, 0x4003);
    let on = (off.0 | USE_RAM, 0x0080, 0x8003);

    let init = server.client(1);
    assert_eq!(init.ask(hand_over(8, 7)), Ok(Answer::HandOver));
    assert_eq!(state(), off);
    for _ in 0..2 {
        let answer = server.client(7).ask(TABLE);
        assert_eq!((answer, state()), (Ok(Answer::SwitchOn), on));
    }
    assert_eq!(init.ask(take_back(8)), Ok(Answer::TakeBack));
    assert_eq!(state(), (off.0, 0x0080, 0x0003));
    // The old driver has lost it.
    let answer = server.client(7).ask(TABLE);
    assert_eq!(answer, error(Error::NotAllowed));
}

#[test]
fn registers_answer_after_a_hand_over() {
    let world = Shared::new([(8, Paper::disk().with_command(0))]);
    let root = StandIn::root();
    let server = start(&root, &world);
    let answer = server.client(1).ask(hand_over(8, 7));
    assert_eq!(answer, Ok(Answer::HandOver));
    let command = world.device(8, |disk| disk.command());
    assert_eq!(command, MEMORY | NO_LINE);
}

#[test]
fn a_device_without_a_table_for_messages_stays_off() {
    let circle = {
        let mut paper = Paper::disk().with_capabilities(&[(0x40, 0x09), (0x50, 0x05)]);
        paper.settings[0x51] = 0x43;
        paper
    };
    let mut nowhere = Paper::disk().with_capabilities(&[(0x40, 0x09)]);
    // Into the settings that every device has.
    nowhere.settings[0x41] = 0x10;
    let mut no_list = Paper::disk();
    no_list.settings[STATUS] = 0;
    let world = Shared::new([(8, circle), (16, nowhere), (24, no_list)]);
    let root = StandIn::root();
    let server = start(&root, &world);
    for (place, program) in [(8, 7), (16, 8), (24, 9)] {
        let answer = server.client(1).ask(hand_over(place, program));
        assert_eq!(answer, Ok(Answer::HandOver));
        let answer = server.client(program).ask(TABLE);
        assert_eq!(answer, error(NO_MESSAGES));
        assert!(!world.device(place, |device| device.uses_ram()));
        assert_eq!(server.client(1).ask(take_back(place)), Ok(Answer::TakeBack));
    }
}

#[test]
fn it_waits_until_a_device_is_quiet_but_not_for_ever() {
    let world = Shared::new([(8, Paper::disk())]);
    let root = StandIn::root();
    let server = start(&root, &world);
    // Nobody has the device.
    for (busy, waited) in [(0, 0), (7, 7), (u32::MAX, 100)] {
        world.device(8, |disk| {
            disk.busy = busy;
            *disk = disk.clone().with_command(MEMORY | USE_RAM);
        });
        world.0.borrow_mut().waited = 0;
        assert_eq!(server.client(1).ask(take_back(8)), Ok(Answer::TakeBack));
        assert_eq!(world.0.borrow().waited, waited);
        assert!(!world.device(8, |disk| disk.uses_ram()));
    }
    // It disappears meanwhile, and answers with ones from then on.
    world.0.borrow_mut().waited = 0;
    world.0.borrow_mut().vanish = Some(3);
    for waited in [3, 0] {
        assert_eq!(server.client(1).ask(take_back(8)), Ok(Answer::TakeBack));
        assert_eq!(std::mem::take(&mut world.0.borrow_mut().waited), waited);
    }
}

#[test]
fn after_the_end_of_its_driver_a_device_waits_for_init() {
    let world = Shared::new([(8, Paper::disk())]);
    let root = StandIn::root();
    let server = start(&root, &world);
    let init = server.client(1);
    assert_eq!(init.ask(hand_over(8, 7)), Ok(Answer::HandOver));
    // It ends before it has asked anything, and a request of it comes late.
    root.end(7);
    server.signal(1);
    let answer = server.client(7).ask(TABLE);
    assert_eq!(answer, error(Error::Gone));
    assert!(!world.device(8, |disk| disk.uses_ram()));
    assert_eq!(init.ask(hand_over(8, 9)), error(Error::AlreadyExists));
    assert_eq!(init.ask(take_back(8)), Ok(Answer::TakeBack));
    assert_eq!(init.ask(hand_over(8, 9)), Ok(Answer::HandOver));
    assert_eq!(world.0.borrow().mapped, 1);
}

#[test]
fn it_says_which_bus_it_cannot_reach() {
    let world = Shared::new([
        (0, Paper::bridge(1)),
        (8, Paper::bridge(2)),
        (0x100, Paper::disk()),
        (0x200, Paper::disk()),
    ]);
    world.0.borrow_mut().left = Some(1);
    let root = StandIn::root();
    let buses = Buses { first: 0, count: 3 };
    let mut problems = Vec::new();
    let server = start_with(&root, &world, buses, |problem| problems.push(problem));
    assert_eq!(problems, [Problem::Unreachable(1), Problem::Unreachable(2)]);
    assert_eq!(list(&server), [0, 8]);
    assert_eq!(
        problems[0].to_string(),
        "it cannot reach the settings of bus 01"
    );
}

#[test]
fn without_memory_for_the_settings_a_request_fails() {
    let world = Shared::new([(8, Paper::disk())]);
    let root = StandIn::root();
    let server = start(&root, &world);
    world.0.borrow_mut().left = Some(0);
    for request in [area(8, 1), hand_over(8, 7), take_back(8)] {
        assert_eq!(server.client(1).ask(request), error(Error::LimitReached));
    }
    // Once a device is handed over, it can always be switched off.
    world.0.borrow_mut().left = Some(1);
    assert_eq!(server.client(1).ask(hand_over(8, 7)), Ok(Answer::HandOver));
    assert_eq!(server.client(7).ask(TABLE), Ok(Answer::SwitchOn));
    assert_eq!(server.client(1).ask(take_back(8)), Ok(Answer::TakeBack));
    assert!(!world.device(8, |disk| disk.uses_ram()));
}

/// A device with one message in its settings, whose capability is at 0x50.
fn with_message(control: u16) -> Paper {
    let mut paper = Paper::new(1, 0x0c_0330).with_capabilities(&[(0x40, 0x10), (0x50, 0x05)]);
    paper.set(0x52, &control.to_le_bytes());
    // Whatever was there. The server must overwrite what it uses, and only that.
    paper.set(0x54, &[0xaa; 20]);
    paper
}

/// Bits of the register at 0x52.
const ON: u16 = 1;
const LONG: u16 = 1 << 7;
const MASK: u16 = 1 << 8;

const fn message(address: u64, value: u16) -> Request {
    Request::SwitchOn { address, value }
}

#[test]
fn one_message_is_written_into_the_settings() {
    let address: u64 = 0xfee0_1004;
    let long: u64 = 0x12_fee0_1004;
    // The bytes after the control: the address, the value, and what holds the message back.
    let short = [0x04, 0x10, 0xe0, 0xfe, 0x34, 0x12, 0xaa, 0xaa];
    let upper = [
        0x04, 0x10, 0xe0, 0xfe, 0x12, 0, 0, 0, 0x34, 0x12, 0xaa, 0xaa,
    ];
    let lower = [0x04, 0x10, 0xe0, 0xfe, 0, 0, 0, 0, 0x34, 0x12, 0xaa, 0xaa];
    let after = [0xaa; 4];
    // The one bit for the only message is 0, and the others stay.
    let mask = [0xaa, 0xaa, 0xaa, 0xaa];
    let cases: [(u16, u64, Vec<u8>); 6] = [
        (0, address, [&short[..], &after].concat()),
        (MASK, address, [&short[..], &mask, &after].concat()),
        (LONG, address, [&lower[..], &after].concat()),
        (LONG, long, [&upper[..], &after].concat()),
        (LONG | MASK, address, [&lower[..], &mask, &after].concat()),
        (LONG | MASK, long, [&upper[..], &mask, &after].concat()),
    ];
    for (kind, address, expected) in cases {
        for is_held_back in [false, true] {
            // The device could send 32 messages, and the firmware has chosen 8.
            let mut paper = with_message(kind | 0b0011_1010);
            let mask_at = 0x54 + expected.len() - 8;
            if is_held_back && kind & MASK != 0 {
                paper.settings[mask_at] = 0xab;
            }
            let world = Shared::new([(8, paper)]);
            let root = StandIn::root();
            let server = start(&root, &world);
            assert_eq!(server.client(1).ask(hand_over(8, 7)), Ok(Answer::HandOver));
            for _ in 0..2 {
                let answer = server.client(7).ask(message(address, 0x1234));
                assert_eq!(answer, Ok(Answer::SwitchOn));
                world.device(8, |device| {
                    let end = 0x54 + expected.len();
                    assert_eq!(device.settings[0x54..end], expected, "{kind:#x}");
                    assert_eq!(device.get(0x52), kind | 0b0000_1010 | ON);
                    assert_eq!(device.command(), USE_RAM | MEMORY | NO_LINE);
                });
            }
            // The value 0 is one like any other.
            let answer = server.client(7).ask(message(0xfee0_0000, 0));
            assert_eq!(answer, Ok(Answer::SwitchOn));
            let start = world.device(8, |device| device.settings[0x54..0x58].to_vec());
            assert_eq!(start, [0, 0, 0xe0, 0xfe]);
            root.end(7);
            server.signal(1);
            let state = world.device(8, |device| (device.command(), device.get(0x52) & ON));
            assert_eq!(state, (MEMORY | NO_LINE, 0));
        }
    }
}

#[test]
fn a_message_that_does_not_fit_changes_nothing() {
    let old = with_message(MASK);
    // It has only the table.
    let table = Paper::new(1, 0x0c_0330).with_capabilities(&[(0x50, 0x11)]);
    let world = Shared::new([(8, old), (16, table), (24, Paper::new(1, 0))]);
    let root = StandIn::root();
    let server = start(&root, &world);
    for (place, program) in [(8, 7), (16, 8), (24, 9)] {
        let answer = server.client(1).ask(hand_over(place, program));
        assert_eq!(answer, Ok(Answer::HandOver));
    }
    let too_high = error(Error::InvalidArgument(Argument::Word1));
    let settings = |place| world.device(place, |device| device.settings.clone());
    for is_on in [false, true] {
        for (place, program, request, expected) in [
            (8, 7, message(1 << 32, 1), too_high),
            (8, 7, message(!3, 1), too_high),
            (8, 7, TABLE, error(NO_MESSAGES)),
            // It has no such address at all, so this counts.
            (16, 8, message(1 << 32, 1), error(NO_MESSAGES)),
            (16, 8, message(0xfee0_0000, 1), error(NO_MESSAGES)),
            (24, 9, message(0xfee0_0000, 1), error(NO_MESSAGES)),
            (24, 9, TABLE, error(NO_MESSAGES)),
        ] {
            let before = settings(place);
            assert_eq!(server.client(program).ask(request), expected);
            assert_eq!(settings(place), before, "{request:?}");
        }
        if !is_on {
            // They stay on too.
            for (program, request) in [(7, message(0xffff_fffc, 1)), (8, TABLE)] {
                assert_eq!(server.client(program).ask(request), Ok(Answer::SwitchOn));
            }
        }
    }
}

/// Only one way is ever on, and nothing arrives by the old line.
#[test]
fn a_driver_can_change_the_way() {
    let world = Shared::new([(8, Paper::disk())]);
    world.device(8, |disk| disk.set(0x86, &0x4003_u16.to_le_bytes()));
    let root = StandIn::root();
    let server = start(&root, &world);
    assert_eq!(server.client(1).ask(hand_over(8, 7)), Ok(Answer::HandOver));
    let state = || world.device(8, |disk| (disk.command(), disk.get(0x9a), disk.get(0x86)));
    let command = PORTS | MEMORY | NO_LINE | USE_RAM;
    for _ in 0..2 {
        let answer = server.client(7).ask(message(0xfee0_0000, 5));
        assert_eq!(answer, Ok(Answer::SwitchOn));
        let (now, old, table) = state();
        assert_eq!((now, old & 1, table & 0x8000), (command, 1, 0));
        assert_eq!(server.client(7).ask(TABLE), Ok(Answer::SwitchOn));
        let (now, old, table) = state();
        assert_eq!((now, old & 1, table & 0xc000), (command, 0, 0x8000));
    }
}

/// Something that happens.
#[derive(Clone, Copy, Debug)]
enum Step {
    HandOver(u16, u64),
    TakeBack(u16),
    SwitchOn(u64),
    /// The program ends, and another one takes its place, with a new number.
    End(u64),
    Area(u16, u8),
}

fn step() -> impl Strategy<Value = Step> {
    let place = 0..6_u16;
    let program = 0..6_u64;
    prop_oneof![
        4 => (place.clone(), program.clone()).prop_map(|(place, program)| Step::HandOver(place, program)),
        2 => place.clone().prop_map(Step::TakeBack),
        4 => program.clone().prop_map(Step::SwitchOn),
        2 => program.prop_map(Step::End),
        1 => (place, 0..6_u8).prop_map(|(place, number)| Step::Area(place, number)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Only a device whose driver runs, and has asked for it, can use RAM.
    #[test]
    fn a_device_uses_ram_only_with_a_driver(steps in prop::collection::vec(step(), 1..60)) {
        let world = Shared::new((0..5).map(|n| (n * 8, Paper::disk().with_command(MEMORY))));
        let root = StandIn::root();
        let server = start(&root, &world);
        let init = server.client(1);
        // Which program has each device, and which devices are on.
        let mut owners = BTreeMap::new();
        let mut on = BTreeSet::new();
        // Each end makes a new number.
        let mut numbers = [10, 20, 30, 40, 50, 60];
        for step in steps {
            match step {
                Step::HandOver(device, program) => {
                    let program = numbers[usize::try_from(program).unwrap()];
                    let expected = if device == 5 {
                        error(Error::NotFound)
                    } else if owners.contains_key(&device) || owners.values().any(|owner| *owner == program) {
                        error(Error::AlreadyExists)
                    } else {
                        owners.insert(device, program);
                        Ok(Answer::HandOver)
                    };
                    prop_assert_eq!(init.ask(hand_over(device * 8, program)), expected);
                }
                Step::TakeBack(device) => {
                    let expected = if device == 5 { error(Error::NotFound) } else { Ok(Answer::TakeBack) };
                    prop_assert_eq!(init.ask(take_back(device * 8)), expected);
                    owners.remove(&device);
                    on.remove(&device);
                }
                Step::SwitchOn(program) => {
                    let program = numbers[usize::try_from(program).unwrap()];
                    let device = owners.iter().find(|(_, owner)| **owner == program);
                    let expected = match device {
                        Some((device, _)) => {
                            on.insert(*device);
                            Ok(Answer::SwitchOn)
                        }
                        None => error(Error::NotAllowed),
                    };
                    prop_assert_eq!(server.client(program).ask(TABLE), expected);
                }
                Step::End(index) => {
                    let number = &mut numbers[usize::try_from(index).unwrap()];
                    root.end(*number);
                    server.signal(1);
                    on.retain(|device| owners.get(device) != Some(number));
                    *number += 100;
                }
                Step::Area(device, number) => {
                    let answer = init.ask(area(device * 8, number));
                    let is_free = device < 5 && !owners.contains_key(&device);
                    prop_assert_eq!(answer.is_ok(), is_free);
                }
            }
            for device in 0..5 {
                let uses_ram = world.device(device * 8, |device| device.uses_ram());
                prop_assert_eq!(uses_ram, on.contains(&device));
            }
            prop_assert_eq!(usize::from(world.0.borrow().mapped), owners.len());
        }
    }

    /// Whatever is in the settings, the search ends, and the list is sorted.
    #[test]
    fn any_settings_give_a_list(
        devices in prop::collection::vec((any::<u16>(), prop::collection::vec(any::<u8>(), 256), any::<bool>()), 0..40),
        first in 0..4_u8,
    ) {
        let papers = devices.into_iter().enumerate().map(|(index, (place, bytes, is_bridge))| {
            let mut paper = if is_bridge { Paper::bridge(bytes[0]) } else { Paper::disk() };
            if !is_bridge {
                paper.set(0, &bytes);
                paper.express = None;
            }
            // Many on the first buses, so that the search finds them.
            let place = if index % 2 == 0 { place & 0x3f8 } else { place };
            (place, paper)
        });
        let world = Shared::new(papers);
        let root = StandIn::root();
        let server = start_with(&root, &world, Buses { first, count: 100 }, |_| {});
        let places = list(&server);
        prop_assert!(places.is_sorted_by(|a, b| a < b));
        for place in places {
            let bus = place >> 8;
            prop_assert!((u16::from(first)..u16::from(first) + 100).contains(&bus));
            // The lists of capabilities are random too.
            if server.client(1).ask(hand_over(place, 7)).is_ok() {
                let _ = server.client(7).ask(TABLE);
                let _ = server.client(7).ask(message(0xfee0_0000, 1));
                prop_assert_eq!(server.client(1).ask(take_back(place)), Ok(Answer::TakeBack));
                prop_assert!(!world.device(place, |device| device.uses_ram()));
            }
        }
    }
}
