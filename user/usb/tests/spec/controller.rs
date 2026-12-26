//! A controller on paper, written from "eXtensible Host Controller Interface for Universal Serial
//! Bus", revision 1.2. The numbers of sections in this file are those of that document.
//!
//! It does what a real one does, and stops the test wherever the document says that software
//! "shall" do something else, or that the behaviour is undefined.

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};

use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

use crate::bus::{Bus, Device, Kind, Link, MS, Packet, Place, Reply, Setup, Speed};
use crate::stick::{Moved, Way};

/// Where the registers are, and how many bytes.
pub const REGISTERS: u64 = 0xfe40_0000;
pub const SIZE: u64 = 0x1_0000;
/// Where the table for the messages is, if it has an area of its own.
pub const TABLE: u64 = 0xfe50_0000;

/// How the device can send its interrupts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ways {
    /// With a table among the registers.
    MsiX,
    /// With a table in an area of its own.
    MsiXApart,
    Msi,
    Both,
    None,
}

impl Ways {
    pub fn has_table(self) -> bool {
        matches!(self, Self::MsiX | Self::MsiXApart | Self::Both)
    }
}

/// What the firmware does when somebody asks for the controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Firmware {
    /// There is no register to ask.
    Unknown,
    /// It does not use the controller.
    Away,
    /// It uses the controller, and lets it go after so many microseconds.
    LetsGo(u64),
    /// It never does.
    Stays,
}

/// In what state the driver finds the controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Before {
    Stopped,
    /// The firmware has left it running.
    Running,
    /// It has stopped with errors.
    Broken,
    /// It is not ready for so many microseconds.
    NotReady(u64),
}

/// What kind of controller it is.
#[derive(Clone, Debug)]
pub struct Shape {
    pub ids: (u16, u16),
    pub ways: Ways,
    pub has_wide_contexts: bool,
    pub takes_64_bits: bool,
    pub scratchpad: u16,
    /// The register with the sizes of Pages. Bit 0 stands for 4,096 bytes.
    pub page_sizes: u32,
    pub slots: u8,
    /// Whether it gives out the highest slot first.
    pub counts_down: bool,
    pub interrupters: u16,
    pub ports: u8,
    /// The first port and the number of ports in each part of the list.
    pub usb2: Vec<(u8, u8)>,
    pub usb3: Vec<(u8, u8)>,
    /// The numbers for the full, low and high speed, if the list names them.
    pub speeds: Option<[u8; 3]>,
    /// Where the registers of each kind are.
    pub operational: u32,
    pub doorbells: u32,
    pub runtime: u32,
    pub list: u32,
    pub table: u32,
    pub firmware: Firmware,
    pub before: Before,
    /// Whether the ports have power after the reset.
    pub has_power: bool,
}

impl Default for Shape {
    fn default() -> Self {
        Self {
            ids: (0x8086, 0xa36d),
            ways: Ways::MsiX,
            has_wide_contexts: false,
            takes_64_bits: true,
            scratchpad: 0,
            page_sizes: 1,
            slots: 64,
            counts_down: false,
            interrupters: 8,
            ports: 8,
            usb2: vec![(1, 4)],
            usb3: vec![(5, 4)],
            speeds: None,
            operational: 0x80,
            doorbells: 0x3000,
            runtime: 0x2000,
            list: 0x8000,
            table: 0x4000,
            firmware: Firmware::Unknown,
            before: Before::Stopped,
            has_power: true,
        }
    }
}

impl Shape {
    pub fn is_usb2(&self, port: u8) -> bool {
        let mut parts = self.usb2.iter();
        parts.any(|(first, count)| (*first..=first + (count - 1)).contains(&port))
    }

    pub fn is_usb3(&self, port: u8) -> bool {
        let mut parts = self.usb3.iter();
        parts.any(|(first, count)| (*first..=first + (count - 1)).contains(&port))
    }

    pub fn speed(&self, speed: Speed) -> u8 {
        let [full, low, high] = self.speeds.unwrap_or([1, 2, 3]);
        match speed {
            Speed::Full => full,
            Speed::Low => low,
            Speed::High => high,
            Speed::Super(number) => number,
        }
    }

    /// The port of USB 2 or of USB 3 that belongs to the same hole in the case, with the usual
    /// order of both (4.24.2.2).
    pub fn other_half(&self, port: u8) -> Option<u8> {
        let list = |parts: &[(u8, u8)]| -> Vec<u8> {
            let ports = parts
                .iter()
                .flat_map(|(first, count)| *first..first + count);
            ports.collect()
        };
        let (usb2, usb3) = (list(&self.usb2), list(&self.usb3));
        let find = |from: &[u8], to: &[u8]| {
            let index = from.iter().position(|other| *other == port)?;
            to.get(index).copied()
        };
        find(&usb2, &usb3).or_else(|| find(&usb3, &usb2))
    }

    /// The list of what the controller can do besides (7), as words.
    fn extended(&self) -> Vec<u32> {
        let mut parts = Vec::new();
        // Something of its maker, which nobody else knows.
        parts.push(vec![192, 0xffff_ffff, 0, 0]);
        for (first, count) in &self.usb3 {
            parts.push(vec![
                0x0300_0002,
                0x2042_5355,
                u32::from(*count) << 8 | u32::from(*first),
                0,
            ]);
        }
        if self.firmware != Firmware::Unknown {
            parts.push(vec![1, 0]);
        }
        for (first, count) in &self.usb2 {
            let mut part = vec![
                0x0200_0002,
                0x2042_5355,
                u32::from(*count) << 8 | u32::from(*first),
                0,
            ];
            if let Some([full, low, high]) = self.speeds {
                part[2] |= 3 << 28;
                part.push(12 << 16 | 2 << 4 | u32::from(full));
                part.push(1_500 << 16 | 1 << 4 | u32::from(low));
                part.push(480 << 16 | 2 << 4 | u32::from(high));
            }
            parts.push(part);
        }
        let count = parts.len();
        let mut words = Vec::new();
        for (index, mut part) in parts.into_iter().enumerate() {
            // A gap of one word between two parts.
            part.push(0);
            if index + 1 < count {
                part[0] |= u32::try_from(part.len()).unwrap() << 8;
            }
            words.extend(part);
        }
        words
    }
}

/// A kind of command that goes wrong.
#[derive(Clone, Copy, Debug)]
pub struct Wrong {
    /// The number of the command (6.4.6).
    pub command: u32,
    pub skip: usize,
    pub count: usize,
    /// With which code it ends. `None` if it never does.
    pub code: Option<u32>,
}

/// What goes wrong with the controller itself.
#[derive(Clone, Debug, Default)]
pub struct Trouble {
    pub never_stops: bool,
    pub never_resets: bool,
    pub never_gets_ready: bool,
    pub ignores_abort: bool,
    pub wrong: Vec<Wrong>,
    /// How much later events come, those of ports and all others.
    pub port_delay: u64,
    pub delay: u64,
    /// Whether an endpoint goes on silently when its device is gone.
    pub is_quiet: bool,
}

pub const ENABLE_SLOT: u32 = 9;
pub const DISABLE_SLOT: u32 = 10;
pub const ADDRESS_DEVICE: u32 = 11;
pub const CONFIGURE: u32 = 12;
pub const EVALUATE: u32 = 13;
pub const RESET_ENDPOINT: u32 = 14;
pub const STOP_ENDPOINT: u32 = 15;
pub const SET_DEQUEUE: u32 = 16;
const RESET_DEVICE: u32 = 17;
const NO_OP: u32 = 23;

const SUCCESS: u32 = 1;
const BABBLE: u32 = 3;
const TRANSACTION: u32 = 4;
const STALL: u32 = 6;
const NO_SLOTS: u32 = 9;
const NOT_ENABLED: u32 = 11;
const SHORT: u32 = 13;
const WRONG_STATE: u32 = 19;
const RING_FULL: u32 = 21;
const RING_STOPPED: u32 = 24;
const ABORTED: u32 = 25;
const STOPPED: u32 = 26;
const STOPPED_BETWEEN: u32 = 27;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Running = 1,
    Halted = 2,
    Stopped = 3,
}

/// The control request that goes on.
#[derive(Debug)]
struct Request {
    setup: Setup,
    reply: Reply,
    has_data: bool,
}

#[derive(Debug)]
struct Endpoint {
    state: State,
    packet: usize,
    /// Its address, 0 for the endpoint 0.
    address: u8,
    /// How often it asks.
    interval: u64,
    dequeue: u64,
    cycle: bool,
    /// Whether it works on the ring, because of the doorbell.
    is_active: bool,
    due: Option<u64>,
    /// When it has asked last.
    asked: u64,
    request: Option<Request>,
    /// How many bytes of the TRB have come.
    moved: usize,
    is_odd: bool,
    /// The part that only bulk endpoints have.
    bulk: Option<Bulk>,
}

#[derive(Clone, Copy, Debug)]
struct Bulk {
    way: Way,
    /// The number of the next packet, and the highest one.
    count: u8,
    last: u8,
    /// How long one packet takes.
    pace: u64,
    /// Whether some TRBs of this TD are over already.
    is_within: bool,
}

/// RAM that a bulk endpoint uses for a transfer. The controller can read and write it until it has
/// said that the transfer is over, or that the endpoint has stopped.
#[derive(Debug)]
pub struct Use {
    slot: u8,
    index: u8,
    pub place: Place,
    start: u64,
    length: usize,
    /// What will be there in the end, if it receives. Until then, there is only garbage.
    content: Option<Vec<u8>>,
    /// Whether the transfer is over, and only the driver has not heard of it.
    is_over: bool,
}

/// An event that waits for its time, and the bulk endpoint whose transfer is over with it.
type Event = (u64, [u32; 4], Option<(u8, u8)>);

#[derive(Debug)]
struct Slot {
    /// 0 is enabled, 1 is default, 2 has an address, 3 is configured (6.2.2).
    state: u32,
    place: Place,
    address: u8,
    /// Whether the driver has said that it is a hub, how many ports it has, and whether it has a
    /// translator for each.
    hub: Option<(u8, bool)>,
    endpoints: BTreeMap<u8, Endpoint>,
    /// Where the controller writes about the device, and what it has written.
    context: u64,
    written: Vec<u8>,
    /// Whether the controller has refused to stop one of its endpoints. Then the driver can only
    /// disable it as it is.
    cannot_stop: bool,
}

#[derive(Debug)]
struct Command {
    place: u64,
    trb: [u32; 4],
    due: Option<u64>,
    reply: Option<Reply>,
}

/// The event ring (4.9.4).
#[derive(Debug)]
struct Events {
    segments: Vec<(u64, u32)>,
    segment: usize,
    index: u32,
    cycle: bool,
    is_full: bool,
}

impl Events {
    fn place(&self) -> u64 {
        self.segments[self.segment].0 + 16 * u64::from(self.index)
    }

    /// The segment and the index after the next event, and whether that is the first again.
    fn next(&self) -> (usize, u32, bool) {
        if self.index + 1 < self.segments[self.segment].1 {
            (self.segment, self.index + 1, false)
        } else if self.segment + 1 < self.segments.len() {
            (self.segment + 1, 0, false)
        } else {
            (0, 0, true)
        }
    }
}

type Root = &'static StandIn<RootStandIn>;

pub struct Controller {
    pub shape: Shape,
    pub trouble: Trouble,
    pub bus: Bus,
    root: Root,
    extended: Vec<u32>,
    /// Whether it may use RAM, and with which message for MSI.
    pub is_on: bool,
    message: Option<(u64, u16)>,
    /// What the driver has to use as the message.
    pub expected: (u64, u64),
    table: [u32; 4],
    /// Whether the program has connected its interrupt.
    pub is_connected: bool,
    /// Whether it has sent an interrupt that the world has not taken.
    pub interrupts: bool,
    /// Whether all registers show ones.
    pub is_gone: bool,
    /// The registers, and how many writes there have been.
    command_register: u32,
    status: u32,
    configured: u32,
    base_array: u64,
    ring_register: u64,
    management: u32,
    moderation: u32,
    table_size: u32,
    table_base: u64,
    event_register: u64,
    /// The register whose lower half has been written.
    half: Option<u32>,
    pub writes: usize,
    /// Whether the driver has reset it.
    pub was_reset: bool,
    pub was_ready_at: u64,
    /// When it asked the firmware.
    asked_firmware: Option<u64>,
    stops: Option<u64>,
    resets: Option<u64>,
    ready: Option<u64>,
    quiet_until: u64,
    is_ring_running: bool,
    dequeue: u64,
    cycle: bool,
    command: Option<Command>,
    aborts: Option<u64>,
    slots: BTreeMap<u8, Slot>,
    events: Option<Events>,
    outbox: VecDeque<Event>,
    ports_outbox: VecDeque<Event>,
    pub uses: Vec<Use>,
    garbage: u8,
    /// The ports that have told of a change that the driver has not cleared.
    told: Vec<u8>,
    is_pending: bool,
    is_handled: bool,
    next_interrupt: u64,
    scratchpad: Vec<u64>,
    /// How many commands of each kind it has begun.
    pub commands: Vec<u32>,
}

fn low(value: u64) -> u32 {
    u32::try_from(value & 0xffff_ffff).unwrap()
}

fn high(value: u64) -> u32 {
    u32::try_from(value >> 32).unwrap()
}

fn join(low: u32, high: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

fn byte(value: u32, shift: u32) -> u8 {
    (value >> shift).to_le_bytes()[0]
}

impl Controller {
    pub fn new(shape: Shape, root: Root) -> Self {
        let mut bus = Bus {
            reset_time: 50 * MS,
            ..Bus::default()
        };
        for port in 1..=shape.ports {
            let state = if shape.is_usb2(port) {
                crate::bus::Port::default()
            } else if shape.is_usb3(port) {
                crate::bus::Port::usb3()
            } else {
                continue;
            };
            bus.ports.insert(vec![port], state);
            bus.set_power(&[port], true, 0, 0);
        }
        let mut extended = shape.extended();
        let legacy = Self::legacy(&extended);
        if let Some(legacy) = legacy {
            if matches!(shape.firmware, Firmware::LetsGo(_) | Firmware::Stays) {
                extended[legacy] |= 1 << 16;
                // Every interrupt for the firmware, two that have come, and bits without a name
                // that have to stay as they are (7.1.2).
                extended[legacy + 1] = 0x6000_0000 | 0xe011 | 0x0a_0104;
            } else {
                extended[legacy + 1] = 0x0a_0104;
            }
        }
        let is_running = shape.before == Before::Running;
        let mut status = u32::from(!is_running);
        let mut ready = None;
        match shape.before {
            Before::Running => status |= 0x18,
            Before::Broken => status |= 0x1004,
            Before::NotReady(time) => {
                status |= 1 << 11;
                ready = Some(time);
            }
            Before::Stopped => {}
        }
        Self {
            extended,
            command_register: if is_running { 5 } else { 0 },
            status,
            ready,
            // What the firmware has left.
            configured: if is_running { 8 } else { 0 },
            base_array: if is_running { 0x7000_0000 } else { 0 },
            management: u32::from(is_running) * 2,
            moderation: 4_000,
            table_size: u32::from(is_running),
            table_base: if is_running { 0x7000_1000 } else { 0 },
            event_register: if is_running { 0x7000_2000 } else { 0 },
            is_ring_running: is_running,
            shape,
            trouble: Trouble::default(),
            bus,
            root,
            is_on: false,
            message: None,
            expected: (0, 0),
            table: [0, 0, 0, 1],
            is_connected: false,
            interrupts: false,
            is_gone: false,
            ring_register: 0,
            half: None,
            writes: 0,
            was_reset: false,
            was_ready_at: 0,
            asked_firmware: None,
            stops: None,
            resets: None,
            quiet_until: 0,
            dequeue: 0,
            cycle: false,
            command: None,
            aborts: None,
            slots: BTreeMap::new(),
            events: None,
            outbox: VecDeque::new(),
            ports_outbox: VecDeque::new(),
            uses: Vec::new(),
            garbage: 0,
            told: Vec::new(),
            is_pending: false,
            is_handled: false,
            next_interrupt: 0,
            scratchpad: Vec::new(),
            commands: Vec::new(),
        }
    }

    /// Where the part about the firmware is in the list.
    fn legacy(extended: &[u32]) -> Option<usize> {
        let mut place = 0;
        loop {
            let word = extended[place];
            if word & 0xff == 1 {
                return Some(place);
            }
            let next = usize::from(byte(word, 8));
            if next == 0 {
                return None;
            }
            place += next;
        }
    }

    /// The settings of the device, as in the specification of PCI.
    pub fn settings(&self) -> Vec<u8> {
        let mut settings = vec![0; 4_096];
        let mut put = |place: usize, value: u32, bytes: usize| {
            settings[place..place + bytes].copy_from_slice(&value.to_le_bytes()[..bytes]);
        };
        put(0, u32::from(self.shape.ids.0), 2);
        put(2, u32::from(self.shape.ids.1), 2);
        // It has a list, and may answer at its registers.
        put(4, 2, 2);
        put(6, 0x10, 2);
        put(8, 0x0c03_3010, 4);
        put(0x10, low(REGISTERS) | 4, 4);
        put(0x18, low(TABLE), 4);
        // First a part about saving power, then those for interrupts.
        put(0x34, 0x50, 1);
        put(0x50, 0x01, 1);
        let mut last = 0x51;
        if matches!(self.shape.ways, Ways::Msi | Ways::Both) {
            put(last, 0x70, 1);
            put(0x70, 0x05, 1);
            put(0x72, 0x86, 2);
            last = 0x71;
        }
        if self.shape.ways.has_table() {
            put(last, 0x90, 1);
            put(0x90, 0x11, 1);
            put(0x92, u32::from(self.shape.interrupters) - 1, 2);
            let is_apart = self.shape.ways == Ways::MsiXApart;
            put(0x94, self.shape.table | if is_apart { 2 } else { 0 }, 4);
            put(
                0x98,
                (self.shape.table + 0x800) | if is_apart { 2 } else { 0 },
                4,
            );
        }
        settings
    }

    pub fn has(&self, address: u64) -> bool {
        let is_apart = self.shape.ways == Ways::MsiXApart;
        (REGISTERS..REGISTERS + SIZE).contains(&address)
            || is_apart && (TABLE..TABLE + SIZE).contains(&address)
    }

    // RAM.

    fn ram(&self, address: u64, length: usize) -> &'static [Cell<u8>] {
        assert!(self.is_on, "the controller may not use RAM yet");
        assert!(
            self.shape.takes_64_bits || address >> 32 == 0,
            "the controller takes only 32 bits, not {address:#x}"
        );
        let ram = self.root.server().device_pages(address);
        let ram = ram.unwrap_or_else(|| panic!("{address:#x} is no RAM for the controller"));
        assert!(
            ram.len() >= length,
            "{address:#x} + {length} leaves the RAM"
        );
        &ram[..length]
    }

    fn load(&self, address: u64, length: usize) -> Vec<u8> {
        self.ram(address, length).iter().map(Cell::get).collect()
    }

    fn store(&self, address: u64, bytes: &[u8]) {
        for (cell, byte) in self.ram(address, bytes.len()).iter().zip(bytes) {
            cell.set(*byte);
        }
    }

    fn words<const N: usize>(&self, address: u64) -> [u32; N] {
        let bytes = self.load(address, 4 * N);
        std::array::from_fn(|index| {
            u32::from_le_bytes(bytes[4 * index..4 * index + 4].try_into().unwrap())
        })
    }

    fn store_words(&self, address: u64, words: &[u32]) {
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        self.store(address, &bytes);
    }

    /// Reads the TRB at this place, and follows the links (4.11.5.1). Returns `None` if the ring
    /// is empty.
    fn fetch(&self, place: &mut u64, cycle: &mut bool, is_command: bool) -> Option<[u32; 4]> {
        for _ in 0..3 {
            let trb: [u32; 4] = self.words(*place);
            if (trb[3] & 1 != 0) != *cycle {
                return None;
            }
            if trb[3] >> 10 & 63 != 6 {
                return Some(trb);
            }
            let next = join(trb[0], trb[1]);
            let step = if is_command { 64 } else { 16 };
            assert_eq!(next % step, 0, "a link leads to {next:#x}");
            assert_eq!(trb[2] & 0x3f_ffff, 0, "reserved bits of a link");
            assert_eq!(trb[3] & 0xffff_03cc, 0, "reserved bits of a link");
            *cycle ^= trb[3] & 2 != 0;
            *place = next;
        }
        panic!("the ring has nothing but links");
    }

    fn after(place: u64) -> u64 {
        let next = place + 16;
        assert_eq!(place >> 16, next >> 16, "a ring crosses 64 KiB (4.9.2)");
        next
    }

    // Registers.

    /// The number of an operational register, a runtime register or a doorbell.
    fn locate(&self, address: u64) -> Register {
        if self.shape.ways.has_table() {
            let apart = self.shape.ways == Ways::MsiXApart;
            let base = if apart { TABLE } else { REGISTERS };
            let start = base + u64::from(self.shape.table);
            if (start..start + 16).contains(&address) {
                return Register::Table(usize::try_from((address - start) / 4).unwrap());
            }
        }
        let Some(place) = address.checked_sub(REGISTERS).filter(|place| *place < SIZE) else {
            return Register::Nothing;
        };
        let place = u32::try_from(place).unwrap();
        let shape = &self.shape;
        let within = |start: u32, size: u32| (start..start + size).contains(&place);
        let list = u32::try_from(self.extended.len()).unwrap() * 4;
        if place < 0x20 {
            Register::Capability(place)
        } else if within(shape.operational, 0x400 + 16 * u32::from(shape.ports)) {
            let place = place - shape.operational;
            match place.checked_sub(0x400) {
                None => Register::Operational(place),
                Some(port) => Register::Port(u8::try_from(port / 16 + 1).unwrap(), port % 16),
            }
        } else if within(shape.runtime, 0x20) {
            Register::Frame
        } else if within(shape.runtime + 0x20, 0x20) {
            Register::Interrupter(place - shape.runtime - 0x20)
        } else if within(shape.doorbells, 4 * (u32::from(shape.slots) + 1)) {
            Register::Doorbell(u8::try_from((place - shape.doorbells) / 4).unwrap())
        } else if within(shape.list, list) {
            Register::List(usize::try_from((place - shape.list) / 4).unwrap())
        } else {
            Register::Nothing
        }
    }

    fn check_quiet(&self, now: u64) {
        assert!(
            now >= self.quiet_until,
            "a register was touched within 1 ms after asking for the reset"
        );
    }

    pub fn read(&mut self, address: u64, now: u64) -> u32 {
        self.check_quiet(now);
        self.run(now);
        if self.is_gone {
            return u32::MAX;
        }
        let register = self.locate(address);
        let shape = &self.shape;
        match register {
            Register::Nothing => 0,
            Register::Table(index) => self.table[index],
            Register::List(index) => self.extended[index],
            Register::Capability(0) => 0x0120_0000 | shape.operational,
            Register::Capability(4) => {
                u32::from(shape.ports) << 24
                    | u32::from(shape.interrupters) << 8
                    | u32::from(shape.slots)
            }
            Register::Capability(8) => {
                let count = u32::from(shape.scratchpad);
                (count & 31) << 27 | (count >> 5) << 21 | 0x24
            }
            Register::Capability(0x10) => {
                u32::from(shape.takes_64_bits)
                    | u32::from(shape.has_wide_contexts) << 2
                    | 1 << 3
                    | (shape.list / 4) << 16
            }
            Register::Capability(0x14) => shape.doorbells,
            Register::Capability(0x18) => shape.runtime,
            Register::Capability(_) | Register::Doorbell(_) => 0,
            Register::Operational(0) => self.command_register,
            Register::Operational(4) => self.status,
            Register::Operational(8) => shape.page_sizes,
            // The other bits always read as 0 (5.4.5).
            Register::Operational(0x18) => u32::from(self.is_ring_running) << 3,
            Register::Operational(0x30) => low(self.base_array),
            Register::Operational(0x34) => high(self.base_array),
            Register::Operational(0x38) => self.configured,
            Register::Operational(_) => 0,
            Register::Port(port, 0) => {
                self.bus.look(&[port], now);
                self.port(port)
            }
            Register::Port(..) => 0,
            Register::Frame => low(now / 125 % (1 << 14)),
            Register::Interrupter(0) => self.management,
            Register::Interrupter(4) => self.moderation,
            Register::Interrupter(8) => self.table_size,
            Register::Interrupter(0x10) => low(self.table_base),
            Register::Interrupter(0x14) => high(self.table_base),
            Register::Interrupter(0x18) => {
                low(self.event_register) & !15 | u32::from(self.is_handled) << 3
            }
            Register::Interrupter(0x1c) => high(self.event_register),
            Register::Interrupter(_) => 0,
        }
    }

    /// The state of a port (5.4.8).
    fn port(&self, number: u8) -> u32 {
        let Some(port) = self.bus.ports.get(&vec![number]) else {
            // A port of USB 3 without a device.
            return 5 << 5 | 1 << 9;
        };
        let speed = self
            .bus
            .devices
            .get(&vec![number])
            .map(|device| device.speed);
        let speed = match speed {
            _ if !port.is_connected => 0,
            Some(speed) if port.is_enabled => self.shape.speed(speed),
            // The speed is not valid before the reset.
            Some(Speed::High) => self.shape.speed(Speed::Low),
            Some(_) => self.shape.speed(Speed::High),
            None => 0,
        };
        let link = match (port.link, port.is_connected, port.is_enabled) {
            (Some(link), ..) => link as u32,
            (None, _, true) => 0,
            (None, true, false) => 7,
            (None, false, false) => 5,
        };
        let changes = u32::from(port.changes);
        u32::from(port.is_connected)
            | u32::from(port.is_enabled) << 1
            | u32::from(port.reset.is_some()) << 4
            | link << 5
            | u32::from(port.has_power()) << 9
            | u32::from(speed) << 10
            | (changes & 0x3f) << 17
    }

    pub fn write(&mut self, address: u64, value: u32, now: u64) {
        self.check_quiet(now);
        self.run(now);
        self.writes += 1;
        if self.is_gone {
            return;
        }
        let register = self.locate(address);
        if let Some(half) = self.half.take() {
            // The two halves of a register come one after the other (5.1).
            let other = match register {
                Register::Operational(place) => place,
                Register::Interrupter(place) => place + 0x1000,
                _ => 0,
            };
            assert!(
                other == half + 4 || !self.shape.takes_64_bits,
                "the upper half of the register {half:#x} is missing"
            );
        }
        if matches!(
            register,
            Register::Operational(_) | Register::Port(..) | Register::Doorbell(_)
        ) && register != Register::Operational(4)
        {
            assert_eq!(self.status >> 11 & 1, 0, "not ready for writes yet (5.4.2)");
        }
        if matches!(register, Register::Interrupter(_)) {
            assert_eq!(self.command_register & 2, 0, "written during a reset");
        }
        let is_stopped = self.status & 1 != 0;
        match register {
            Register::Table(index) => self.table[index] = value,
            Register::List(index) => self.write_list(index, value, now),
            Register::Operational(0) => self.write_command(value, now),
            Register::Operational(4) => {
                assert_eq!(value & 0xffff_e0e2, 0, "reserved bits of USBSTS");
                self.status &= !(value & 0x41c);
            }
            Register::Operational(0x14) => {}
            Register::Operational(place @ (0x18 | 0x1c)) => self.write_ring(place, value, now),
            Register::Operational(place @ (0x30 | 0x34)) => {
                assert!(is_stopped, "the array changes while the controller runs");
                self.base_array = self.halves(self.base_array, value, place, 0x30);
                assert_eq!(self.base_array % 64, 0, "the array has a wrong address");
            }
            Register::Operational(0x38) => {
                assert!(is_stopped, "the slots change while the controller runs");
                assert!(value <= u32::from(self.shape.slots), "too many slots");
                self.configured = value;
            }
            Register::Port(port, 0) => self.write_port(port, value, now),
            Register::Port(..) => {}
            Register::Interrupter(0) => {
                assert_eq!(value & !3, 0, "reserved bits of IMAN");
                self.management = value & 2 | self.management & 1 & !value;
            }
            Register::Interrupter(4) => self.moderation = value,
            Register::Interrupter(8) => {
                assert!(is_stopped, "the event ring changes while it is used");
                assert!((1..=4).contains(&value), "{value} segments");
                self.table_size = value;
            }
            Register::Interrupter(place @ (0x10 | 0x14)) => {
                assert!(is_stopped, "the event ring changes while it is used");
                self.table_base = self.halves(self.table_base, value, place, 0x1010);
                if self.half.is_none() {
                    self.start_events();
                }
            }
            Register::Interrupter(place @ (0x18 | 0x1c)) => {
                self.event_register = self.halves(self.event_register, value, place, 0x1018);
                if place == 0x18 && value & 8 != 0 {
                    self.is_handled = false;
                }
                if self.half.is_none() {
                    self.move_events();
                }
            }
            Register::Doorbell(slot) => self.ring(slot, value, now),
            other => panic!("{value:#x} was written to {other:?}"),
        }
        self.run(now);
    }

    /// Puts one half into a register with 64 bits. The numbers of runtime registers are higher
    /// by 0x1000 in `half`.
    fn halves(&mut self, old: u64, value: u32, place: u32, first: u32) -> u64 {
        if place & 4 == 0 {
            if self.shape.takes_64_bits {
                self.half = Some(first);
                join(value, high(old))
            } else {
                join(value, 0)
            }
        } else if self.shape.takes_64_bits {
            join(low(old), value)
        } else {
            // Nobody looks at the upper half.
            assert_eq!(value, 0, "the controller takes only 32 bits");
            old
        }
    }

    /// The part about the firmware (7.1).
    fn write_list(&mut self, index: usize, value: u32, now: u64) {
        let legacy = Self::legacy(&self.extended);
        let legacy = legacy.expect("only the part about the firmware can be written");
        if index == legacy {
            let old = self.extended[index];
            let kept = 0xfefe_ffff;
            assert_eq!(value & kept, old & kept, "reserved bits of USBLEGSUP");
            assert!(
                value >> 16 & 1 <= old >> 16 & 1,
                "nobody else may say that the firmware owns it"
            );
            self.extended[index] = value;
            if value >> 24 & 1 != 0 && self.asked_firmware.is_none() {
                self.asked_firmware = Some(now);
            }
        } else {
            assert_eq!(index, legacy + 1, "this part cannot be written");
            let old = self.extended[index];
            let kept = 0x000e_1fee;
            assert_eq!(value & kept, old & kept, "reserved bits of USBLEGCTLSTS");
            assert_eq!(value & 0x1fe0_0000, 0, "reserved bits of USBLEGCTLSTS");
            self.extended[index] = value & 0x000e_ffff | old & 0xe000_0000 & !value;
        }
    }

    /// Whether the firmware still has the controller, or gets interrupts from it.
    pub fn is_firmware_there(&self) -> (bool, bool) {
        let legacy = Self::legacy(&self.extended);
        legacy.map_or((false, false), |legacy| {
            let owner = self.extended[legacy] >> 16 & 1 != 0;
            (owner, self.extended[legacy + 1] & 0xe011 != 0)
        })
    }

    /// Whether the driver has said that the controller is its own.
    pub fn is_claimed(&self) -> bool {
        self.asked_firmware.is_some()
    }

    fn write_command(&mut self, value: u32, now: u64) {
        assert_eq!(value & 0xffff_0070, 0, "reserved bits of USBCMD");
        assert_eq!(self.command_register & 2, 0, "written during the reset");
        assert_eq!(value & 0xfb80, 0, "nobody needs these bits of USBCMD");
        if self.shape.firmware != Firmware::Unknown {
            let asked = self.asked_firmware.expect("the firmware was not asked");
            let is_waiting = self.is_firmware_there().0 && self.extended.len() > 1;
            assert!(
                !is_waiting || now >= asked + 1_000 * MS,
                "the firmware has 1 second"
            );
        }
        let is_stopped = self.status & 1 != 0;
        if value & 2 != 0 {
            assert!(is_stopped, "a running controller was reset (5.4.1)");
            assert_eq!(value & 1, 0, "started and reset at once");
            self.command_register = 2;
            self.quiet_until = now + MS;
            self.resets = (!self.trouble.never_resets).then_some(now + 20 * MS);
            return;
        }
        let was_running = self.command_register & 1 != 0;
        self.command_register = value;
        if value & 1 != 0 && !was_running {
            assert!(is_stopped, "started before it has stopped (5.4.1)");
            self.start(now);
        } else if value & 1 == 0 && was_running && !self.trouble.never_stops {
            // It may take 16 ms.
            self.stops = Some(now + 15 * MS);
        }
        self.run(now);
    }

    fn write_ring(&mut self, place: u32, value: u32, now: u64) {
        if self.is_ring_running {
            // Only the bits for stopping count (5.4.5).
            if place == 0x18 && value & 6 != 0 {
                if !self.trouble.ignores_abort {
                    self.aborts = Some(now + 5 * MS);
                }
                if self.shape.takes_64_bits {
                    self.half = Some(0x18);
                }
            }
            return;
        }
        if place == 0x18 {
            assert_eq!(value & 0x3e, 0, "the command ring has a wrong address");
        }
        self.ring_register = self.halves(self.ring_register, value, place, 0x18);
        self.dequeue = self.ring_register & !63;
        self.cycle = self.ring_register & 1 != 0;
    }

    fn write_port(&mut self, number: u8, value: u32, now: u64) {
        assert_eq!(self.status & 1, 0, "a port was used while stopped (5.4.8)");
        assert_eq!(value & 0x3000_0004, 0, "reserved bits of PORTSC");
        let place = vec![number];
        let has_link = !self.shape.is_usb2(number);
        if has_link && !self.shape.is_usb3(number) {
            assert_ne!(value & 1 << 9, 0, "the port {number} belongs to nobody");
            return;
        }
        if has_link {
            assert!(
                value & 1 << 16 == 0 || value >> 5 & 15 == Link::Detects as u32,
                "nobody saves power"
            );
            assert!(
                value & 0x8000_0010 == 0 || value & 2 == 0,
                "disabled and reset at once (5.4.8)"
            );
        } else {
            assert_eq!(value & 0x8088_0000, 0, "these bits belong to USB 3");
            assert_eq!(value & 1 << 16, 0, "nobody saves power");
            assert_ne!(value & 0x12, 0x12, "disabled and reset at once (5.4.8)");
        }
        if value & 1 << 9 == 0 {
            self.bus.set_power(&place, false, now, 0);
            return;
        }
        if !self.bus.ports[&place].has_power() {
            self.bus.set_power(&place, true, now, 20 * MS);
        }
        let port = self.bus.ports.get_mut(&place).unwrap();
        let clear = value >> 17 & 0x3f;
        port.changes &= !u16::try_from(clear).unwrap();
        if port.changes == 0 {
            self.told.retain(|other| *other != number);
        }
        if value & 2 != 0 {
            self.bus.disable(&place);
        }
        if value & 1 << 16 != 0 {
            self.bus.detect(&place);
        }
        if value & 1 << 31 != 0 {
            self.bus.reset_warm(&place, now);
        } else if value & 0x10 != 0 {
            self.bus.reset(&place, now);
        }
    }

    // Starting and stopping.

    fn start(&mut self, now: u64) {
        assert!(self.was_reset, "started without a reset");
        assert!(self.is_on, "started before switch_on");
        assert!(
            self.is_connected,
            "started before its interrupt is connected"
        );
        assert!(self.configured & 0xff != 0, "it has no slots");
        assert!(self.events.is_some(), "it has no event ring");
        assert_ne!(self.dequeue, 0, "it has no command ring");
        let count = usize::from(self.shape.scratchpad);
        let slots = usize::try_from(self.configured & 0xff).unwrap();
        self.load(self.base_array, 8 * (slots + 1));
        let array: [u32; 2] = self.words(self.base_array);
        let array = join(array[0], array[1]);
        if count > 0 {
            // 4.20 and 6.6.
            assert_eq!(
                array % 64,
                0,
                "the list of the scratchpad has a wrong address"
            );
            let list = self.load(array, 8 * count);
            let mut pages = Vec::new();
            for entry in list.chunks(8) {
                let page = u64::from_le_bytes(entry.try_into().unwrap());
                assert_eq!(page % 4_096, 0, "a Page of the scratchpad is wrong");
                assert!(!pages.contains(&page), "two Pages of it are the same");
                let content = self.load(page, 4_096);
                assert!(content.iter().all(|byte| *byte == 0), "it is not empty");
                pages.push(page);
            }
            for page in &pages {
                self.store(*page, &Self::secret(*page));
            }
            self.scratchpad = pages;
        }
        self.status &= !1;
        self.report_ports(now);
    }

    /// What the controller keeps in a Page of its own.
    fn secret(page: u64) -> Vec<u8> {
        let number = (page / 4_096).to_le_bytes()[0];
        vec![number ^ 0xa5; 4_096]
    }

    /// Checks that nobody has changed what belongs to the controller.
    pub fn check(&self) {
        if self.is_gone {
            return;
        }
        for page in &self.scratchpad {
            assert!(
                self.load(*page, 4_096) == Self::secret(*page),
                "somebody has written to the scratchpad"
            );
        }
        for number in self.slots.keys() {
            self.check_context(*number);
        }
    }

    fn check_context(&self, number: u8) {
        let slot = &self.slots[&number];
        if !slot.written.is_empty() {
            assert!(
                self.load(slot.context, slot.written.len()) == slot.written,
                "the driver has written to the context of slot {number}"
            );
        }
    }

    /// Something bad happens inside, or on the way to RAM.
    pub fn break_down(&mut self, is_host: bool) {
        self.status |= if is_host { 1 << 2 } else { 1 << 12 } | 1;
        self.command_register &= !1;
        self.stop_all();
    }

    fn stop_all(&mut self) {
        self.status |= 1;
        self.is_ring_running = false;
        self.command = None;
        self.aborts = None;
        self.uses.clear();
        for slot in self.slots.values_mut() {
            for endpoint in slot.endpoints.values_mut() {
                endpoint.is_active = false;
                endpoint.due = None;
            }
        }
    }

    fn finish_reset(&mut self, now: u64) {
        self.stop_all();
        self.bus.begin_anew();
        self.command_register = 0;
        self.status = 1 | 1 << 11;
        self.configured = 0;
        self.base_array = 0;
        self.management = 0;
        self.moderation = 4_000;
        self.table_size = 0;
        self.table_base = 0;
        self.event_register = 0;
        self.ring_register = 0;
        self.dequeue = 0;
        self.events = None;
        self.outbox.clear();
        self.ports_outbox.clear();
        self.slots.clear();
        self.told.clear();
        self.scratchpad.clear();
        self.is_pending = false;
        self.is_handled = false;
        self.was_reset = true;
        let places: Vec<Place> = self.bus.ports.keys().cloned().collect();
        for place in places.iter().filter(|place| place.len() == 1) {
            self.bus.set_power(place, false, now, 0);
            if self.shape.has_power {
                self.bus.set_power(place, true, now, 0);
            }
        }
        self.ready = (!self.trouble.never_gets_ready).then_some(now + 30 * MS);
    }

    /// The driver may use RAM and send interrupts from now on.
    pub fn switch_on(&mut self, address: u64, value: u16) {
        assert!(self.was_reset, "switched on before the reset");
        assert_eq!(self.status >> 11 & 1, 0, "switched on during the reset");
        assert_eq!(self.command_register & 1, 0, "switched on while it runs");
        if address == 0 {
            assert!(self.shape.ways.has_table(), "it has no MSI-X");
            self.message = None;
        } else {
            assert!(matches!(self.shape.ways, Ways::Msi | Ways::Both), "no MSI");
            let message = (address, u64::from(value));
            assert_eq!(message, self.expected, "a wrong message");
            self.message = Some((address, value));
        }
        self.is_on = true;
    }

    // Events.

    fn start_events(&mut self) {
        assert!((1..=4).contains(&self.table_size), "the size comes first");
        assert_eq!(self.table_base % 64, 0, "the table has a wrong address");
        let mut segments = Vec::new();
        for index in 0..u64::from(self.table_size) {
            let entry: [u32; 4] = self.words(self.table_base + 16 * index);
            let base = join(entry[0], entry[1]);
            assert_eq!(base % 64, 0, "a part of the event ring has a wrong address");
            assert!((16..=4_096).contains(&entry[2]), "it has a wrong size");
            assert_eq!(entry[3], 0, "reserved bits of the table");
            let size = u64::from(entry[2]) * 16;
            let content = self.load(base, usize::try_from(size).unwrap());
            assert!(content.iter().all(|byte| *byte == 0), "it is not empty");
            assert_eq!(base >> 16, (base + size - 1) >> 16, "it crosses 64 KiB");
            segments.push((base, entry[2]));
        }
        self.events = Some(Events {
            segments,
            segment: 0,
            index: 0,
            cycle: true,
            is_full: false,
        });
    }

    fn move_events(&mut self) {
        let place = self.event_register & !15;
        let Some(events) = &mut self.events else {
            return;
        };
        let mut segments = events.segments.iter();
        assert!(
            segments.any(|(base, size)| (*base..base + 16 * u64::from(*size)).contains(&place)),
            "{place:#x} is outside of the event ring"
        );
        events.is_full = false;
        if place == events.place() {
            self.is_pending = false;
        }
    }

    fn post(&mut self, now: u64, event: [u32; 4], over: Option<(u8, u8)>) {
        let last = self.outbox.back().map_or(0, |(due, ..)| *due);
        let due = last.max(now + self.trouble.delay);
        self.outbox.push_back((due, event, over));
    }

    /// Says that the transfer of a bulk endpoint is over with the last event.
    fn end_use(&mut self, slot: u8, index: u8) {
        for one in &mut self.uses {
            one.is_over |= (one.slot, one.index) == (slot, index);
        }
        if let Some((.., over)) = self.outbox.back_mut() {
            *over = Some((slot, index));
        }
    }

    fn post_transfer(
        &mut self,
        now: u64,
        slot: u8,
        endpoint: u8,
        trb: u64,
        code: u32,
        left: usize,
    ) {
        let left = u32::try_from(left).unwrap();
        let last = 32 << 10 | u32::from(endpoint) << 16 | u32::from(slot) << 24;
        self.post(now, [low(trb), high(trb), left | code << 24, last], None);
    }

    fn post_command(&mut self, now: u64, trb: u64, code: u32, slot: u8) {
        let last = 33 << 10 | u32::from(slot) << 24;
        self.post(now, [low(trb), high(trb), code << 24, last], None);
    }

    /// Tells of the ports that have changed since the driver has cleared their changes (4.19.2).
    fn report_ports(&mut self, now: u64) {
        if self.status & 1 != 0 {
            return;
        }
        for (place, port) in &self.bus.ports {
            if place.len() == 1 && port.changes != 0 && !self.told.contains(&place[0]) {
                self.told.push(place[0]);
                self.status |= 1 << 4;
                let event = [u32::from(place[0]) << 24, 0, SUCCESS << 24, 34 << 10];
                let due = now + self.trouble.port_delay;
                self.ports_outbox.push_back((due, event, None));
            }
        }
    }

    /// Writes an event into the ring, or only that the ring is full.
    fn write_event(&mut self, mut event: [u32; 4]) -> bool {
        let dequeue = self.event_register & !15;
        let Some(events) = &self.events else {
            return true;
        };
        let (segment, index, is_first) = events.next();
        let next = events.segments[segment].0 + 16 * u64::from(index);
        let is_full = next == dequeue;
        if is_full {
            event = [0, 0, RING_FULL << 24, 37 << 10];
        }
        event[3] |= u32::from(events.cycle);
        self.store_words(events.place(), &event);
        let events = self.events.as_mut().unwrap();
        events.segment = segment;
        events.index = index;
        events.cycle ^= is_first;
        events.is_full = is_full;
        self.is_pending = true;
        !is_full
    }

    fn deliver(&mut self, now: u64) {
        loop {
            if self.status & 1 != 0 || self.events.as_ref().is_none_or(|events| events.is_full) {
                return;
            }
            let first = self.outbox.front().map(|(due, ..)| *due);
            let port = self.ports_outbox.front().map(|(due, ..)| *due);
            let is_port = port.is_some_and(|port| first.is_none_or(|first| port < first));
            let outbox = if is_port {
                &self.ports_outbox
            } else {
                &self.outbox
            };
            let Some((due, event, over)) = outbox.front().copied() else {
                return;
            };
            if due > now {
                return;
            }
            if self.write_event(event) {
                if let Some(over) = over {
                    self.give_back(over);
                }
                if is_port {
                    self.ports_outbox.pop_front();
                } else {
                    self.outbox.pop_front();
                }
            }
        }
    }

    /// Whether everything is there for an interrupt, apart from the time (4.17.2).
    fn wants_interrupt(&self) -> bool {
        let is_allowed = self.management & 2 != 0 && self.command_register & 4 != 0;
        self.is_pending && !self.is_handled && is_allowed
    }

    fn interrupt(&mut self, now: u64) {
        if !self.wants_interrupt() || now < self.next_interrupt {
            return;
        }
        self.is_handled = true;
        self.status |= 1 << 3;
        let interval = u64::from(self.moderation & 0xffff) / 4;
        self.next_interrupt = now + interval;
        if self.message.is_none() {
            assert_eq!(self.table[3] & 1, 0, "its message is held back");
            let message = (join(self.table[0], self.table[1]), u64::from(self.table[2]));
            assert_eq!(message, self.expected, "a wrong message in the table");
        }
        self.interrupts = true;
    }

    // Commands.

    fn ring(&mut self, number: u8, value: u32, now: u64) {
        assert_eq!(self.status & 1, 0, "a doorbell of a stopped controller");
        if number == 0 {
            assert_eq!(value, 0, "a wrong doorbell for commands (5.6)");
            assert!(self.aborts.is_none(), "the command ring is not stopped yet");
            self.is_ring_running = true;
            self.next_command(now);
            return;
        }
        assert!(value < 32, "reserved bits of a doorbell");
        self.check_context(number);
        let number_of_endpoint = byte(value, 0);
        let slot = self.slots.get_mut(&number);
        let slot = slot.unwrap_or_else(|| panic!("the doorbell of the unused slot {number}"));
        let endpoint = slot.endpoints.get_mut(&number_of_endpoint);
        let endpoint =
            endpoint.unwrap_or_else(|| panic!("the doorbell of the endpoint {value} that is off"));
        if endpoint.state == State::Halted {
            // It is ignored (4.7).
            return;
        }
        endpoint.state = State::Running;
        if !endpoint.is_active {
            endpoint.is_active = true;
            endpoint.due = Some(now + 100);
        }
        let is_bulk = endpoint.bulk.is_some();
        self.write_state(number, number_of_endpoint);
        if is_bulk {
            self.claim(number, number_of_endpoint);
        }
    }

    fn next_command(&mut self, now: u64) {
        if !self.is_ring_running || self.command.is_some() {
            return;
        }
        let (mut place, mut cycle) = (self.dequeue, self.cycle);
        let trb = self.fetch(&mut place, &mut cycle, true);
        (self.dequeue, self.cycle) = (place, cycle);
        let Some(trb) = trb else {
            return;
        };
        self.dequeue = Self::after(place);
        let kind = trb[3] >> 10 & 63;
        self.commands.push(kind);
        let mut due = Some(now + 200);
        if let Some(wrong) = self
            .trouble
            .wrong
            .iter_mut()
            .find(|wrong| wrong.command == kind && wrong.count > 0)
        {
            if wrong.skip > 0 {
                wrong.skip -= 1;
            } else if wrong.code.is_none() {
                wrong.count -= 1;
                due = None;
                self.refuse_to_stop(trb);
            }
        }
        self.command = Some(Command {
            place,
            trb,
            due,
            reply: None,
        });
    }

    fn end_command(&mut self, now: u64, code: u32, slot: u8) {
        let command = self.command.take().unwrap();
        self.post_command(now, command.place, code, slot);
        if self.aborts.is_none() {
            self.next_command(now);
        }
    }

    fn abort(&mut self, now: u64) {
        self.aborts = None;
        if let Some(command) = self.command.take() {
            let slot = byte(command.trb[3], 24);
            if command.trb[3] >> 10 & 63 == ADDRESS_DEVICE
                && let Some(slot) = self.slots.get_mut(&slot)
            {
                // The controller goes back to the state before the command.
                slot.address = 0;
            }
            self.post_command(now, command.place, ABORTED, slot);
        }
        let place = self.dequeue;
        self.post_command(now, place, RING_STOPPED, 0);
        self.is_ring_running = false;
    }

    /// Carries out the command that is due. Returns its code and its slot, or `None` if it takes
    /// longer.
    fn carry_out(&mut self, now: u64) -> Option<(u32, u8)> {
        let command = self.command.as_ref().unwrap();
        let trb = command.trb;
        let kind = trb[3] >> 10 & 63;
        let number = byte(trb[3], 24);
        let pointer = join(trb[0], trb[1]);
        let refused = self
            .trouble
            .wrong
            .iter_mut()
            .find(|wrong| wrong.command == kind && wrong.count > 0 && wrong.skip == 0);
        if let Some(wrong) = refused
            && let Some(code) = wrong.code
        {
            wrong.count -= 1;
            self.refuse_to_stop(trb);
            return Some((code, number));
        }
        assert_eq!(trb[2], 0, "reserved bits of the command {kind}");
        let allowed = match kind {
            ADDRESS_DEVICE | CONFIGURE | RESET_ENDPOINT => 0x200,
            STOP_ENDPOINT => 0x0080_0000,
            _ => 0,
        } | match kind {
            RESET_ENDPOINT | STOP_ENDPOINT | SET_DEQUEUE => 0x001f_0000,
            _ => 0,
        } | if matches!(kind, ENABLE_SLOT | NO_OP) {
            0
        } else {
            0xff00_0000
        };
        assert_eq!(
            trb[3] & !(allowed | 0xfc01),
            0,
            "reserved bits of the command {kind}"
        );
        if !matches!(kind, ADDRESS_DEVICE | CONFIGURE | EVALUATE | SET_DEQUEUE) {
            assert_eq!(pointer, 0, "reserved bits of the command {kind}");
        }
        match kind {
            NO_OP => return Some((SUCCESS, 0)),
            ENABLE_SLOT => return Some(self.enable_slot()),
            _ => {}
        }
        if !self.slots.contains_key(&number) {
            return Some((NOT_ENABLED, number));
        }
        self.check_context(number);
        let endpoint = byte(trb[3], 16) & 31;
        let code = match kind {
            DISABLE_SLOT => {
                self.check_idle(number, "disabled");
                self.slots.remove(&number);
                self.uses.retain(|one| one.slot != number);
                SUCCESS
            }
            ADDRESS_DEVICE => {
                assert_eq!(trb[3] & 0x200, 0, "the page wants the address first");
                self.address(number, pointer, now)?
            }
            CONFIGURE => self.configure(number, pointer, trb[3] & 0x200 != 0),
            EVALUATE => self.evaluate(number, pointer),
            RESET_ENDPOINT => self.reset_endpoint(number, endpoint, trb[3] & 0x200 != 0),
            STOP_ENDPOINT => self.stop_endpoint(number, endpoint, now),
            SET_DEQUEUE => self.set_dequeue(number, endpoint, pointer),
            RESET_DEVICE => self.reset_device(number),
            _ => panic!("the command {kind}"),
        };
        Some((code, number))
    }

    fn enable_slot(&mut self) -> (u32, u8) {
        let count = byte(self.configured, 0);
        let mut free = (1..=count).filter(|number| !self.slots.contains_key(number));
        let number = if self.shape.counts_down {
            free.next_back()
        } else {
            free.next()
        };
        let Some(number) = number else {
            return (NO_SLOTS, 0);
        };
        self.slots.insert(
            number,
            Slot {
                state: 0,
                place: Vec::new(),
                address: 0,
                hub: None,
                endpoints: BTreeMap::new(),
                context: 0,
                written: Vec::new(),
                cannot_stop: false,
            },
        );
        (SUCCESS, number)
    }

    /// Whether an endpoint still has work to do.
    fn is_busy(&self, endpoint: &Endpoint) -> bool {
        let (mut place, mut cycle) = (endpoint.dequeue, endpoint.cycle);
        endpoint.state == State::Running
            && endpoint.is_active
            && self.fetch(&mut place, &mut cycle, false).is_some()
    }

    /// Remembers a command for an endpoint that goes wrong, if it is one.
    fn refuse_to_stop(&mut self, trb: [u32; 4]) {
        let kind = trb[3] >> 10 & 63;
        if [STOP_ENDPOINT, RESET_ENDPOINT, SET_DEQUEUE].contains(&kind)
            && let Some(slot) = self.slots.get_mut(&byte(trb[3], 24))
        {
            slot.cannot_stop = true;
        }
    }

    fn check_idle(&self, number: u8, what: &str) {
        if self.slots[&number].cannot_stop {
            return;
        }
        for (index, endpoint) in &self.slots[&number].endpoints {
            assert!(
                !self.is_busy(endpoint),
                "slot {number} was {what} while its endpoint {index} works (4.6.4)"
            );
        }
    }

    fn context_size(&self) -> u64 {
        if self.shape.has_wide_contexts { 64 } else { 32 }
    }

    /// Reads one part of the input for a command, which has parts of 32 or 64 bytes (6.2.5).
    fn input(&self, pointer: u64, index: u64) -> [u32; 8] {
        let size = self.context_size();
        let place = pointer + index * size;
        if size == 64 {
            let rest: [u32; 8] = self.words(place + 32);
            assert_eq!(rest, [0; 8], "the second half of the input {index}");
        }
        self.words(place)
    }

    /// Returns which parts of the input are to be dropped and added.
    fn flags(&self, pointer: u64) -> (u32, u32) {
        assert_eq!(pointer % 64, 0, "the input has a wrong address (6)");
        let control = self.input(pointer, 0);
        assert_eq!(control[2..], [0; 6], "reserved bits of the input");
        (control[0], control[1])
    }

    /// Checks what is the same in every input about an endpoint. Returns where its ring starts.
    fn ring_of(context: [u32; 8]) -> (u64, bool) {
        assert_eq!(context[0] & 0xff00_ffff, 0, "reserved bits of an endpoint");
        assert_eq!(context[1] & 0xc1, 0, "reserved bits of an endpoint");
        assert_eq!(context[1] >> 1 & 3, 3, "3 attempts are usual (6.2.3)");
        assert_eq!(context[2] & 14, 0, "reserved bits of an endpoint");
        assert_eq!(context[5..], [0; 3], "reserved words of an endpoint");
        (join(context[2] & !15, context[3]), context[2] & 1 != 0)
    }

    fn address(&mut self, number: u8, pointer: u64, now: u64) -> Option<u32> {
        if let Some(reply) = self.command.as_mut().unwrap().reply.take() {
            return self.addressed(number, pointer, reply, now);
        }
        let (dropped, added) = self.flags(pointer);
        assert_eq!((dropped, added), (0, 3), "the input for an address (4.6.5)");
        let input = self.input(pointer, 1);
        let place = self.place_of(input);
        if self.slots[&number].state > 1 {
            return Some(WRONG_STATE);
        }
        self.check_idle(number, "addressed");
        assert_eq!(input[0] >> 27, 1, "only endpoint 0 is there yet (6.2.2.1)");
        assert_eq!(input[0] & 0x0500_0000, 0, "it is no hub yet");
        assert_eq!(input[1] & 0xff00_ffff, 0, "it is no hub yet");
        assert_eq!(input[2] & 0xffff_0000, 0, "it is no hub yet");
        assert_eq!(input[3..], [0; 5], "reserved words of a slot");
        let translator = (
            byte(input[2], 0),
            byte(input[2], 8),
            input[0] >> 25 & 1 != 0,
        );
        let endpoint = self.input(pointer, 2);
        let packet = endpoint[1] >> 16;
        if let Some(device) = self.bus.devices.get(&place)
            && self.bus.is_reachable(&place)
        {
            let speed = u32::from(self.shape.speed(device.speed));
            // The driver cannot know the new speed while it has not heard that somebody has
            // exchanged the device.
            assert!(
                input[0] >> 20 & 15 == speed || self.bus.has_news(&place),
                "the speed of {place:?}"
            );
            let is_right = match device.speed {
                Speed::Low => packet == 8,
                Speed::Full => [8, 16, 32, 64].contains(&packet),
                Speed::High => packet == 64,
                Speed::Super(_) => packet == 512,
            };
            assert!(is_right, "packets of {packet} bytes at {place:?}");
            self.check_hubs(&place, translator);
        }
        assert_eq!(endpoint[1] >> 3 & 7, 4, "endpoint 0 is for control");
        assert_eq!(endpoint[1] >> 8 & 0xff, 0, "endpoint 0 has no bursts");
        assert_eq!(endpoint[4], 8, "endpoint 0 has an average of 8 (6.2.3)");
        let (_, cycle) = Self::ring_of(endpoint);
        assert!(cycle, "the ring starts with 1 (6.2.3.1)");
        // The device answers from now on, or never.
        let used: Vec<u8> = self.slots.values().map(|slot| slot.address).collect();
        let address = (1..128).find(|address| !used.contains(address)).unwrap();
        let slot = self.slots.get_mut(&number).unwrap();
        slot.place.clone_from(&place);
        slot.address = address;
        let reply = self.bus.set_address(&place, address, now);
        self.addressed(number, pointer, reply, now)
    }

    /// The place that the input names with a port and a route.
    fn place_of(&self, input: [u32; 8]) -> Place {
        let port = byte(input[1], 16);
        assert!(
            self.shape.is_usb2(port) || self.shape.is_usb3(port) && input[0] & 0xf_ffff == 0,
            "port {port} is none of USB 2, and nothing is behind a hub of USB 3"
        );
        let mut place = vec![port];
        let mut route = input[0] & 0xf_ffff;
        while route != 0 {
            assert_ne!(route & 15, 0, "the route has a gap");
            place.push(byte(route & 15, 0));
            route >>= 4;
        }
        place
    }

    /// Checks what the controller must know about the hubs in front of a device (4.3.3).
    fn check_hubs(&self, place: &Place, given: (u8, u8, bool)) {
        let find = |place: &[u8]| {
            let mut slots = self.slots.iter();
            slots.find(|(_, slot)| slot.place == place && slot.state == 3)
        };
        for length in 1..place.len() {
            let hub = &place[..length];
            let slot = find(hub).unwrap_or_else(|| panic!("the hub {hub:?} has no slot"));
            let (ports, _) = slot.1.hub.expect("a hub was not called one");
            assert!(
                place[length] <= ports,
                "the hub {hub:?} has only {ports} ports"
            );
        }
        let expected = self.bus.translator(place).map(|(hub, port)| {
            let (number, slot) = find(&hub).unwrap();
            let Kind::Hub(real) = &self.bus.devices[&hub].kind else {
                panic!("only a hub has a translator")
            };
            let is_multi = slot.hub.unwrap().1;
            assert_eq!(is_multi, real.uses_multi, "the translators of {hub:?}");
            (*number, port, is_multi)
        });
        assert_eq!(
            given,
            expected.unwrap_or((0, 0, false)),
            "the fast hub before {place:?}"
        );
    }

    fn addressed(&mut self, number: u8, pointer: u64, reply: Reply, now: u64) -> Option<u32> {
        let place = self.slots[&number].place.clone();
        match reply {
            Reply::Data(_) => {}
            Reply::Late(time, reply) => {
                let command = self.command.as_mut().unwrap();
                command.reply = Some(*reply);
                command.due = Some(now + time);
                return None;
            }
            Reply::Hang => {
                self.command.as_mut().unwrap().due = None;
                return None;
            }
            Reply::Stall | Reply::Silent => {
                if reply == Reply::Silent && self.bus.is_reachable(&place) {
                    self.bus.get_stuck(&place, 0);
                }
                let slot = self.slots.get_mut(&number).unwrap();
                slot.address = 0;
                slot.state = 1;
                return Some(TRANSACTION);
            }
        }
        let array: [u32; 2] = self.words(self.base_array + 8 * u64::from(number));
        let context = join(array[0], array[1]);
        assert!(
            context != 0 && context.is_multiple_of(64),
            "slot {number} has no context"
        );
        let size = self.context_size();
        assert_eq!(
            context >> 12,
            (context + 2 * size - 1) >> 12,
            "it crosses a Page"
        );
        let mut input = self.input(pointer, 1);
        let endpoint = self.input(pointer, 2);
        let (dequeue, cycle) = Self::ring_of(endpoint);
        let slot = self.slots.get_mut(&number).unwrap();
        slot.state = 2;
        slot.context = context;
        slot.endpoints = BTreeMap::from([(
            1,
            Endpoint {
                state: State::Running,
                packet: usize::try_from(endpoint[1] >> 16).unwrap(),
                address: 0,
                interval: 0,
                dequeue,
                cycle,
                is_active: false,
                due: None,
                asked: 0,
                request: None,
                moved: 0,
                is_odd: false,
                bulk: None,
            },
        )]);
        input[3] = 2 << 27 | u32::from(slot.address);
        self.write_context(number, 0, input);
        self.write_context(number, 1, endpoint);
        self.write_state(number, 1);
        Some(SUCCESS)
    }

    /// Writes one part of the context of a slot, and something of its own behind it.
    fn write_context(&mut self, number: u8, index: u64, mut words: [u32; 8]) {
        let size = self.context_size();
        let keep = if index == 0 { 4 } else { 5 };
        words[keep..].fill(0x5a5a_0000 | u32::from(number));
        let place = self.slots[&number].context + index * size;
        assert_eq!(
            self.slots[&number].context >> 12,
            (place + size - 1) >> 12,
            "a context crosses a Page (6)"
        );
        self.store_words(place, &words);
        if size == 64 {
            self.store_words(place + 32, &[0x5a5a_ffff; 8]);
        }
        self.remember(number, usize::try_from((index + 1) * size).unwrap());
    }

    /// Keeps a copy of the context, to see whether the driver changes it.
    fn remember(&mut self, number: u8, length: usize) {
        let slot = &self.slots[&number];
        let written = self.load(slot.context, length.max(slot.written.len()));
        self.slots.get_mut(&number).unwrap().written = written;
    }

    /// Writes the state of an endpoint and its place in the ring into the context.
    fn write_state(&mut self, number: u8, index: u8) {
        let size = self.context_size();
        let slot = &self.slots[&number];
        let place = slot.context + u64::from(index) * size;
        let mut words: [u32; 4] = self.words(place);
        words[0] &= !7;
        if let Some(endpoint) = slot.endpoints.get(&index) {
            words[0] |= endpoint.state as u32;
            words[2] = low(endpoint.dequeue) | u32::from(endpoint.cycle);
            words[3] = high(endpoint.dequeue);
            if endpoint.state == State::Running {
                // Its place is undefined then (6.2.3).
                words[2] = 0xdead_beef;
            }
        }
        self.store_words(place, &words);
        self.remember(number, 0);
    }

    fn evaluate(&mut self, number: u8, pointer: u64) -> u32 {
        let (dropped, added) = self.flags(pointer);
        assert_eq!(dropped, 0, "nothing can be dropped here (4.6.7)");
        assert_eq!(added & !3, 0, "only the slot and endpoint 0 can change");
        if self.slots[&number].state == 0 {
            return WRONG_STATE;
        }
        if added & 1 != 0 {
            let input = self.input(pointer, 1);
            assert_eq!(input[1] & 0xffff, 0, "there is no exit latency");
            assert_eq!(input[2] >> 22, 0, "there is only one interrupter");
        }
        if added & 2 != 0 {
            self.check_idle(number, "changed");
            let input = self.input(pointer, 2);
            let slot = self.slots.get_mut(&number).unwrap();
            let packet = usize::try_from(input[1] >> 16).unwrap();
            assert!(
                [8, 16, 32, 64, 512].contains(&packet),
                "packets of {packet} bytes"
            );
            slot.endpoints.get_mut(&1).unwrap().packet = packet;
            let place = slot.context + self.context_size() + 4;
            let [word]: [u32; 1] = self.words(place);
            self.store_words(place, &[word & 0xffff | input[1] & 0xffff_0000]);
            self.remember(number, 0);
        }
        SUCCESS
    }

    fn configure(&mut self, number: u8, pointer: u64, is_end: bool) -> u32 {
        if self.slots[&number].state < 2 {
            return WRONG_STATE;
        }
        let (dropped, added) = if is_end {
            (0xffff_fffc, 0)
        } else {
            let (dropped, added) = self.flags(pointer);
            assert_eq!(dropped & 3, 0, "endpoint 0 stays (4.6.6)");
            assert_eq!(added & 3, 1, "the slot is part of the input (4.6.6)");
            (dropped, added)
        };
        for index in 2..32 {
            if dropped >> index & 1 == 0 {
                continue;
            }
            if let Some(endpoint) = self.slots[&number].endpoints.get(&index) {
                assert!(!self.is_busy(endpoint), "a working endpoint was dropped");
                self.slots
                    .get_mut(&number)
                    .unwrap()
                    .endpoints
                    .remove(&index);
                self.write_state(number, index);
            }
        }
        for index in 2..32 {
            if added >> index & 1 != 0 {
                self.add_endpoint(number, index, self.input(pointer, u64::from(index) + 1));
            }
        }
        let last = *self.slots[&number].endpoints.keys().next_back().unwrap();
        let state = if last > 1 { 3 } else { 2 };
        self.slots.get_mut(&number).unwrap().state = state;
        let context = self.slots[&number].context;
        let mut output: [u32; 8] = self.words(context);
        if !is_end {
            let input = self.input(pointer, 1);
            assert_eq!(
                input[0] >> 27,
                u32::from(last),
                "the last endpoint (6.2.2.2)"
            );
            self.set_hub(number, input);
            output[0] = output[0] & 0x01ff_ffff | input[0] & 0xfe00_0000;
            output[1] = output[1] & 0x00ff_ffff | input[1] & 0xff00_0000;
            output[2] = output[2] & 0xfffc_ffff | input[2] & 0x0003_0000;
        }
        output[3] = output[3] & 0xff | state << 27;
        self.write_context(number, 0, output);
        SUCCESS
    }

    /// Checks what the driver says about a hub (6.2.2).
    fn set_hub(&mut self, number: u8, input: [u32; 8]) {
        let slot = self.slots.get_mut(&number).unwrap();
        let is_hub = input[0] >> 26 & 1 != 0;
        let is_multi = input[0] >> 25 & 1 != 0;
        let ports = byte(input[1], 24);
        let think = byte(input[2] >> 16 & 3, 0);
        slot.hub = is_hub.then_some((ports, is_multi));
        let Some(device) = self.bus.devices.get(&slot.place) else {
            return;
        };
        if device.address != slot.address {
            return;
        }
        if !device.is_honest {
            return;
        }
        if let Kind::Hub(hub) = &device.kind {
            assert!(is_hub, "the controller must know that it is a hub");
            assert_eq!(ports, hub.count, "how many ports it has");
            let is_fast = device.speed == Speed::High;
            assert_eq!(
                think,
                if is_fast { hub.think } else { 0 },
                "how long it thinks"
            );
            assert!(!is_multi || hub.is_multi, "it has only one translator");
        } else {
            assert!(!is_hub, "it is no hub");
            assert_eq!((ports, think), (0, 0), "it is no hub");
        }
    }

    fn add_endpoint(&mut self, number: u8, index: u8, input: [u32; 8]) {
        let (dequeue, cycle) = Self::ring_of(input);
        let slot = &self.slots[&number];
        assert!(
            !slot.endpoints.contains_key(&index),
            "the endpoint {index} is there already (4.6.6)"
        );
        let kind = input[1] >> 3 & 7;
        if matches!(kind, 2 | 6) {
            self.add_bulk(number, index, input);
            return;
        }
        assert_eq!(kind, 7, "only for interrupts to the computer, and bulk");
        let packet = input[1] >> 16;
        let burst = input[1] >> 8 & 0xff;
        let interval = input[0] >> 16 & 0xff;
        let address = (index / 2) | 0x80;
        assert_ne!(input[4] & 0xffff, 0, "an endpoint has an average length");
        assert_eq!(
            input[4] >> 16,
            packet * (burst + 1),
            "what comes at most (4.14.2)"
        );
        if let Some(device) = self.bus.devices.get(&slot.place)
            && device.address == slot.address
            && self.bus.is_reachable(&slot.place)
            && device.is_honest
        {
            let mut rest = device.configuration.as_slice();
            let mut found = None;
            while let Some(length) = rest.first() {
                let (part, others) = rest.split_at(usize::from(*length));
                if found.is_none() && part.get(1..3) == Some(&[5, address]) {
                    found = Some((u32::from(part[4]) | u32::from(part[5]) << 8, part[6]));
                }
                rest = others;
            }
            let (size, period) = found.expect("the device has no such endpoint");
            assert_eq!(packet, size & 0x7ff, "the longest packet (6.2.3.5)");
            let is_fast = device.speed == Speed::High;
            assert_eq!(burst, if is_fast { size >> 11 & 3 } else { 0 }, "bursts");
            // 6.2.3.6.
            let expected = if is_fast {
                u32::from(period.clamp(1, 16)) - 1
            } else {
                (u32::from(period.max(1)) * 8).ilog2()
            };
            assert_eq!(interval, expected, "how often it is asked");
        }
        let endpoint = Endpoint {
            state: State::Running,
            packet: usize::try_from(packet).unwrap(),
            address,
            interval: 125 << interval,
            dequeue,
            cycle,
            is_active: false,
            due: None,
            asked: 0,
            request: None,
            moved: 0,
            is_odd: false,
            bulk: None,
        };
        let slot = self.slots.get_mut(&number).unwrap();
        slot.endpoints.insert(index, endpoint);
        self.write_context(number, u64::from(index), input);
        self.write_state(number, index);
    }

    /// Adds a bulk endpoint (4.8.2.3). It counts its packets from 0.
    fn add_bulk(&mut self, number: u8, index: u8, input: [u32; 8]) {
        let (dequeue, cycle) = Self::ring_of(input);
        let slot = &self.slots[&number];
        let is_in = input[1] >> 3 & 7 == 6;
        assert_eq!(is_in, index % 2 == 1, "the direction of endpoint {index}");
        assert_eq!(input[0] & 0xfc00, 0, "there are no streams");
        assert_ne!(input[4] & 0xffff, 0, "an endpoint has an average length");
        let packet = input[1] >> 16;
        let burst = input[1] >> 8 & 0xff;
        let address = (index / 2) | if is_in { 0x80 } else { 0 };
        let mut last = 1;
        let mut pace = 60;
        if let Some(device) = self.bus.devices.get(&slot.place)
            && device.address == slot.address
            && self.bus.is_reachable(&slot.place)
        {
            let limit = match device.speed {
                Speed::Low => 0,
                Speed::Full => 64,
                Speed::High => 512,
                Speed::Super(_) => 1_024,
            };
            assert!(
                (1..=limit).contains(&packet),
                "bulk packets of {packet} bytes at {:?}",
                device.speed
            );
            if matches!(device.speed, Speed::Super(_)) {
                assert_eq!(packet, 1_024, "USB 3 has only one size (USB 3.2, 9.6.6)");
                last = 31;
                pace = 3;
            } else if device.speed == Speed::High {
                pace = 10;
            }
            if device.is_honest {
                let found = Self::described(&device.configuration, address);
                let (size, expected) = found.expect("the device has no such bulk endpoint");
                assert_eq!(packet, size, "the longest packet (6.2.3.5)");
                assert_eq!(burst, expected, "how many packets come in a row (4.8.2.3)");
            }
        }
        let endpoint = Endpoint {
            state: State::Running,
            packet: usize::try_from(packet).unwrap(),
            address,
            interval: 0,
            dequeue,
            cycle,
            is_active: false,
            due: None,
            asked: 0,
            request: None,
            moved: 0,
            is_odd: false,
            bulk: Some(Bulk {
                way: if is_in { Way::Receive } else { Way::Send },
                count: 0,
                last,
                pace,
                is_within: false,
            }),
        };
        let slot = self.slots.get_mut(&number).unwrap();
        slot.endpoints.insert(index, endpoint);
        self.write_context(number, u64::from(index), input);
        self.write_state(number, index);
    }

    /// Finds a bulk endpoint in the description of a device: the size of its packets, and how many
    /// can come in a row beyond the first.
    fn described(configuration: &[u8], address: u8) -> Option<(u32, u32)> {
        let mut rest = configuration;
        let mut found = None;
        while let Some(length) = rest.first() {
            let (part, others) = rest.split_at(usize::from(*length).clamp(1, rest.len()));
            if let Some(size) = found {
                let burst = (part.get(1) == Some(&0x30)).then(|| u32::from(part[2]));
                return Some((size, burst.unwrap_or(0)));
            }
            if part.get(1..4) == Some(&[5, address, 2]) {
                found = Some(u32::from(part[4]) | u32::from(part[5]) << 8);
            }
            rest = others;
        }
        found.map(|size| (size, 0))
    }

    fn reset_endpoint(&mut self, number: u8, index: u8, keeps: bool) -> u32 {
        let slot = self.slots.get_mut(&number).unwrap();
        let Some(endpoint) = slot.endpoints.get_mut(&index) else {
            return WRONG_STATE;
        };
        if endpoint.state != State::Halted {
            return WRONG_STATE;
        }
        endpoint.state = State::Stopped;
        endpoint.is_odd &= keeps;
        if let Some(bulk) = endpoint.bulk.as_mut().filter(|_| !keeps) {
            bulk.count = 0;
        }
        self.write_state(number, index);
        SUCCESS
    }

    /// Stops an endpoint, and says where (4.6.9).
    fn stop_endpoint(&mut self, number: u8, index: u8, now: u64) -> u32 {
        let slot = &self.slots[&number];
        let Some(endpoint) = slot.endpoints.get(&index) else {
            return WRONG_STATE;
        };
        if endpoint.state != State::Running {
            return WRONG_STATE;
        }
        let (mut place, mut cycle) = (endpoint.dequeue, endpoint.cycle);
        let trb = self.fetch(&mut place, &mut cycle, false);
        // A stage of a control request is a TD of its own. The setup is over at once.
        // A transfer that waits for the device is in progress too.
        let is_within = endpoint.is_active
            && (endpoint.request.is_some()
                || index > 1 && endpoint.moved > 0
                || endpoint.bulk.is_some());
        let left = trb.map_or(0, |trb| usize::try_from(trb[2] & 0x1_ffff).unwrap());
        let left = left.saturating_sub(endpoint.moved);
        let (code, left) = match trb {
            Some(_) if is_within => (STOPPED, left),
            _ => (STOPPED_BETWEEN, 0),
        };
        self.post_transfer(now, number, index, place, code, left);
        self.end_use(number, index);
        let slot = self.slots.get_mut(&number).unwrap();
        let endpoint = slot.endpoints.get_mut(&index).unwrap();
        (endpoint.dequeue, endpoint.cycle) = (place, cycle);
        endpoint.state = State::Stopped;
        endpoint.is_active = false;
        endpoint.due = None;
        self.write_state(number, index);
        SUCCESS
    }

    fn set_dequeue(&mut self, number: u8, index: u8, pointer: u64) -> u32 {
        assert_eq!(pointer & 14, 0, "there are no streams");
        let slot = self.slots.get_mut(&number).unwrap();
        let Some(endpoint) = slot.endpoints.get_mut(&index) else {
            return WRONG_STATE;
        };
        if endpoint.state != State::Stopped {
            return WRONG_STATE;
        }
        endpoint.dequeue = pointer & !15;
        endpoint.cycle = pointer & 1 != 0;
        endpoint.request = None;
        endpoint.moved = 0;
        if let Some(bulk) = &mut endpoint.bulk {
            bulk.is_within = false;
        }
        self.ram(pointer & !15, 16);
        self.write_state(number, index);
        SUCCESS
    }

    fn reset_device(&mut self, number: u8) -> u32 {
        self.check_idle(number, "reset");
        let slot = self.slots.get_mut(&number).unwrap();
        if slot.state < 2 {
            return WRONG_STATE;
        }
        slot.state = 1;
        slot.address = 0;
        slot.hub = None;
        let others: Vec<u8> = slot
            .endpoints
            .keys()
            .copied()
            .filter(|key| *key > 1)
            .collect();
        slot.endpoints.retain(|key, _| *key == 1);
        for index in others {
            self.write_state(number, index);
        }
        let context = self.slots[&number].context;
        let mut output: [u32; 8] = self.words(context);
        output[0] = output[0] & 0x01ff_ffff | 1 << 27;
        output[3] = 1 << 27;
        self.write_context(number, 0, output);
        SUCCESS
    }

    // Transfers.

    /// When this endpoint does something.
    fn endpoint_due(&self, slot: &Slot, endpoint: &Endpoint) -> Option<u64> {
        if endpoint.state != State::Running || !endpoint.is_active {
            return None;
        }
        if endpoint.address == 0 {
            return endpoint.due;
        }
        if let Some(bulk) = &endpoint.bulk {
            let next = endpoint.due?;
            if !self.is_there(slot) {
                return (!self.trouble.is_quiet).then_some(next);
            }
            return self
                .bus
                .bulk_at(&slot.place, bulk.way)
                .map(|due| due.max(next));
        }
        let next = endpoint.asked + endpoint.interval;
        if !self.is_there(slot) {
            return (!self.trouble.is_quiet).then_some(next);
        }
        self.bus.packet_at(&slot.place).map(|due| due.max(next))
    }

    /// Whether the device of this slot still answers.
    fn is_there(&self, slot: &Slot) -> bool {
        self.bus.is_reachable(&slot.place) && self.bus.devices[&slot.place].address == slot.address
    }

    fn halt(&mut self, number: u8, index: u8, code: u32, trb: u64, left: usize, now: u64) {
        let slot = self.slots.get_mut(&number).unwrap();
        let endpoint = slot.endpoints.get_mut(&index).unwrap();
        endpoint.state = State::Halted;
        endpoint.is_active = false;
        endpoint.due = None;
        endpoint.request = None;
        endpoint.moved = 0;
        self.write_state(number, index);
        self.post_transfer(now, number, index, trb, code, left);
        self.end_use(number, index);
    }

    /// Lets an endpoint do its next step.
    fn work(&mut self, number: u8, index: u8, now: u64) {
        let endpoint = &self.slots[&number].endpoints[&index];
        let (mut place, mut cycle) = (endpoint.dequeue, endpoint.cycle);
        let trb = self.fetch(&mut place, &mut cycle, false);
        let slot = self.slots.get_mut(&number).unwrap();
        let endpoint = slot.endpoints.get_mut(&index).unwrap();
        (endpoint.dequeue, endpoint.cycle) = (place, cycle);
        endpoint.asked = now;
        let Some(trb) = trb else {
            endpoint.is_active = false;
            endpoint.due = None;
            return;
        };
        assert_eq!(trb[2] >> 22, 0, "there is only one interrupter");
        if self.slots[&number].endpoints[&index].bulk.is_some() {
            // An endpoint that is still awake finds a new transfer before the doorbell.
            self.claim(number, index);
            self.move_bulk(number, index, now);
            return;
        }
        if index > 1 {
            self.receive(number, index, trb, now);
            return;
        }
        match trb[3] >> 10 & 63 {
            2 => self.setup(number, trb, now),
            3 | 4 => self.stage(number, trb, now),
            other => panic!("the TRB {other} at an endpoint 0 (table 6-92)"),
        }
    }

    /// Goes to the next TRB, and says so if the driver wants that.
    fn advance(&mut self, number: u8, index: u8, now: u64, event: Option<(u32, usize)>) {
        let slot = self.slots.get_mut(&number).unwrap();
        let endpoint = slot.endpoints.get_mut(&index).unwrap();
        let place = endpoint.dequeue;
        endpoint.dequeue = Self::after(place);
        endpoint.moved = 0;
        endpoint.due = Some(now + 125);
        if let Some((code, left)) = event {
            self.post_transfer(now, number, index, place, code, left);
        }
    }

    fn setup(&mut self, number: u8, trb: [u32; 4], now: u64) {
        let bytes = [trb[0].to_le_bytes(), trb[1].to_le_bytes()].concat();
        let half = |place: usize| u16::from_le_bytes([bytes[place], bytes[place + 1]]);
        let setup = Setup {
            kind: bytes[0],
            request: bytes[1],
            value: half(2),
            index: half(4),
            length: half(6),
        };
        assert_eq!(trb[2], 8, "a setup has 8 bytes (6.4.1.2.1)");
        assert_eq!(trb[3] & 0xfffc_039e, 0, "reserved bits of a setup");
        assert_ne!(trb[3] & 0x40, 0, "a setup is in the TRB itself");
        let direction = match (setup.length, setup.is_in()) {
            (0, _) => 0,
            (_, false) => 2,
            (_, true) => 3,
        };
        assert_eq!(trb[3] >> 16 & 3, direction, "the direction of {setup:?}");
        assert_ne!(
            (setup.kind, setup.request),
            (0, 5),
            "only a command does that"
        );
        if (setup.kind, setup.request, setup.value) == (0x02, 1, 0) {
            // "`usb` makes sure that the endpoint is stopped in the controller", before it clears
            // the device.
            let index = 2 * (setup.index & 15) + (setup.index >> 7 & 1);
            let endpoint = u8::try_from(index).unwrap();
            let endpoint = self.slots[&number].endpoints.get(&endpoint);
            assert!(
                endpoint.is_some_and(|endpoint| endpoint.state != State::Running),
                "the endpoint {:#x} runs while it is cleared",
                setup.index
            );
        }
        let slot = self.slots.get_mut(&number).unwrap();
        let (place, address) = (slot.place.clone(), slot.address);
        let endpoint = slot.endpoints.get_mut(&1).unwrap();
        assert!(endpoint.request.is_none(), "a request within a request");
        let trb_place = endpoint.dequeue;
        if !self.is_there(&self.slots[&number]) {
            if self.trouble.is_quiet {
                self.endpoint(number, 1).due = None;
            } else {
                self.halt(number, 1, TRANSACTION, trb_place, 8, now);
            }
            return;
        }
        let reply = self.bus.control(&place, address, setup, now);
        self.endpoint(number, 1).request = Some(Request {
            setup,
            reply,
            has_data: false,
        });
        let event = (trb[3] & 0x20 != 0).then_some((SUCCESS, 0));
        self.advance(number, 1, now, event);
    }

    fn endpoint(&mut self, number: u8, index: u8) -> &mut Endpoint {
        let slot = self.slots.get_mut(&number).unwrap();
        slot.endpoints.get_mut(&index).unwrap()
    }

    /// The part of a control request with the data, or its end.
    fn stage(&mut self, number: u8, trb: [u32; 4], now: u64) {
        let is_data = trb[3] >> 10 & 63 == 3;
        let slot = &self.slots[&number];
        let place = slot.place.clone();
        let address = slot.address;
        let is_there = self.is_there(slot);
        let endpoint = self.endpoint(number, 1);
        let trb_place = endpoint.dequeue;
        let packet = endpoint.packet;
        let request = endpoint
            .request
            .as_mut()
            .expect("a request has a setup first");
        let setup = request.setup;
        let wants_data = setup.length > 0 && !request.has_data;
        assert_eq!(is_data, wants_data, "the parts of {setup:?} (4.11.2.2)");
        let length = usize::try_from(trb[2] & 0x1_ffff).unwrap();
        let is_in = if is_data {
            assert_eq!(trb[2] >> 17 & 31, 0, "nothing comes after it (4.11.2.4)");
            assert_eq!(length, usize::from(setup.length), "the length (4.11.2.2)");
            assert_eq!(trb[3] & 0xfffe_03d8, 0, "bits of the data");
            assert!(setup.is_in(), "no request of this driver sends data");
            true
        } else {
            assert_eq!([trb[0], trb[1], trb[2]], [0; 3], "reserved bits of the end");
            assert_eq!(trb[3] & 0xfffe_03dc, 0, "reserved bits of the end");
            // Table 4-7.
            !(setup.length > 0 && setup.is_in())
        };
        assert_eq!(trb[3] >> 16 & 1 != 0, is_in, "the direction (table 4-7)");
        // Only the first part after the setup gets the reply.
        if is_there && !(request.has_data && !is_data) {
            match request.reply.clone() {
                Reply::Data(_) => {}
                Reply::Late(time, reply) => {
                    request.reply = *reply;
                    endpoint.due = Some(now + time);
                    return;
                }
                Reply::Hang => {
                    endpoint.due = None;
                    return;
                }
                Reply::Stall => {
                    self.halt(number, 1, STALL, trb_place, length, now);
                    return;
                }
                Reply::Silent => {
                    self.bus.get_stuck(&place, address);
                    self.halt(number, 1, TRANSACTION, trb_place, length, now);
                    return;
                }
            }
        }
        if !is_there {
            if self.trouble.is_quiet {
                self.endpoint(number, 1).due = None;
            } else {
                self.halt(number, 1, TRANSACTION, trb_place, length, now);
            }
            return;
        }
        if !is_data {
            self.endpoint(number, 1).request = None;
            let event = (trb[3] & 0x20 != 0).then_some((SUCCESS, 0));
            self.advance(number, 1, now, event);
            return;
        }
        let Reply::Data(mut bytes) = request.reply.clone() else {
            panic!("the other replies have ended before")
        };
        request.has_data = true;
        let real = self.bus.device(&place).packet;
        if bytes.len().min(real) > packet {
            // The device sends more than the controller expects (4.10.2.4).
            self.halt(number, 1, BABBLE, trb_place, length, now);
            return;
        }
        if real < packet {
            // A short packet ends the data.
            bytes.truncate(real);
        }
        bytes.truncate(length);
        let buffer = join(trb[0], trb[1]);
        assert_eq!(
            buffer >> 16,
            (buffer + u64::from(setup.length) - 1) >> 16,
            "a buffer crosses 64 KiB (6.4.1)"
        );
        self.ram(buffer, length);
        self.store(buffer, &bytes);
        let event = if bytes.len() < length {
            (trb[3] & 0x24 != 0).then_some((SHORT, length - bytes.len()))
        } else {
            (trb[3] & 0x20 != 0).then_some((SUCCESS, 0))
        };
        self.advance(number, 1, now, event);
    }

    /// Asks an endpoint for interrupts.
    fn receive(&mut self, number: u8, index: u8, trb: [u32; 4], now: u64) {
        assert_eq!(trb[3] >> 10 & 63, 1, "only normal TRBs are allowed here");
        assert_eq!(trb[3] & 0xffff_01d8, 0, "bits of a TRB for a report");
        assert_eq!(trb[2] >> 17 & 31, 0, "nothing comes after it (4.11.2.4)");
        let length = usize::try_from(trb[2] & 0x1_ffff).unwrap();
        assert_ne!(length, 0, "a report has some bytes");
        let slot = &self.slots[&number];
        let endpoint = &slot.endpoints[&index];
        let (trb_place, moved) = (endpoint.dequeue, endpoint.moved);
        let (packet, is_odd, address) = (endpoint.packet, endpoint.is_odd, endpoint.address);
        let place = slot.place.clone();
        if !self.is_there(slot) {
            self.halt(number, index, TRANSACTION, trb_place, length - moved, now);
            return;
        }
        let bytes = match self.bus.poll(&place, address, is_odd, now) {
            None => return,
            Some(Packet::Stall) => {
                self.halt(number, index, STALL, trb_place, length - moved, now);
                return;
            }
            Some(Packet::Silent) => {
                self.halt(number, index, TRANSACTION, trb_place, length - moved, now);
                return;
            }
            Some(Packet::Data(bytes)) => bytes,
        };
        self.endpoint(number, index).is_odd ^= true;
        let buffer = join(trb[0], trb[1]);
        self.ram(buffer, length);
        if bytes.len() > packet || moved + bytes.len() > length {
            self.halt(number, index, BABBLE, trb_place, length - moved, now);
            return;
        }
        self.store(buffer + u64::try_from(moved).unwrap(), &bytes);
        let left = length - moved - bytes.len();
        if left > 0 && bytes.len() == packet {
            // Only a shorter packet ends it early.
            self.endpoint(number, index).moved += bytes.len();
            return;
        }
        let event = if left > 0 {
            (trb[3] & 0x24 != 0).then_some((SHORT, left))
        } else {
            (trb[3] & 0x20 != 0).then_some((SUCCESS, 0))
        };
        self.advance(number, index, now, event);
    }

    // Bulk.

    /// The TRBs from this place on that belong to the same TD, with their places.
    fn descriptor(&self, mut place: u64, mut cycle: bool) -> Vec<(u64, bool, [u32; 4])> {
        let mut all = Vec::new();
        loop {
            let trb = self.fetch(&mut place, &mut cycle, false);
            let trb = trb.expect("the doorbell rings only when the whole TD is there (4.11.1)");
            assert_eq!(trb[3] >> 10 & 63, 1, "only normal TRBs are allowed here");
            assert_eq!(trb[3] & 0xffff_01c8, 0, "bits of a TRB for bulk");
            assert_eq!(trb[2] >> 22, 0, "there is only one interrupter");
            let length = u64::from(trb[2] & 0x1_ffff);
            let buffer = join(trb[0], trb[1]);
            assert!(length <= 0x1_0000, "one TRB has at most 64 KiB (6.4.1)");
            assert!(
                length == 0 || buffer >> 16 == (buffer + length - 1) >> 16,
                "a buffer crosses 64 KiB (6.4.1)"
            );
            all.push((place, cycle, trb));
            assert!(all.len() < 200, "a TD without an end");
            if trb[3] & 0x10 == 0 {
                return all;
            }
            place = Self::after(place);
        }
    }

    /// Takes the RAM of the next transfer, and fills it with garbage if it receives.
    fn claim(&mut self, number: u8, index: u8) {
        let endpoint = &self.slots[&number].endpoints[&index];
        let way = endpoint.bulk.unwrap().way;
        let (mut place, mut cycle) = (endpoint.dequeue, endpoint.cycle);
        let packet = u32::try_from(endpoint.packet).unwrap();
        let is_new = !endpoint.bulk.unwrap().is_within && endpoint.moved == 0;
        let mine = |one: &Use| (one.slot, one.index) == (number, index) && !one.is_over;
        if self.uses.iter().any(mine) || self.fetch(&mut place, &mut cycle, false).is_none() {
            return;
        }
        let trbs = self.descriptor(place, cycle);
        let length = |trb: &[u32; 4]| trb[2] & 0x1_ffff;
        let total: u32 = trbs.iter().map(|(.., trb)| length(trb)).sum();
        let mut before = 0;
        for (at, (.., trb)) in trbs.iter().enumerate() {
            before += length(trb);
            // How many packets remain after this TRB (4.11.2.4).
            let rest = total.div_ceil(packet).max(1) - before / packet;
            let expected = if at + 1 == trbs.len() {
                0
            } else {
                rest.min(31)
            };
            assert!(
                !is_new || trb[2] >> 17 & 31 == expected,
                "the TD size of TRB {at} is {}, and not {expected} (4.11.2.4)",
                trb[2] >> 17 & 31
            );
            let start = join(trb[0], trb[1]);
            let length = usize::try_from(length(trb)).unwrap();
            let is_near = |one: &&Use| {
                let ends = (start + length as u64, one.start + one.length as u64);
                start < ends.1 && one.start < ends.0
            };
            if let Some(other) = self.uses.iter().find(is_near) {
                panic!("the RAM at {start:#x} is still used by {:?}", other.place);
            }
            self.uses.push(Use {
                slot: number,
                index,
                place: self.slots[&number].place.clone(),
                start,
                length,
                content: (way == Way::Receive).then(|| self.load(start, length)),
                is_over: false,
            });
            if way == Way::Receive {
                self.spoil(start, length);
            }
        }
    }

    /// Fills RAM with garbage, another one each time.
    fn spoil(&mut self, start: u64, length: usize) {
        self.garbage = self.garbage.wrapping_add(59);
        let garbage = self.garbage;
        self.store(start, &vec![garbage; length]);
    }

    /// The driver hears that a transfer is over. Now the bytes are in the RAM, and the controller
    /// does not touch it any more.
    fn give_back(&mut self, (slot, index): (u8, u8)) {
        let is_mine = |one: &mut Use| (one.slot, one.index) == (slot, index) && one.is_over;
        let over: Vec<Use> = self.uses.extract_if(.., is_mine).collect();
        for one in over {
            if let Some(content) = &one.content {
                self.store(one.start, content);
            }
        }
    }

    /// Moves one packet of a bulk transfer.
    fn move_bulk(&mut self, number: u8, index: u8, now: u64) {
        let slot = &self.slots[&number];
        let endpoint = &slot.endpoints[&index];
        let (moved, packet, address) = (endpoint.moved, endpoint.packet, endpoint.address);
        let bulk = endpoint.bulk.unwrap();
        let place = slot.place.clone();
        let trbs = self.descriptor(endpoint.dequeue, endpoint.cycle);
        let length = |trb: &[u32; 4]| usize::try_from(trb[2] & 0x1_ffff).unwrap();
        let first = length(&trbs[0].2) - moved;
        if !self.is_there(slot) {
            self.halt(number, index, TRANSACTION, trbs[0].0, first, now);
            return;
        }
        let rest = trbs.iter().map(|(.., trb)| length(trb)).sum::<usize>() - moved;
        // Where the bytes of this packet are.
        let mut parts = Vec::new();
        let mut wanted = rest.min(packet);
        let mut skip = moved;
        for (.., trb) in &trbs {
            let size = (length(trb) - skip).min(wanted);
            parts.push((join(trb[0], trb[1]) + skip as u64, size));
            wanted -= size;
            skip = 0;
        }
        let mut bytes = Vec::new();
        if bulk.way == Way::Send {
            for (start, size) in &parts {
                bytes.extend(self.load(*start, *size));
            }
        }
        let answer = self
            .bus
            .move_bulk(&place, bulk.way, address, bulk.count, &bytes, now);
        self.endpoint(number, index).due = Some(now + bulk.pace);
        let came = match answer {
            Moved::NotReady | Moved::Repeated => return,
            Moved::Stall => {
                self.halt(number, index, STALL, trbs[0].0, first, now);
                return;
            }
            Moved::Silent => {
                self.halt(number, index, TRANSACTION, trbs[0].0, first, now);
                return;
            }
            Moved::Packet(came) => came,
        };
        if came.len() > rest.min(packet) {
            self.halt(number, index, BABBLE, trbs[0].0, first, now);
            return;
        }
        let count = if bulk.way == Way::Send {
            bytes.len()
        } else {
            let mut left = came.as_slice();
            for (start, size) in &parts {
                let (now, later) = left.split_at(left.len().min(*size));
                self.keep(*start, now);
                left = later;
            }
            came.len()
        };
        let is_short = count < rest.min(packet);
        self.go_on(number, index, &trbs, count, is_short, now);
    }

    /// Remembers what has arrived. The driver sees it only when the transfer is over.
    fn keep(&mut self, start: u64, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let contains = |one: &&mut Use| {
            start >= one.start && start + bytes.len() as u64 <= one.start + one.length as u64
        };
        let one = self.uses.iter_mut().find(contains).unwrap();
        let place = usize::try_from(start - one.start).unwrap();
        let content = one.content.as_mut().unwrap();
        content[place..place + bytes.len()].copy_from_slice(bytes);
        let (from, length) = (one.start, one.length.min(64));
        self.spoil(from, length);
    }

    /// Goes on in the TD after a packet with so many bytes, and tells of what the driver wants to
    /// know (4.10.1.1.2).
    fn go_on(
        &mut self,
        number: u8,
        index: u8,
        trbs: &[(u64, bool, [u32; 4])],
        mut count: usize,
        is_short: bool,
        now: u64,
    ) {
        let endpoint = self.endpoint(number, index);
        let mut bulk = endpoint.bulk.unwrap();
        bulk.count = if bulk.count == bulk.last {
            0
        } else {
            bulk.count + 1
        };
        bulk.is_within = true;
        endpoint.bulk = Some(bulk);
        let mut moved = endpoint.moved;
        let last = trbs.len() - 1;
        for (at, (place, cycle, trb)) in trbs.iter().enumerate() {
            let length = usize::try_from(trb[2] & 0x1_ffff).unwrap();
            let size = count.min(length - moved);
            count -= size;
            moved += size;
            let endpoint = self.endpoint(number, index);
            (endpoint.dequeue, endpoint.cycle) = (*place, *cycle);
            endpoint.moved = moved;
            if moved < length || is_short && count == 0 {
                if !is_short {
                    return;
                }
                let left = length - moved;
                if trb[3] & 0x24 != 0 {
                    self.post_transfer(now, number, index, *place, SHORT, left);
                }
                let (end, cycle, trb) = trbs[last];
                if at != last && trb[3] & 0x20 != 0 {
                    self.post_transfer(now, number, index, end, SHORT, left);
                }
                self.end_transfer(number, index, end, cycle);
                return;
            }
            if trb[3] & 0x20 != 0 {
                self.post_transfer(now, number, index, *place, SUCCESS, 0);
            }
            if at == last {
                self.end_transfer(number, index, *place, *cycle);
                return;
            }
            moved = 0;
        }
    }

    fn end_transfer(&mut self, number: u8, index: u8, place: u64, cycle: bool) {
        self.end_use(number, index);
        let endpoint = self.endpoint(number, index);
        endpoint.dequeue = Self::after(place);
        endpoint.cycle = cycle;
        endpoint.moved = 0;
        if let Some(bulk) = &mut endpoint.bulk {
            bulk.is_within = false;
        }
        // The next one in the ring begins now.
        self.claim(number, index);
    }

    // Time.

    fn firmware_due(&self) -> Option<u64> {
        let Firmware::LetsGo(time) = self.shape.firmware else {
            return None;
        };
        let asked = self.asked_firmware?;
        self.is_firmware_there().0.then_some(asked + time)
    }

    /// The endpoint that does something next.
    fn next_endpoint(&self) -> Option<(u64, u8, u8)> {
        if self.status & 1 != 0 || self.events.as_ref().is_some_and(|events| events.is_full) {
            return None;
        }
        let slots = self.slots.iter();
        let all = slots.flat_map(|(number, slot)| {
            let endpoints = slot.endpoints.iter();
            endpoints.filter_map(|(index, endpoint)| {
                let due = self.endpoint_due(slot, endpoint)?;
                Some((due, *number, *index))
            })
        });
        all.min()
    }

    /// When something happens next.
    pub fn due(&self) -> Option<u64> {
        if self.is_gone {
            return None;
        }
        let is_running = self.status & 1 == 0;
        let is_open = self.events.as_ref().is_some_and(|events| !events.is_full);
        let interrupt = self.wants_interrupt().then_some(self.next_interrupt);
        let command = self.command.as_ref().and_then(|command| command.due);
        let event = [&self.outbox, &self.ports_outbox].map(|outbox| {
            let first = outbox.front().map(|(due, ..)| *due);
            first.filter(|_| is_running && is_open)
        });
        let all = [
            self.stops,
            self.resets,
            self.ready,
            self.firmware_due(),
            self.bus.due(),
            command.filter(|_| is_running && is_open),
            self.aborts,
            self.next_endpoint().map(|(due, ..)| due),
            event[0],
            event[1],
            interrupt.filter(|_| is_running),
        ];
        all.into_iter().flatten().min()
    }

    /// Does everything that is due.
    pub fn run(&mut self, now: u64) {
        for _ in 0..10_000 {
            if self.due().is_none_or(|due| due > now) {
                return;
            }
            self.step(now);
        }
        panic!("the controller never gets done");
    }

    fn step(&mut self, now: u64) {
        let is_due = |due: Option<u64>| due.is_some_and(|due| due <= now);
        if is_due(self.firmware_due()) {
            let legacy = Self::legacy(&self.extended).unwrap();
            self.extended[legacy] &= !(1 << 16);
        }
        if is_due(self.stops) {
            self.stops = None;
            self.stop_all();
        }
        if is_due(self.resets) {
            self.resets = None;
            self.finish_reset(now);
        }
        if is_due(self.ready) {
            self.ready = None;
            self.status &= !(1 << 11);
            self.was_ready_at = now;
        }
        if is_due(self.bus.due()) {
            self.bus.run(now);
        }
        self.report_ports(now);
        let is_open = self.events.as_ref().is_some_and(|events| !events.is_full);
        if self.status & 1 == 0 && is_open {
            if is_due(self.command.as_ref().and_then(|command| command.due))
                && let Some((code, slot)) = self.carry_out(now)
            {
                self.end_command(now, code, slot);
            }
            if is_due(self.aborts) {
                self.abort(now);
            }
            if let Some((due, number, index)) = self.next_endpoint()
                && due <= now
            {
                self.work(number, index, now);
            }
        }
        self.deliver(now);
        self.interrupt(now);
    }

    /// Exchanges a device so fast that its port never looks empty.
    pub fn swap(&mut self, place: &[u8], device: Device, now: u64) {
        self.bus.swap(place, device, now);
        self.step(now);
    }

    /// How many slots are in use.
    pub fn used_slots(&self) -> usize {
        self.slots.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Register {
    Capability(u32),
    Operational(u32),
    /// A port, and the place within its four registers.
    Port(u8, u32),
    /// The number of the frame, at the start of the runtime registers.
    Frame,
    Interrupter(u32),
    Doorbell(u8),
    List(usize),
    Table(usize),
    Nothing,
}
