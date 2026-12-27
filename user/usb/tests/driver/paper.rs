//! A controller on paper, which can also misbehave.
//!
//! **It is stricter than a real one.** Each access to a register, and each entry in a queue, is
//! compared with xHCI 1.2, and whatever is undefined or reserved there fails the test. It also
//! checks in every test:
//!
//! - It never has to use RAM that the driver has not got for it, or before `switch_on`.
//! - Nothing changes in RAM that belongs to the controller: its contexts, its own Pages, the
//!   entries of a job, and the buffer of a job.
//! - There are never two devices that answer at the address 0.

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};

use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;
use usb::Service;

use crate::bus::{Answer, Device, Packet, PortTrick, Speed, Training, Way, buffer};

/// Where the registers are, above 4 GiB, and how many bytes they have.
pub const REGISTERS: u64 = 0x40_2000_0000;
const SIZE: u64 = 0x1_0000;
/// Where the groups of registers start.
const RUNTIME: u64 = 0x2000;
const DOORBELLS: u64 = 0x3000;
const MESSAGES: u64 = 0x5000;
const CAPABILITIES: u64 = 0x8000;

/// The message that the driver gets for its interrupt.
pub const MESSAGE: (u64, u64) = (0xfee0_1000, 0xb1);

/// Bits of USBCMD that mean nothing, and must stay as they are.
const KEPT_COMMAND: u32 = 1 << 14;
/// Bits of USBSTS.
const HALTED: u32 = 1;
const SYSTEM_ERROR: u32 = 1 << 2;
const EVENT: u32 = 1 << 3;
const NOT_READY: u32 = 1 << 11;
/// Bits of PORTSC.
const CONNECTED: u32 = 1;
const ENABLED: u32 = 1 << 1;
const RESETS: u32 = 1 << 4;
const POWER: u32 = 1 << 9;
/// The state of the connection, and some of its values.
const LINK: u32 = 0xf << 5;
const DISABLED: u32 = 4 << 5;
const LOOKS: u32 = 5 << 5;
const INACTIVE: u32 = 6 << 5;
const TRAINS: u32 = 7 << 5;
const COMPLIANCE: u32 = 10 << 5;
const LIGHT: u32 = 1 << 14;
const WAKES: u32 = 1 << 26;
const CHANGES: u32 = 0x7f << 17;

/// How the controller is built. The tests use many.
#[derive(Clone, Debug)]
pub struct Build {
    /// Where the operational registers start.
    pub length: u8,
    pub has_large_contexts: bool,
    pub has_long_addresses: bool,
    /// How many Pages it wants for itself.
    pub own_pages: u32,
    pub slots: u8,
    /// How many ports of USB 3 come first, and how many of USB 2 behind them.
    pub fast_ports: u8,
    pub ports: u8,
    /// The numbers of the speeds low, full and high, if it lists them.
    pub speeds: Option<[u8; 3]>,
    pub slot_type: u8,
    /// Whether a hub is in the controller behind its ports of USB 2.
    pub has_inner_hub: bool,
    /// How long a port of USB 2 needs to go off, in microseconds.
    pub off_time: u64,
    pub switches_power: bool,
    /// Whether it can send messages with a table (MSI-X), and with its settings (MSI).
    pub has_table: bool,
    pub has_message: bool,
    /// How long the firmware takes to give it away. `None` if it has none to ask.
    pub firmware: Option<u64>,
    /// PAGESIZE.
    pub page_sizes: u32,
    pub names: u32,
    /// How long stopping, the reset, and starting take, in microseconds.
    pub stop_time: u64,
    pub reset_time: u64,
    pub start_time: u64,
    /// What USBSTS says after the reset.
    pub status_after_reset: u32,
    /// Whether an interrupt comes for events that the driver has read before.
    pub has_late_interrupts: bool,
    /// Whether it tells that a job was stopped.
    pub tells_of_stops: bool,
    /// Whether it then says that the number of missing bytes means nothing.
    pub has_vague_stops: bool,
    /// Whether it still runs when the driver finds it.
    pub is_running: bool,
}

impl Default for Build {
    fn default() -> Self {
        Self {
            length: 0x40,
            has_large_contexts: false,
            has_long_addresses: true,
            own_pages: 0,
            slots: 64,
            fast_ports: 4,
            ports: 4,
            speeds: None,
            slot_type: 0,
            has_inner_hub: false,
            off_time: 0,
            switches_power: true,
            has_table: true,
            has_message: true,
            firmware: None,
            page_sizes: 1,
            names: 0x000d_1b36,
            stop_time: 100,
            reset_time: 3_000,
            start_time: 50,
            status_after_reset: 0,
            has_late_interrupts: false,
            tells_of_stops: true,
            has_vague_stops: false,
            is_running: false,
        }
    }
}

/// How a command goes wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandTrick {
    /// It ends with this code, and does nothing.
    Code(u8),
    /// It is carried out, and ends with this code.
    WorksWithCode(u8),
    /// It hangs until it is given up.
    Hangs,
    /// The same, but it is carried out in that moment.
    HangsAndWorks,
    /// The controller does not even begin with it.
    IsNotSeen,
    /// It hangs, and cannot be given up.
    HangsForEver,
    /// It gives the device this slot.
    Slot(u8),
}

/// The numbers of commands.
pub const TAKE_SLOT: u32 = 9;
pub const LEAVE_SLOT: u32 = 10;
pub const SET_ADDRESS: u32 = 11;
pub const ADD_ENDPOINT: u32 = 12;
pub const CHANGE_DEVICE: u32 = 13;
pub const RESET_ENDPOINT: u32 = 14;
pub const STOP_ENDPOINT: u32 = 15;
pub const MOVE_ENDPOINT: u32 = 16;
const NOTHING: u32 = 23;
/// In the list of steps, requests have their number plus this.
pub const REQUEST: u32 = 100;

/// RAM that belongs to the controller now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    /// What it writes about the device in this slot.
    Context(u8),
    /// The entry for this slot in the list of devices.
    Entry(u8),
    /// The list of its own Pages, its first entry, and the table with the piece for events.
    OwnList,
    FirstEntry,
    PieceTable,
    Events,
    /// Its own Pages.
    Own,
    /// The entries and the buffer of a job.
    Job(u8, u8),
    Buffer(u8, u8),
    /// The entry of a command, and what it says about a device.
    Command,
    Input,
}

struct Owned {
    what: What,
    start: u64,
    cells: &'static [Cell<u8>],
    bytes: Vec<u8>,
}

/// Something that happens later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    HasStopped,
    IsReset,
    HasStarted,
    FirmwareGivesAway,
    PortIsReset(u8, u64),
    /// This port goes off, if no other device has come since.
    PortIsOff(u8, u64),
    /// The training of a connection is over, or the reset of one.
    Trained(u8, u64),
    LinkIsReset(u8, u64),
    /// The command with this number is done.
    Command(u64),
    /// The command ring stops.
    RingStops,
    /// The job with this number: a request is over, or the device can send a report.
    Job(u8, u8, u64),
    /// The last entry of this request is done, after its data was short.
    LastEntry(u8, u64),
    Interrupt,
    /// This one of the devices that move appears at its new place.
    Move(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EndpointState {
    Running,
    Halted,
    Stopped,
}

/// A job: its entries, with their addresses.
#[derive(Clone, Debug)]
struct Job {
    number: u64,
    /// How many bytes an endpoint of a stick has moved so far.
    moved: u32,
    entries: Vec<(u64, [u32; 4])>,
}

#[derive(Clone, Debug)]
struct Endpoint {
    state: EndpointState,
    /// Where it goes on, and what the cycle bit is there.
    next: u64,
    cycle: bool,
    packet: u16,
    interval: u64,
    /// Whether it moves data for a stick.
    is_bulk: bool,
    /// The bit that the next packet should have.
    toggle: bool,
    job: Option<Job>,
}

#[derive(Clone, Debug)]
struct Slot {
    /// The type that the driver has given it.
    kind: u8,
    way: Way,
    /// Which device has got the address.
    device: u64,
    /// The device that the controller has tried to give an address. It can have it, whatever the
    /// controller knows.
    tried: Option<u64>,
    address: u8,
    is_addressed: bool,
    is_hub: bool,
    /// The fast hub before it, if it is slow.
    translator: Option<Way>,
    context: u64,
    endpoints: BTreeMap<u8, Endpoint>,
}

struct Running {
    number: u64,
    address: u64,
    entry: [u32; 4],
    trick: Option<CommandTrick>,
}

#[derive(Clone, Debug, Default)]
struct RootPort {
    bits: u32,
    /// When a device has come or gone.
    changed_at: u64,
    device: Option<Device>,
    reset: u64,
    trick: Option<PortTrick>,
}

/// The controller.
pub struct Paper {
    root: &'static StandIn<RootStandIn>,
    pub build: Build,
    /// The settings of the PCI device.
    pub settings: Vec<u8>,
    /// Whether `pci` lets it use RAM.
    pub is_on: bool,
    /// The message in its settings, if it uses that.
    pub own_message: Option<(u64, u16)>,
    /// How many interrupts it has sent that the program has not heard.
    pub interrupts: usize,
    pub now: u64,
    command: u32,
    status: u32,
    configuration: u32,
    devices: u64,
    commands: u64,
    commands_cycle: bool,
    is_ring_running: bool,
    ring_stops: bool,
    abort_low: bool,
    running: Option<Running>,
    /// Bits 16 to 20 of the last command.
    running_index: u8,
    management: u32,
    moderation: u32,
    pieces: u32,
    piece_table: u64,
    read_low: u32,
    read: u64,
    is_reading: bool,
    /// The ring for events: where it starts, where the next one goes, and its cycle bit.
    events: u64,
    next_event: u16,
    event_cycle: bool,
    read_event: u16,
    interrupt_due: bool,
    interrupt_after: u64,
    table: [u32; 4],
    firmware: [u32; 2],
    ports: Vec<RootPort>,
    slots: BTreeMap<u8, Slot>,
    owned: Vec<Owned>,
    actions: BTreeMap<(u64, u64), Action>,
    count: u64,
    /// No register may be touched before this time.
    quiet_until: u64,
    /// If it is there, all registers show these values, one after the other. Then ones.
    pub junk: Option<VecDeque<u32>>,
    /// Commands that go wrong: the type, how many of them go well before, and how.
    pub command_tricks: Vec<(u32, usize, CommandTrick)>,
    /// Every command that has ended: its type, its slot and the code.
    pub commands_done: Vec<(u32, u8, u8)>,
    /// Every request, with the way to the device.
    pub requests: Vec<(Way, [u8; 8])>,
    /// The types of all commands, and the numbers of all requests plus [`REQUEST`], in the order in
    /// which they came.
    pub steps: Vec<u32>,
    /// Whether an endpoint goes on after an error. Section 4.10.2 allows that for some errors.
    pub has_soft_errors: bool,
    /// Every report that has arrived: from where, the number of the device and of its reset, and
    /// the bytes.
    pub reports: Vec<(Way, (u64, usize), Vec<u8>)>,
    /// Every entry with data of a stick with its address, and every event for one.
    pub data_entries: Vec<(u64, [u32; 4])>,
    pub data_events: Vec<[u32; 4]>,
    /// How many reports the controller has dropped, because it took them for repetitions.
    pub lost_reports: usize,
    /// Whether the driver has asked for the reset, and how often it was over.
    pub resets: usize,
    /// How long requests take.
    pub request_time: u64,
    /// How long 16 packets of a stick take.
    pub data_time: u64,
    /// When the resets of its ports have begun.
    pub port_resets: Vec<u64>,
    /// The ports whose connection was reset, and when.
    pub link_resets: Vec<(u8, u64)>,
    /// How often the driver has written a register.
    pub writes: usize,
    /// Whether a hub can say something wrong about its ports.
    pub has_lying_hub: bool,
    /// What moves to the half for USB 2 after the driver has switched off this port of USB 3: the
    /// port, after how many microseconds, and where it then appears.
    pub movers: Vec<(u8, u64, Way, Option<Device>)>,
    /// The devices that somebody has pulled out of the controller while they were connected, and
    /// when.
    pub gone: Vec<(u64, Device)>,
    /// When the driver has switched off a port of USB 3.
    pub links_off: Vec<u64>,
    /// If it is there, the controller does nothing by itself any more, and checks nothing. Its
    /// ports show these values, one after the other, and then nothing.
    pub ghosts: Option<VecDeque<u32>>,
}

fn long(low: u32, high: u32) -> u64 {
    u64::from(low) | u64::from(high) << 32
}

fn halves(value: u64) -> [u32; 2] {
    [value as u32, (value >> 32) as u32]
}

fn bits(value: u32, first: u32, count: u32) -> u32 {
    value >> first & ((1 << count) - 1)
}

impl Paper {
    pub fn new(root: &'static StandIn<RootStandIn>, build: Build) -> Self {
        let count = usize::from(build.fast_ports + build.ports);
        let power = if build.switches_power { 0 } else { POWER };
        let port = RootPort {
            bits: power | LIGHT | WAKES,
            ..RootPort::default()
        };
        let settings = settings(&build);
        let firmware = match build.firmware {
            Some(_) => [1 | 1 << 16, 1 << 0 | 1 << 13 | 0x1fc0_0000 & 1 << 22],
            None => [0; 2],
        };
        Self {
            root,
            settings,
            is_on: false,
            own_message: None,
            interrupts: 0,
            now: 0,
            command: KEPT_COMMAND | u32::from(build.is_running),
            status: if build.is_running { 0 } else { HALTED },
            configuration: 1 << 12,
            devices: 0,
            commands: 0,
            commands_cycle: false,
            is_ring_running: false,
            ring_stops: false,
            abort_low: false,
            running: None,
            running_index: 0,
            management: 1 << 5,
            moderation: 0,
            pieces: 1 << 20,
            piece_table: 0,
            read_low: 0,
            read: 0,
            is_reading: false,
            events: 0,
            next_event: 0,
            event_cycle: true,
            read_event: 0,
            interrupt_due: false,
            interrupt_after: 0,
            table: [0, 0, 0, 1],
            firmware,
            ports: vec![port; count],
            slots: BTreeMap::new(),
            owned: Vec::new(),
            actions: BTreeMap::new(),
            count: 0,
            quiet_until: 0,
            junk: None,
            command_tricks: Vec::new(),
            commands_done: Vec::new(),
            requests: Vec::new(),
            steps: Vec::new(),
            has_soft_errors: false,
            reports: Vec::new(),
            lost_reports: 0,
            data_entries: Vec::new(),
            data_events: Vec::new(),
            resets: 0,
            request_time: 300,
            data_time: 200,
            port_resets: Vec::new(),
            link_resets: Vec::new(),
            writes: 0,
            has_lying_hub: false,
            movers: Vec::new(),
            gone: Vec::new(),
            links_off: Vec::new(),
            ghosts: None,
            build,
        }
    }

    fn later(&mut self, time: u64, action: Action) {
        self.count += 1;
        self.actions.insert((self.now + time, self.count), action);
    }

    fn number(&mut self) -> u64 {
        self.count += 1;
        self.count
    }

    /// Returns when something happens next.
    pub fn due(&self) -> Option<u64> {
        self.actions.keys().next().map(|(due, _)| *due)
    }

    /// Lets time pass until then.
    pub fn pass_to(&mut self, time: u64) {
        while let Some(entry) = self.actions.first_entry() {
            let (due, _) = *entry.key();
            if due > time {
                break;
            }
            let action = entry.remove();
            self.now = self.now.max(due);
            self.act(action);
        }
        self.now = self.now.max(time);
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::HasStopped => {
                self.status |= HALTED;
                self.stop_everything();
            }
            Action::IsReset => self.finish_reset(),
            Action::HasStarted => self.status &= !HALTED,
            Action::FirmwareGivesAway => self.firmware[0] &= !(1 << 16),
            Action::PortIsReset(port, number) => self.finish_port_reset(port, number),
            Action::PortIsOff(port, number) => {
                let port = &mut self.ports[usize::from(port)];
                if port.reset == number {
                    port.bits &= !ENABLED;
                }
            }
            Action::Trained(port, number) => self.finish_training(port, number),
            Action::LinkIsReset(port, number) => self.finish_link_reset(port, number),
            Action::Command(number) => {
                if self.running.as_ref().map(|command| command.number) == Some(number) {
                    self.finish_command();
                }
            }
            Action::RingStops => self.stop_ring(),
            Action::Job(slot, index, number) => {
                let endpoint = self
                    .slots
                    .get(&slot)
                    .and_then(|slot| slot.endpoints.get(&index));
                let job = endpoint.and_then(|endpoint| endpoint.job.as_ref());
                if job.map(|job| job.number) == Some(number) {
                    self.go_on(slot, index);
                }
            }
            Action::LastEntry(slot, number) => {
                let endpoint = self
                    .slots
                    .get(&slot)
                    .and_then(|slot| slot.endpoints.get(&1));
                let job = endpoint.and_then(|endpoint| endpoint.job.as_ref());
                if let Some(job) = job
                    && job.number == number
                {
                    let (last, _) = *job.entries.last().unwrap();
                    self.end_job(slot, 1);
                    self.tell_of_job(slot, 1, last, 1, 0);
                }
            }
            Action::Interrupt => self.interrupt(),
            Action::Move(number) => {
                let (_, _, way, device) = &mut self.movers[number];
                if let Some(device) = device.take() {
                    let way = way.clone();
                    self.plug(&way, Some(device));
                }
            }
        }
    }

    // --- RAM ---

    fn cells(&self, address: u64, size: usize) -> &'static [Cell<u8>] {
        assert!(self.is_on, "it may not use RAM yet");
        let is_low = address + size as u64 <= 1 << 32;
        assert!(self.build.has_long_addresses || is_low);
        let cells = self.root.server().device_pages(address);
        let cells = cells.expect("this address is not in the RAM of the driver");
        &cells[..size]
    }

    fn load<const N: usize>(&self, address: u64) -> [u32; N] {
        assert_eq!(address % 4, 0);
        let cells = self.cells(address, 4 * N);
        std::array::from_fn(|number| {
            u32::from_le_bytes(std::array::from_fn(|byte| cells[4 * number + byte].get()))
        })
    }

    /// Writes bytes, also in RAM that belongs to the controller.
    fn store(&mut self, address: u64, bytes: &[u8]) {
        for (cell, byte) in self.cells(address, bytes.len()).iter().zip(bytes) {
            cell.set(*byte);
        }
        for owned in &mut self.owned {
            for (byte, place) in bytes.iter().zip(address..) {
                let place = place.checked_sub(owned.start);
                let place = place.and_then(|place| owned.bytes.get_mut(place as usize));
                if let Some(place) = place {
                    *place = *byte;
                }
            }
        }
    }

    fn store_words(&mut self, address: u64, words: &[u32]) {
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        self.store(address, &bytes);
    }

    /// From now on, nobody else may change this.
    fn own(&mut self, what: What, start: u64, size: usize) {
        let cells = self.cells(start, size);
        for other in &self.owned {
            let is_apart = start + size as u64 <= other.start
                || other.start + other.cells.len() as u64 <= start;
            assert!(is_apart, "{what:?} is the same RAM as {:?}", other.what);
        }
        let bytes = cells.iter().map(Cell::get).collect();
        self.owned.push(Owned {
            what,
            start,
            cells,
            bytes,
        });
    }

    fn disown(&mut self, what: What) {
        self.owned.retain(|owned| owned.what != what);
    }

    /// Checks that nobody has changed what belongs to the controller.
    pub fn check(&self) {
        for owned in &self.owned {
            let is_same = |(cell, byte): (&Cell<u8>, &u8)| cell.get() == *byte;
            let is_right = owned.cells.iter().zip(&owned.bytes).all(is_same);
            assert!(is_right, "the driver has changed {:?}", owned.what);
        }
    }

    // --- Registers ---

    fn operational(&self) -> u64 {
        self.build.length.into()
    }

    pub fn has(&self, address: u64) -> bool {
        (REGISTERS..REGISTERS + SIZE).contains(&address)
    }

    /// Reads a register, by its address.
    pub fn read(&mut self, address: u64) -> u32 {
        assert!(
            self.now >= self.quiet_until,
            "nobody may touch a register now"
        );
        if let Some(junk) = &mut self.junk {
            return junk.pop_front().unwrap_or(u32::MAX);
        }
        let place = address - REGISTERS;
        let operational = self.operational();
        match place {
            0x00..0x20 => self.read_ability(place),
            _ if (operational..operational + 0x1400).contains(&place) => {
                self.read_operational(place - operational)
            }
            0x2020 => self.management,
            0x2024 => self.moderation,
            0x2028 => self.pieces,
            0x2038 => self.read_low & !0xf | u32::from(self.is_reading) << 3,
            MESSAGES..0x5010 => self.table[(place - MESSAGES) as usize / 4],
            CAPABILITIES.. => self.read_capability((place - CAPABILITIES) as usize / 4),
            _ => panic!("nobody needs to read the register at {place:#x}"),
        }
    }

    fn read_ability(&self, place: u64) -> u32 {
        let build = &self.build;
        match place {
            0x00 => 0x0120_0000 | u32::from(build.length),
            0x04 => {
                let ports = u32::from(build.fast_ports + build.ports);
                u32::from(build.slots) | 1 << 8 | ports << 24
            }
            0x08 => build.own_pages >> 5 << 21 | (build.own_pages & 0x1f) << 27 | 0xf4,
            0x10 => {
                u32::from(build.has_long_addresses)
                    | u32::from(build.has_large_contexts) << 2
                    | u32::from(build.switches_power) << 3
                    | (CAPABILITIES as u32 / 4) << 16
            }
            // The lowest bits are reserved, and can be anything.
            0x14 => DOORBELLS as u32 | 0b10,
            0x18 => RUNTIME as u32 | 0b1_0000,
            _ => panic!("nobody needs this register"),
        }
    }

    /// Lets it only do what a test says from now on.
    pub fn haunt(&mut self, ports: Vec<u32>) {
        self.ghosts = Some(ports.into());
        self.owned.clear();
        self.actions.clear();
    }

    /// Writes bytes into the RAM of the driver, if there is any.
    pub fn scribble(&self, address: u64, bytes: &[u8]) {
        let cells = self.root.server().device_pages(address);
        for (cell, byte) in cells.into_iter().flatten().zip(bytes) {
            cell.set(*byte);
        }
    }

    /// The list of capabilities: one of the maker, the firmware, USB 3, and USB 2.
    fn read_capability(&self, word: usize) -> u32 {
        let build = &self.build;
        let mut list = vec![0; 64];
        list[0] = 192 | 4 << 8;
        list[4] = self.firmware[0] | 4 << 8;
        if build.firmware.is_none() {
            list[4] |= 200;
        }
        list[5] = self.firmware[1];
        let name = u32::from_le_bytes(*b"USB ");
        list[8] = 2 | 8 << 8 | 0x0310 << 16;
        list[9] = name;
        list[10] = 1 | u32::from(build.fast_ports) << 8 | 1 << 28;
        list[12] = 0x0005_4034;
        list[16] = 2 | 0x0200 << 16;
        list[17] = name;
        list[18] = u32::from(build.fast_ports + 1) | u32::from(build.ports) << 8;
        list[18] |= u32::from(build.has_inner_hub) << 18;
        list[19] = 0xffff_ffe0 | u32::from(build.slot_type);
        if let Some([low, full, high]) = build.speeds {
            list[18] |= 3 << 28;
            list[20] = u32::from(full) | 2 << 4 | 12 << 16;
            list[21] = u32::from(low) | 1 << 4 | 1_500 << 16;
            list[22] = u32::from(high) | 2 << 4 | 480 << 16;
        }
        list[word]
    }

    fn read_operational(&mut self, place: u64) -> u32 {
        if self.status & NOT_READY != 0 {
            assert!(place <= 4, "the controller is not ready");
        }
        match place {
            0x00 => self.command,
            0x04 => self.status,
            0x08 => self.build.page_sizes,
            0x38 => self.configuration,
            0x400.. => {
                assert_eq!(place % 16, 0, "nobody needs the other registers of a port");
                if let Some(ghosts) = &mut self.ghosts {
                    return ghosts.pop_front().unwrap_or(POWER);
                }
                self.ports[(place - 0x400) as usize / 16].bits
            }
            _ => panic!("nobody needs to read the operational register {place:#x}"),
        }
    }

    /// Writes a register, by its address.
    pub fn write(&mut self, address: u64, value: u32) {
        assert!(
            self.now >= self.quiet_until,
            "nobody may touch a register now"
        );
        self.writes += 1;
        if self.junk.is_some() {
            return;
        }
        let place = address - REGISTERS;
        if self.ghosts.is_some() && !(0x2038..0x2040).contains(&place) {
            return;
        }
        let operational = self.operational();
        let is_stopped = self.status & HALTED != 0;
        match place {
            _ if (operational..operational + 0x1400).contains(&place) => {
                assert_eq!(
                    self.status & NOT_READY,
                    0,
                    "the controller is not ready for a write"
                );
                self.write_operational(place - operational, value);
            }
            0x2020 => {
                assert_eq!(value & !0b11, self.management & !0b11, "reserved bits");
                self.management = value & !1;
            }
            0x2024 => self.moderation = value,
            0x2028 => {
                assert!(is_stopped);
                assert_eq!(value, 1 << 20 | 1, "one piece, and the reserved bits");
                self.pieces = value;
            }
            0x2030 => {
                assert!(is_stopped);
                assert_eq!(value & 0x3f, 0);
                self.piece_table = value.into();
            }
            0x2034 => {
                self.piece_table |= u64::from(value) << 32;
                self.read_piece_table();
            }
            0x2038 => {
                assert_eq!(value & 0b111, 0, "there is only one piece");
                self.read_low = value;
            }
            0x203c => self.write_read_so_far(value),
            DOORBELLS..0x3400 => self.ring((place - DOORBELLS) as usize / 4, value),
            MESSAGES..0x5010 => {
                let word = (place - MESSAGES) as usize / 4;
                assert!(
                    word == 3 || self.table[3] & 1 != 0,
                    "the message must be held back while it changes"
                );
                self.table[word] = value;
            }
            CAPABILITIES.. => self.write_capability((place - CAPABILITIES) as usize / 4, value),
            _ => panic!("nobody may write the register at {place:#x}"),
        }
    }

    fn write_capability(&mut self, word: usize, value: u32) {
        let time = self.build.firmware.expect("there is no such register");
        match word {
            4 => {
                assert_eq!(value & !(1 << 24), self.read_capability(4) & !(1 << 24));
                if value & 1 << 24 != 0 && self.firmware[0] & 1 << 24 == 0 {
                    self.firmware[0] |= 1 << 24;
                    if time != u64::MAX {
                        self.later(time, Action::FirmwareGivesAway);
                    }
                }
            }
            5 => {
                assert_eq!(value & (1 << 0 | 1 << 4 | 7 << 13), 0, "interrupts stay on");
                assert_eq!(value >> 29, 7, "old events stay");
                assert_eq!(value & 1 << 22, self.firmware[1] & 1 << 22, "reserved bits");
                self.firmware[1] = value & 0x1fff_ffff;
            }
            _ => panic!("there is no such register"),
        }
    }

    fn write_operational(&mut self, place: u64, value: u32) {
        let is_stopped = self.status & HALTED != 0;
        match place {
            0x00 => self.write_command(value),
            0x18 => self.write_ring_low(value),
            0x1c => {
                if self.is_ring_running {
                    assert_eq!(value, halves(self.commands)[1], "a race could take this");
                    if std::mem::take(&mut self.abort_low) {
                        self.abort();
                    }
                } else {
                    self.commands = long(halves(self.commands)[0], value);
                }
            }
            0x30 => {
                assert!(is_stopped);
                assert_eq!(value & 0x3f, 0);
                self.devices = value.into();
            }
            0x34 => {
                assert!(is_stopped);
                self.devices |= u64::from(value) << 32;
            }
            0x38 => {
                assert!(is_stopped);
                assert_eq!(value >> 8, self.configuration >> 8, "reserved bits");
                assert!(value & 0xff <= u32::from(self.build.slots));
                self.configuration = value;
            }
            0x400.. => {
                assert_eq!(place % 16, 0, "nobody needs the other registers of a port");
                self.write_port((place - 0x400) as usize / 16, value);
            }
            _ => panic!("nobody may write the operational register {place:#x}"),
        }
    }

    fn write_command(&mut self, value: u32) {
        assert_eq!(
            value & !0b1111 & !(1 << 10),
            KEPT_COMMAND,
            "reserved bits, or bits that nobody needs"
        );
        let is_stopped = self.status & HALTED != 0;
        if value & 1 << 1 != 0 {
            assert!(is_stopped, "it can be reset only when it has stopped");
            assert_eq!(value & 1, 0);
            self.command = value;
            self.status |= NOT_READY;
            self.quiet_until = self.now + 1_000;
            self.stop_everything();
            self.actions.clear();
            if self.build.reset_time != u64::MAX {
                self.later(self.build.reset_time, Action::IsReset);
            }
            return;
        }
        let had_run = self.command & 1 != 0;
        self.command = value;
        match (had_run, value & 1 != 0) {
            (false, true) => {
                assert!(is_stopped, "it has not stopped yet");
                self.begin();
            }
            (true, false) if self.build.stop_time != u64::MAX => {
                self.later(self.build.stop_time, Action::HasStopped);
            }
            _ => {}
        }
    }

    fn stop_everything(&mut self) {
        self.check();
        self.owned.clear();
        self.slots.clear();
        self.running = None;
        self.is_ring_running = false;
        self.interrupts = 0;
    }

    fn finish_reset(&mut self) {
        self.resets += 1;
        self.command = KEPT_COMMAND;
        self.status = HALTED | self.build.status_after_reset;
        self.management = 1 << 5;
        self.pieces = 1 << 20;
        self.configuration = 1 << 12;
        for (port, number) in self.ports.iter_mut().zip(0..) {
            // Section 4.19.1.1: whatever is there appears as new.
            port.bits &= LIGHT | WAKES;
            port.reset = 0;
            if number < self.build.fast_ports {
                port.bits |= LOOKS;
            }
            if !self.build.switches_power {
                port.bits |= POWER;
            }
            if let Some(device) = &mut port.device {
                device.reset(0);
            }
        }
        for number in 0..self.ports.len() {
            self.notice(number);
        }
    }

    /// Checks everything that the driver has written before it lets the controller run (section
    /// 4.2).
    fn begin(&mut self) {
        assert_eq!(self.command & 0b1100, 0b0100, "only its own interrupts");
        assert!(self.resets > 0, "it was not reset");
        let has_table = self.table[3] & 1 == 0;
        assert!(
            self.own_message.is_none() == has_table,
            "either the settings or the table"
        );
        if self.own_message.is_none() {
            let [low, high, value, _] = self.table;
            assert_eq!((long(low, high), u64::from(value)), MESSAGE);
        }
        assert_eq!(self.management & 0b11, 0b10, "its interrupt is off");
        assert!(self.moderation & 0xffff <= 4_000, "interrupts come late");
        assert_ne!(self.configuration & 0xff, 0);
        assert_ne!(self.piece_table, 0);
        assert_ne!(self.commands, 0);
        assert_eq!(self.read, self.events, "all events are to come");
        self.is_reading = false;
        let list = self.load::<2>(self.devices);
        if self.build.own_pages != 0 {
            let list = long(list[0], list[1]);
            assert_eq!(list % 64, 0);
            let count = self.build.own_pages as usize;
            self.own(What::FirstEntry, self.devices, 8);
            self.own(What::OwnList, list, 8 * count);
            for number in 0..self.build.own_pages {
                let [low, high] = self.load(list + 8 * u64::from(number));
                let page = long(low, high);
                assert_eq!(page % 4_096, 0);
                assert!(self.load::<1024>(page).iter().all(|word| *word == 0));
                self.own(What::Own, page, 4_096);
                // It keeps something there, and would notice if it is gone.
                self.store(page + 8, &[number as u8; 32]);
            }
        } else {
            assert_eq!(list, [0; 2]);
        }
        if self.build.start_time != u64::MAX {
            self.later(self.build.start_time, Action::HasStarted);
        }
        // Whatever has happened at the ports before.
        for number in 0..self.ports.len() {
            if self.ports[number].bits & CHANGES != 0 {
                self.tell_of_port(number);
            }
        }
    }

    fn read_piece_table(&mut self) {
        assert_eq!(self.piece_table % 64, 0);
        let [low, high, size, rest] = self.load(self.piece_table);
        assert_eq!((size, rest), (256, 0), "the size of the ring for events");
        self.events = long(low, high);
        assert_eq!(self.events % 64, 0);
        assert!(self.load::<1024>(self.events).iter().all(|word| *word == 0));
        self.next_event = 0;
        self.read_event = 0;
        self.event_cycle = true;
        self.own(What::PieceTable, self.piece_table, 16);
        self.own(What::Events, self.events, 4_096);
    }

    // --- Events and interrupts ---

    /// Writes an event.
    pub fn post(&mut self, [a, b, c, d]: [u32; 4]) {
        if self.status & HALTED != 0 && self.command & 1 == 0 {
            return;
        }
        let used = (self.next_event + 256 - self.read_event) % 256;
        assert!(used < 254, "the driver does not read its events");
        let control = d & !1 | u32::from(self.event_cycle);
        let address = self.events + 16 * u64::from(self.next_event);
        self.store_words(address, &[a, b, c, control]);
        self.next_event += 1;
        if self.next_event == 256 {
            self.next_event = 0;
            self.event_cycle = !self.event_cycle;
        }
        self.status |= EVENT;
        self.interrupt_due = true;
        self.think_of_interrupt();
    }

    fn think_of_interrupt(&mut self) {
        if self.interrupt_due && !self.is_reading {
            let time = self.interrupt_after.saturating_sub(self.now);
            self.later(time, Action::Interrupt);
        }
    }

    fn interrupt(&mut self) {
        let has_events = self.next_event != self.read_event || self.build.has_late_interrupts;
        if !self.interrupt_due || self.is_reading || self.now < self.interrupt_after {
            return;
        }
        self.interrupt_due = false;
        if has_events {
            self.is_reading = true;
            self.interrupt_after = self.now + u64::from(self.moderation & 0xffff) / 4;
            self.interrupts += 1;
        }
    }

    fn write_read_so_far(&mut self, high: u32) {
        let value = long(self.read_low, high);
        let address = value & !0xf;
        self.check();
        self.read = address;
        if self.piece_table == 0 {
            // The driver writes the table after it.
            self.events = address;
            return;
        }
        let place = address.checked_sub(self.events).unwrap() / 16;
        let place = u16::try_from(place).unwrap();
        assert!(place < 256);
        let used = (self.next_event + 256 - self.read_event) % 256;
        let read = (place + 256 - self.read_event) % 256;
        assert!(read <= used, "the driver has read what is not there");
        self.read_event = place;
        if value & 1 << 3 != 0 {
            self.is_reading = false;
            if self.next_event != self.read_event {
                self.interrupt_due = true;
            }
            self.think_of_interrupt();
        }
    }

    // --- Ports ---

    fn index(&self, way: &[u8]) -> usize {
        usize::from(way[0]) - 1
    }

    /// Returns the device at this way.
    pub fn device(&mut self, way: &[u8]) -> Option<&mut Device> {
        let port = self.index(way);
        self.ports[port].device.as_mut()?.find(&way[1..])
    }

    /// Plugs a device in, or pulls one out.
    pub fn plug(&mut self, way: &[u8], device: Option<Device>) -> Option<Device> {
        self.count += 1;
        let id = self.count;
        let device = device.map(|device| Device {
            id,
            plugged_at: self.now,
            ..device
        });
        if let ([hubs @ .., port], true) = (way, way.len() > 1) {
            let hub = self.device(hubs)?;
            return hub.port(*port)?.plug(device);
        }
        let number = self.index(way);
        let is_fast = self.is_fast(number);
        assert!(
            device
                .iter()
                .all(|device| device.speed.is_usb3() == is_fast)
        );
        let port = &mut self.ports[number];
        let old = port.device.take();
        if let Some(old) = &old
            && port.bits & CONNECTED != 0
        {
            self.gone.push((self.now, old.clone()));
        }
        port.device = device;
        port.changed_at = self.now;
        port.reset = 0;
        port.trick = None;
        if is_fast {
            // A port that is switched off notices nothing (section 4.19.1.2.1).
            if port.bits & LINK != DISABLED {
                let changes = u32::from(port.bits & CONNECTED != 0) << 17;
                let bits = port.bits & !(CONNECTED | ENABLED | RESETS | LINK | 0xf << 10) | LOOKS;
                self.change_port(number, bits, changes);
                self.notice(number);
            }
            return old;
        }
        if port.bits & CONNECTED != 0 {
            let bits = port.bits & !(CONNECTED | ENABLED | RESETS | 0xf << 10);
            self.change_port(number, bits, 1 << 17);
        }
        self.notice(number);
        old
    }

    /// Returns whether a port is one of USB 3.
    fn is_fast(&self, number: usize) -> bool {
        number < usize::from(self.build.fast_ports)
    }

    /// Begins to train the connection of a port of USB 3.
    fn train(&mut self, number: usize) {
        let training = self.number();
        let port = &mut self.ports[number];
        port.bits = port.bits & !LINK | TRAINS;
        port.reset = training;
        let device = port.device.as_ref().unwrap();
        let is_slow = device.trainings.front() == Some(&Training::Slow);
        let time = if is_slow { 300_000 } else { 20_000 };
        self.later(time, Action::Trained(number as u8, training));
    }

    fn finish_training(&mut self, number: u8, training: u64) {
        let number = usize::from(number);
        let now = self.now;
        let port = &mut self.ports[number];
        if port.reset != training {
            return;
        }
        let device = port.device.as_mut().unwrap();
        let speed = if device.speed == Speed::Super { 4 } else { 5 };
        let result = device.trainings.pop_front();
        let bits = port.bits & !(LINK | 0xf << 10);
        match result {
            // Table 5-27: there is no change bit for it.
            Some(Training::Compliance) => port.bits = bits | COMPLIANCE,
            Some(Training::Inactive) => self.change_port(number, bits | INACTIVE, 1 << 22),
            Some(Training::Half) => {
                device.connected_at = now;
                self.change_port(number, bits | CONNECTED | TRAINS, 1 << 17);
            }
            None | Some(Training::Slow) => {
                device.connected_at = now;
                device.reset(now);
                let bits = bits | CONNECTED | ENABLED | speed << 10;
                self.change_port(number, bits, 1 << 17);
            }
        }
    }

    /// The end of a "Warm Reset" (section 4.19.5.1). Then the port looks for a device again.
    fn finish_link_reset(&mut self, number: u8, reset: u64) {
        let number = usize::from(number);
        let port = &self.ports[number];
        if port.reset != reset {
            return;
        }
        let bits = port.bits & !(RESETS | CONNECTED | ENABLED | LINK) | LOOKS;
        self.change_port(number, bits, 1 << 21 | 1 << 19);
        self.notice(number);
    }

    /// Writes a port of USB 3.
    fn write_fast_port(&mut self, number: usize, value: u32) {
        let old = self.ports[number].bits;
        let mut bits = old & !(value & CHANGES) | value & POWER;
        let is_reset = value & RESETS != 0;
        let is_link_reset = value & 1 << 31 != 0;
        let is_off = value & ENABLED != 0;
        assert_eq!(value & 1 << 16, 0, "nobody needs another state");
        let count = [is_reset, is_link_reset, is_off];
        let count = count.iter().filter(|is_set| **is_set).count();
        assert!(count <= 1, "several things at once");
        assert!(
            count == 0 || value & CHANGES == 0,
            "nobody has read this change"
        );
        assert!(count == 0 || old & RESETS == 0, "it is being reset");
        assert_eq!(value & LINK, 0);
        assert!(!is_off, "it would not notice that its device goes");
        if value & POWER == 0 {
            // Section 4.19.4: the port says nothing any more, also not about this change.
            assert_eq!(count, 0, "several things at once");
            assert_eq!(value & CHANGES, 0, "nobody has read this change");
            self.ports[number].reset = 0;
            self.ports[number].bits = old
                & !(CONNECTED | ENABLED | RESETS | CHANGES | POWER | LINK | 0xf << 10)
                | DISABLED;
            self.links_off.push(self.now);
            for index in 0..self.movers.len() {
                let (port, time, ..) = self.movers[index];
                if usize::from(port) == number + 1 {
                    self.later(time, Action::Move(index));
                }
            }
            return;
        }
        if old & POWER == 0 {
            assert_eq!(count, 0, "several things at once");
            bits = bits & !LINK | LOOKS;
        }
        let is_broken = matches!(old & LINK, INACTIVE | COMPLIANCE);
        if is_reset || is_link_reset {
            assert_ne!(old & LINK, DISABLED, "nothing happens there");
            // Nobody can notice an exchange between the look at a port and its reset.
            let is_new = self.now < self.ports[number].changed_at + 100;
            assert!(
                is_link_reset == is_broken || is_new,
                "the wrong kind of reset"
            );
            if is_reset && is_new && old & CONNECTED == 0 {
                return;
            }
            let now = self.now;
            let reset = self.number();
            let port = &mut self.ports[number];
            port.reset = reset;
            bits = bits & !ENABLED | RESETS;
            if is_link_reset {
                self.link_resets.push((number as u8 + 1, now));
                self.later(80_000, Action::LinkIsReset(number as u8, reset));
            } else {
                assert_ne!(old & CONNECTED, 0, "nobody is there");
                let device = port.device.as_mut().unwrap();
                port.trick = device.port_tricks.pop_front();
                self.port_resets.push(now);
                if port.trick != Some(PortTrick::Never) {
                    self.later(12_000, Action::PortIsReset(number as u8, reset));
                }
            }
        }
        self.ports[number].bits = bits;
        self.notice(number);
    }

    /// Shows a device that is there.
    fn notice(&mut self, number: usize) {
        if self.is_fast(number) {
            let port = &self.ports[number];
            if port.device.is_some() && port.bits & (POWER | LINK | RESETS) == POWER | LOOKS {
                self.train(number);
            }
            return;
        }
        let port = &self.ports[number];
        if port.device.is_some() && port.bits & (POWER | CONNECTED) == POWER {
            // The speed is not known yet, so it shows something wrong.
            let bits = port.bits & !(0xf << 10 | 0xf << 5) | CONNECTED | 7 << 5 | 1 << 10;
            self.change_port(number, bits, 1 << 17);
        }
    }

    /// Changes a port, and tells about it.
    fn change_port(&mut self, number: usize, bits: u32, changes: u32) {
        let port = &mut self.ports[number];
        let is_first = port.bits & CHANGES == 0;
        port.bits = bits | port.bits & CHANGES | changes;
        // Section 4.19.2: there is an event only for the first change.
        if is_first && changes != 0 {
            self.tell_of_port(number);
        }
    }

    fn tell_of_port(&mut self, number: usize) {
        if self.status & HALTED == 0 || self.command & 1 != 0 {
            self.post([(number as u32 + 1) << 24, 0, 1 << 24, 34 << 10]);
        }
    }

    fn write_port(&mut self, number: usize, value: u32) {
        let old = self.ports[number].bits;
        assert_eq!(value & (LIGHT | WAKES), old & (LIGHT | WAKES), "they stay");
        if self.is_fast(number) {
            assert_eq!(value & (1 << 2 | 1 << 24 | 0b11 << 28), 0, "reserved");
            self.write_fast_port(number, value);
            return;
        }
        assert!(value & POWER >= old & POWER, "a port loses its power");
        // LWS, the reserved bits, and the reset for USB 3.
        assert_eq!(
            value & (1 << 2 | 1 << 16 | 1 << 24 | 0b11 << 28 | 1 << 31),
            0
        );
        let mut bits = old & !(value & CHANGES);
        bits |= value & POWER;
        if value & ENABLED != 0 {
            assert_eq!(value & RESETS, 0);
            if self.build.off_time == 0 {
                bits &= !ENABLED;
            } else {
                // Section 5.4.8: nothing tells when this has happened.
                let reset = self.ports[number].reset;
                self.later(self.build.off_time, Action::PortIsOff(number as u8, reset));
            }
        }
        if value & RESETS != 0 {
            assert_ne!(old & POWER, 0);
            assert_eq!(value & CHANGES, 0, "nobody has read this change");
            if bits & CONNECTED != 0 {
                if let Some(device) = &self.ports[number].device {
                    device.check_stay(self.now);
                }
                self.port_resets.push(self.now);
                bits = bits & !ENABLED | RESETS;
                let reset = self.number();
                let port = &mut self.ports[number];
                port.reset = reset;
                port.trick = port
                    .device
                    .as_mut()
                    .and_then(|device| device.port_tricks.pop_front());
                if port.trick != Some(PortTrick::Never) {
                    self.later(12_000, Action::PortIsReset(number as u8, reset));
                }
            }
        }
        self.ports[number].bits = bits;
        self.notice(number);
    }

    fn finish_port_reset(&mut self, number: u8, reset: u64) {
        let speeds = self.speeds();
        let now = self.now;
        let port = &mut self.ports[usize::from(number)];
        if port.reset != reset {
            return;
        }
        let Some(device) = &mut port.device else {
            return;
        };
        device.reset(now);
        let speed = match port.trick {
            Some(PortTrick::Speed) => 15,
            _ => speeds[device.speed as usize],
        };
        let mut bits = port.bits & !(RESETS | 0xf << 5 | 0xf << 10) | u32::from(speed) << 10;
        if port.trick != Some(PortTrick::Off) {
            bits |= ENABLED;
        }
        self.change_port(number.into(), bits, 1 << 21);
    }

    /// The numbers of all speeds.
    fn speeds(&self) -> [u8; 5] {
        let [low, full, high] = self.build.speeds.unwrap_or([2, 1, 3]);
        [low, full, high, 4, 5]
    }

    /// Returns the state of the connection of a port.
    pub fn link(&self, port: u8) -> u32 {
        (self.ports[usize::from(port) - 1].bits & LINK) >> 5
    }

    /// Lets the connection of a port of USB 3 fail that has worked (section 4.19.1.2.6).
    pub fn break_link(&mut self, port: u8) {
        let number = usize::from(port) - 1;
        let port = &mut self.ports[number];
        port.reset = 0;
        let bits = port.bits & !(CONNECTED | ENABLED | RESETS | LINK) | INACTIVE;
        self.change_port(number, bits, 1 << 17 | 1 << 22);
    }

    /// Switches a port off after an error on it (section 4.19.1.1.6).
    pub fn switch_port_off(&mut self, port: u8) {
        let number = usize::from(port) - 1;
        let bits = self.ports[number].bits;
        if bits & ENABLED != 0 {
            self.change_port(number, bits & !ENABLED, 1 << 18);
        }
    }

    /// Exchanges the device at a port, or switches the port on, and there is no event about it.
    pub fn change_in_silence(&mut self, port: u8, device: Option<Device>) {
        let number = usize::from(port) - 1;
        self.count += 1;
        let (id, plugged_at) = (self.count, self.now);
        let port = &mut self.ports[number];
        if let Some(device) = device {
            port.device = Some(Device {
                id,
                plugged_at,
                ..device
            });
            port.bits = port.bits & !ENABLED | 1 << 17;
        } else {
            port.bits |= ENABLED;
        }
    }

    /// Takes the power from a port because its device wants too much (section 4.19.1.1.7).
    pub fn overload_port(&mut self, port: u8) {
        let number = usize::from(port) - 1;
        let bits = self.ports[number].bits & !(POWER | ENABLED | CONNECTED | RESETS);
        self.ports[number].reset = 0;
        self.change_port(number, bits, 1 << 20 | 1 << 17);
    }

    /// Reports an error of the controller itself.
    pub fn break_down(&mut self) {
        self.status |= SYSTEM_ERROR | HALTED;
        self.tell_anyway();
    }

    /// Interrupts without an event.
    pub fn tell_anyway(&mut self) {
        self.interrupts += 1;
    }

    /// Calls this for each port that has power, with when a hub has given it, and the device there. A
    /// hub that nobody uses gives none.
    pub fn each_powered(&self, visit: &mut impl FnMut(&Way, Option<u64>, Option<&Device>)) {
        for (port, number) in self.ports.iter().zip(1..=255) {
            let way = vec![number];
            if port.bits & POWER != 0 {
                visit(&way, None, port.device.as_ref());
            }
            if let Some(device) = &port.device {
                device.each_powered(&way, visit);
            }
        }
    }

    /// Calls this for each device that hears what is said on the bus.
    fn each_reachable(&self, visit: &mut impl FnMut(&Way, &Device)) {
        for (port, number) in self.ports.iter().zip(1..=255) {
            if let Some(device) = &port.device
                && port.bits & ENABLED != 0
            {
                device.each_reachable(&vec![number], visit);
            }
        }
    }

    /// Returns whether one of these devices of USB 2 hears what is said on the bus.
    fn reaches_slow(&self, is_meant: impl Fn(&Device) -> bool) -> bool {
        let mut is_there = false;
        self.each_reachable(&mut |_, device| {
            is_there |= !device.speed.is_usb3() && is_meant(device);
        });
        is_there
    }

    /// Returns whether this device hears what is said on the bus, at this address.
    fn is_reachable(&self, way: &Way, id: u64, address: u8) -> bool {
        let mut is_there = false;
        self.each_reachable(&mut |other, device| {
            is_there |= other == way && device.id == id && device.address == address;
        });
        is_there
    }

    // --- Commands ---

    fn write_ring_low(&mut self, value: u32) {
        assert_eq!(value & 0b11_1000, 0, "reserved bits");
        if self.is_ring_running {
            assert_eq!(value & 0b111, 0b100, "only giving a command up works now");
            // It waits for the other half.
            self.abort_low = true;
            return;
        }
        assert_eq!(value & 0b110, 0);
        assert!(value != 0 && self.running.is_none());
        self.commands = u64::from(value & !0x3f);
        self.commands_cycle = value & 1 != 0;
    }

    fn abort(&mut self) {
        let is_stubborn = self
            .running
            .as_ref()
            .is_some_and(|command| matches!(command.trick, Some(CommandTrick::HangsForEver)));
        self.ring_stops = true;
        if !is_stubborn {
            self.later(200, Action::RingStops);
        }
    }

    fn stop_ring(&mut self) {
        if let Some(running) = &self.running {
            let is_done = matches!(running.trick, Some(CommandTrick::HangsAndWorks));
            if is_done {
                self.finish_command();
            }
        }
        if let Some(running) = &self.running {
            if running.trick == Some(CommandTrick::IsNotSeen) {
                self.commands = running.address;
                self.disown(What::Command);
                self.running = None;
            } else {
                self.end_command(25);
            }
        }
        self.is_ring_running = false;
        self.ring_stops = false;
        let [low, high] = halves(self.commands);
        self.post([low, high, 24 << 24, 33 << 10]);
    }

    fn ring(&mut self, slot: usize, value: u32) {
        assert_eq!(self.status & HALTED, 0, "it does not run yet");
        self.check();
        if slot == 0 {
            assert_eq!(value, 0);
            assert!(!self.ring_stops, "the ring is stopping");
            self.is_ring_running = true;
            if self.running.is_none() {
                self.next_command();
            }
            return;
        }
        let slot = u8::try_from(slot).unwrap();
        let index = u8::try_from(value).unwrap();
        let slots = self.slots.get_mut(&slot).expect("nobody has this slot");
        let endpoint = slots
            .endpoints
            .get_mut(&index)
            .expect("there is no such endpoint");
        assert_ne!(
            endpoint.state,
            EndpointState::Halted,
            "the endpoint stands still"
        );
        endpoint.state = EndpointState::Running;
        assert!(endpoint.job.is_none(), "it has a job already");
        self.next_job(slot, index);
    }

    /// Reads an entry of a ring if it belongs to the controller, and goes on to the next one.
    fn fetch(&self, next: &mut u64, cycle: &mut bool) -> Option<(u64, [u32; 4])> {
        loop {
            let entry @ [low, high, status, control] = self.load(*next);
            if (control & 1 != 0) != *cycle {
                return None;
            }
            let address = *next;
            if bits(control, 10, 6) != 6 {
                *next += 16;
                return Some((address, entry));
            }
            // The link back to the start (section 6.4.4.1).
            assert_eq!((status, control & !1), (0, 6 << 10 | 1 << 1));
            *next = long(low, high);
            assert_eq!(*next % 16, 0);
            *cycle = !*cycle;
        }
    }

    fn next_command(&mut self) {
        let (mut next, mut cycle) = (self.commands, self.commands_cycle);
        let Some((address, entry)) = self.fetch(&mut next, &mut cycle) else {
            return;
        };
        (self.commands, self.commands_cycle) = (next, cycle);
        let kind = bits(entry[3], 10, 6);
        let mut trick = None;
        self.command_tricks.retain_mut(|(wanted, after, what)| {
            if *wanted != kind || trick.is_some() {
                return true;
            }
            if *after == 0 {
                trick = Some(*what);
                return false;
            }
            *after -= 1;
            true
        });
        self.own(What::Command, address, 16);
        let number = self.number();
        self.running = Some(Running {
            number,
            address,
            entry,
            trick,
        });
        if trick == Some(CommandTrick::IsNotSeen) {
            return;
        }
        self.look_at_command(entry);
        let is_hanging = matches!(
            trick,
            Some(CommandTrick::Hangs | CommandTrick::HangsAndWorks | CommandTrick::HangsForEver)
        );
        if !is_hanging {
            self.later(30, Action::Command(number));
        }
    }

    /// Checks the bits of a command that do not depend on anything (section 6.4.3).
    fn look_at_command(&mut self, [low, high, status, control]: [u32; 4]) {
        let kind = bits(control, 10, 6);
        assert_eq!(status, 0);
        let size = if self.build.has_large_contexts {
            64
        } else {
            32
        };
        let allowed = match kind {
            TAKE_SLOT => 0x1f << 16,
            LEAVE_SLOT | SET_ADDRESS | ADD_ENDPOINT | CHANGE_DEVICE => 0xff << 24,
            RESET_ENDPOINT | STOP_ENDPOINT | MOVE_ENDPOINT => 0xff << 24 | 0x1f << 16,
            NOTHING => 0,
            _ => panic!("nobody needs the command {kind}"),
        };
        assert_eq!(control & !(allowed | 0x3f << 10 | 1), 0, "reserved bits");
        match kind {
            SET_ADDRESS | ADD_ENDPOINT | CHANGE_DEVICE => {
                let input = long(low, high);
                assert_eq!(input % 16, 0);
                assert!(input % 4_096 + 33 * size <= 4_096, "it crosses a Page");
                self.own(What::Input, input, 33 * size as usize);
            }
            MOVE_ENDPOINT => assert_eq!(low & 0b1110, 0),
            _ => assert_eq!((low, high), (0, 0)),
        }
    }

    fn finish_command(&mut self) {
        let running = self.running.as_ref().unwrap();
        let (entry, trick) = (running.entry, running.trick);
        let code = match trick {
            Some(CommandTrick::Code(code)) => Some(code),
            Some(CommandTrick::WorksWithCode(code)) => self.carry_out(entry, trick).map(|_| code),
            _ => self.carry_out(entry, trick),
        };
        // `None`: it hangs, because the device does not answer.
        if let Some(code) = code {
            self.end_command(code);
        }
    }

    fn end_command(&mut self, code: u8) {
        self.check();
        self.disown(What::Command);
        self.disown(What::Input);
        let running = self.running.take().unwrap();
        self.running_index = bits(running.entry[3], 16, 5) as u8;
        let [low, high] = halves(running.address);
        let kind = bits(running.entry[3], 10, 6);
        let slot = match kind {
            TAKE_SLOT if code == 1 => self.new_slot(running.trick),
            _ => (running.entry[3] >> 24) as u8,
        };
        self.commands_done.push((kind, slot, code));
        self.steps.push(kind);
        let code = u32::from(code) << 24;
        self.post([low, high, code, 33 << 10 | u32::from(slot) << 24]);
        if !self.ring_stops {
            self.next_command();
        }
    }

    fn new_slot(&mut self, trick: Option<CommandTrick>) -> u8 {
        if let Some(CommandTrick::Slot(slot)) = trick {
            return slot;
        }
        let kind = self.running_index;
        let last = (self.configuration & 0xff) as u8;
        let slot = (1..=last).find(|slot| !self.slots.contains_key(slot));
        let slot = slot.expect("there are too many devices");
        self.slots.insert(
            slot,
            Slot {
                kind,
                way: Vec::new(),
                device: 0,
                tried: None,
                address: 0,
                is_addressed: false,
                is_hub: false,
                translator: None,
                context: 0,
                endpoints: BTreeMap::new(),
            },
        );
        slot
    }

    /// Does what a command says. Returns the code, or `None` if it hangs.
    fn carry_out(
        &mut self,
        [low, high, _, control]: [u32; 4],
        trick: Option<CommandTrick>,
    ) -> Option<u8> {
        let kind = bits(control, 10, 6);
        let slot = (control >> 24) as u8;
        let index = bits(control, 16, 5) as u8;
        let input = long(low, high);
        if kind == NOTHING {
            return Some(1);
        }
        if kind == TAKE_SLOT {
            let last = (self.configuration & 0xff) as usize;
            let is_full = self.slots.len() == last && !matches!(trick, Some(CommandTrick::Slot(_)));
            return Some(if is_full { 9 } else { 1 });
        }
        assert!(
            self.slots.contains_key(&slot),
            "the slot {slot} is not in use, for the command {kind}: {:?}",
            self.commands_done
        );
        Some(match kind {
            LEAVE_SLOT => {
                self.leave_slot(slot);
                1
            }
            SET_ADDRESS => return self.set_address(slot, input),
            ADD_ENDPOINT => self.add_endpoint(slot, input),
            CHANGE_DEVICE => self.change_device(slot, input),
            RESET_ENDPOINT => self.change_endpoint(slot, index, EndpointState::Halted),
            STOP_ENDPOINT => self.change_endpoint(slot, index, EndpointState::Running),
            _ => self.move_endpoint(slot, index, input),
        })
    }

    fn leave_slot(&mut self, slot: u8) {
        // Whoever forgets the device can never ask the hub again.
        let address = self.slots[&slot].address;
        if let Some(hub) = self.translator(slot) {
            let mut buffers = hub.hub.as_ref().unwrap().buffers.iter();
            assert!(
                buffers.all(|buffer| buffer >> 4 & 0x7f != u16::from(address)),
                "the hub still has a job of this device"
            );
        }
        // The address is free now, and the next device can get it.
        let tried = self.slots[&slot].tried;
        let is_meant = |device: &Device| Some(device.id) == tried && device.address == slot + 20;
        let is_deaf = !self.reaches_slow(is_meant);
        assert!(
            is_deaf || self.has_lying_hub,
            "the device of the slot {slot} still answers at its address"
        );
        self.slots.remove(&slot);
        self.disown(What::Context(slot));
        self.disown(What::Entry(slot));
        for index in 1..32 {
            self.disown(What::Job(slot, index));
            self.disown(What::Buffer(slot, index));
        }
    }

    /// Returns the way to the fast hub that talks to a slow device, and its port.
    fn translator_way(&mut self, way: &[u8]) -> Option<(Way, u8)> {
        if !matches!(self.device(way)?.speed, Speed::Low | Speed::Full) {
            return None;
        }
        for length in (1..way.len()).rev() {
            let hub = self.device(&way[..length])?;
            if hub.speed == Speed::High {
                return Some((way[..length].to_vec(), way[length]));
            }
        }
        None
    }

    /// Returns the fast hub before the device with this slot, if it works.
    fn translator(&mut self, slot: u8) -> Option<&mut Device> {
        let way = self.slots.get(&slot)?.translator.clone()?;
        let is_there = self.slots.values().any(|slot| {
            slot.way == way && slot.is_hub && self.is_reachable(&way, slot.device, slot.address)
        });
        let hub = self.device(&way)?;
        (is_there && hub.is_configured).then_some(hub)
    }

    /// Reads the contexts of a command. Checks that only those are used that `allowed` has, and
    /// that all reserved words are 0.
    fn read_input(&self, input: u64) -> (u32, Vec<[u32; 8]>) {
        let size = if self.build.has_large_contexts {
            64
        } else {
            32
        };
        let [dropped, added, rest @ ..] = self.load::<8>(input);
        assert_eq!(rest, [0; 6]);
        assert!(
            dropped == 0 || dropped == added & !1,
            "all of them come back"
        );
        let contexts = (1..33).map(|number| {
            let address = input + number * size;
            if size == 64 {
                assert_eq!(self.load::<8>(address + 32), [0; 8], "reserved");
            }
            let context = self.load::<8>(address);
            let is_added = added >> (number - 1) & 1 != 0;
            assert!(is_added || context == [0; 8], "it does not count");
            context
        });
        (added, contexts.collect())
    }

    /// Checks what the driver says about the device as a whole (section 6.2.2). `id` is its number
    /// if it has an address.
    fn check_slot(&mut self, way: &Way, id: Option<u64>, context: [u32; 8], last: u8) {
        let [first, second, third, fourth, rest @ ..] = context;
        assert_eq!(
            (fourth, rest),
            (0, [0; 4]),
            "that belongs to the controller"
        );
        let mut route = 0;
        for (port, place) in way[1..].iter().zip(0..) {
            route |= u32::from(*port) << (4 * place);
        }
        assert_eq!(bits(first, 0, 20), route, "the ports of the hubs");
        assert_eq!(bits(second, 16, 8), way[0].into(), "the port");
        assert_eq!(bits(first, 27, 5), last.into(), "the last endpoint");
        assert_eq!(bits(first, 24, 2), 0, "reserved, or several translators");
        assert_eq!(bits(second, 0, 16), 0);
        assert_eq!(bits(third, 18, 14), 0);
        let speeds = self.speeds();
        let mut is_there = false;
        self.each_reachable(&mut |other, device| {
            is_there |= other == way && id.is_none_or(|id| device.id == id);
        });
        if !is_there {
            // Another device can have taken its place. The command fails then.
            return;
        }
        if let Some(device) = self.device(way) {
            let speed = speeds[device.speed as usize];
            assert_eq!(bits(first, 20, 4), speed.into(), "the speed");
        }
        // The fast hub before a slow device.
        let translator = self.translator_way(way);
        let found = (bits(third, 0, 8) as u8, bits(third, 8, 8) as u8);
        match translator {
            Some((hub, port)) => {
                let slot = self.slots.iter().find(|(_, slot)| slot.way == hub);
                if let Some((slot, facts)) = slot {
                    assert!(facts.is_hub, "the controller does not know the hub");
                    assert_eq!(found, (*slot, port), "the hub before a slow device");
                }
            }
            None if self.device(way).is_some() => assert_eq!(found, (0, 0)),
            None => {}
        }
    }

    /// Finds out from the contexts of a new device where it is.
    fn way(context: [u32; 8]) -> Way {
        let mut way = vec![bits(context[1], 16, 8) as u8];
        let route = (0..5).map(|place| bits(context[0], 4 * place, 4) as u8);
        way.extend(route.take_while(|port| *port != 0));
        way
    }

    /// "Address Device" (section 4.6.5).
    fn set_address(&mut self, slot: u8, input: u64) -> Option<u8> {
        let (added, contexts) = self.read_input(input);
        assert_eq!(added, 0b11);
        let way = Self::way(contexts[0]);
        self.check_slot(&way, None, contexts[0], 1);
        assert_eq!(bits(contexts[0][0], 26, 1), 0, "it is no hub yet");
        assert!(!self.slots[&slot].is_addressed, "it has an address");
        let endpoint = Self::read_control(contexts[1]);
        assert!(endpoint.cycle, "a new ring begins with 1");
        let list = self.devices + 8 * u64::from(slot);
        let [low, high] = self.load(list);
        let context = long(low, high);
        let size = if self.build.has_large_contexts {
            64
        } else {
            32
        };
        assert_eq!(context % 64, 0);
        assert!(context % 4_096 + 32 * size <= 4_096, "it crosses a Page");
        let words = self.cells(context, 32 * size as usize);
        assert!(words.iter().all(|byte| byte.get() == 0), "old contents");

        // Which devices answer at the address 0?
        let root = way[0];
        let is_fast = self.is_fast(usize::from(root) - 1);
        let slot_type = if is_fast { 0 } else { self.build.slot_type };
        assert_eq!(self.slots[&slot].kind, slot_type, "the type of the slot");
        let mut new = Vec::new();
        self.each_reachable(&mut |way, device| {
            // At a port of USB 3, each packet goes only to this port.
            let is_same_bus = if self.is_fast(usize::from(root) - 1) {
                way[0] == root
            } else {
                !device.speed.is_usb3()
            };
            if device.address == 0 && is_same_bus {
                new.push((way.clone(), device.id));
            }
        });
        if new.len() > 1 && self.has_lying_hub {
            // Whoever believes such a hub cannot know it. Nobody understands two answers at once.
            return Some(4);
        }
        assert!(new.len() <= 1, "several devices answer: {new:?}");
        let Some((found, id)) = new.pop() else {
            // Nobody is there.
            return Some(4);
        };
        assert_eq!(found, way, "another device answers");
        let is_taken = self.reaches_slow(|device| device.address == slot + 20);
        assert!(!is_taken || self.has_lying_hub, "two devices, one address");
        self.slots.get_mut(&slot).unwrap().tried = Some(id);
        let device = self.device(&way).unwrap();
        let expected: &[u16] = match device.speed {
            Speed::Low => &[8],
            Speed::Full => &[8, 64],
            Speed::High => &[64],
            Speed::Super | Speed::SuperPlus => {
                let time = self.now - self.device(&way).unwrap().connected_at;
                assert!(time >= 100_000, "it has not stayed long enough");
                &[512]
            }
        };
        assert!(expected.contains(&endpoint.packet), "the first packets");
        let translator = self.translator_way(&way).map(|(hub, _)| hub);
        let entry = self.slots.get_mut(&slot).unwrap();
        entry.way = way.clone();
        entry.translator = translator;
        let address = slot + 20;
        let now = self.now;
        match self.device(&way).unwrap().set_address(address, now) {
            Answer::Bytes(_) => {}
            Answer::Stall => {
                self.fill_buffer(slot, 1);
                return Some(6);
            }
            Answer::Error(code) => {
                self.fill_buffer(slot, 1);
                return Some(code);
            }
            Answer::Never => return None,
        }
        self.own(What::Entry(slot), list, 8);
        self.own(What::Context(slot), context, 32 * size as usize);
        let entry = self.slots.get_mut(&slot).unwrap();
        entry.device = id;
        entry.address = address;
        entry.is_addressed = true;
        entry.context = context;
        entry.endpoints.insert(1, endpoint);
        let mut words = contexts[0];
        words[3] = 2 << 27 | u32::from(address);
        self.store_words(context, &words);
        self.show_endpoint(slot, 1, contexts[1]);
        Some(1)
    }

    /// Checks the context for endpoint 0 (section 6.2.3).
    fn read_control([first, second, low, high, fifth, rest @ ..]: [u32; 8]) -> Endpoint {
        assert_eq!((first, fifth, rest), (0, 8, [0; 3]));
        assert_eq!(
            second & 0xffff,
            3 << 1 | 4 << 3,
            "3 attempts, and the type 4"
        );
        assert_eq!(low & 0b1110, 0);
        Endpoint {
            state: EndpointState::Stopped,
            next: long(low & !0xf, high),
            cycle: low & 1 != 0,
            packet: (second >> 16) as u16,
            interval: 0,
            is_bulk: false,
            toggle: false,
            job: None,
        }
    }

    /// Writes how an endpoint is into its context, as the controller does.
    fn show_endpoint(&mut self, slot: u8, index: u8, mut words: [u32; 8]) {
        let slot = &self.slots[&slot];
        let endpoint = &slot.endpoints[&index];
        words[0] = words[0] & !0b111
            | match endpoint.state {
                EndpointState::Running => 1,
                EndpointState::Halted => 2,
                EndpointState::Stopped => 3,
            };
        [words[2], words[3]] = halves(endpoint.next | u64::from(endpoint.cycle));
        let size = if self.build.has_large_contexts {
            64
        } else {
            32
        };
        let address = slot.context + size * u64::from(index);
        self.store_words(address, &words);
    }

    /// The same for one that it knows already.
    fn show_again(&mut self, slot: u8, index: u8) {
        let size = if self.build.has_large_contexts {
            64
        } else {
            32
        };
        let words = self.load(self.slots[&slot].context + size * u64::from(index));
        self.show_endpoint(slot, index, words);
    }

    /// "Evaluate Context" (section 4.6.7).
    fn change_device(&mut self, slot: u8, input: u64) -> u8 {
        let (added, contexts) = self.read_input(input);
        assert_eq!(added, 0b10, "only endpoint 0 changes");
        let packet = Self::read_control(contexts[1]).packet;
        let slots = self.slots.get_mut(&slot).unwrap();
        assert!(slots.is_addressed);
        slots.endpoints.get_mut(&1).unwrap().packet = packet;
        self.show_again(slot, 1);
        1
    }

    /// "Configure Endpoint" (section 4.6.6).
    fn add_endpoint(&mut self, slot: u8, input: u64) -> u8 {
        let (added, contexts) = self.read_input(input);
        let is_known = self.load::<1>(input)[0] != 0;
        assert_eq!(added & 1, 1, "the device as a whole counts too");
        let has_endpoint = |index: &u8| added >> index & 1 != 0;
        let indexes: Vec<u8> = (2..32).filter(has_endpoint).collect();
        let index = indexes[0];
        assert_eq!(added & 2, 0, "endpoint 0 stays");
        assert!(self.slots[&slot].is_addressed);
        let is_stick = matches!(bits(contexts[usize::from(index)][1], 3, 3), 2 | 6);
        let count = if is_stick && !is_known { 2 } else { 1 };
        assert_eq!(indexes.len(), count, "how many endpoints");
        if is_known {
            // Section 4.6.8: this is the way to count from 0 on without an error.
            let old = self.slots[&slot].endpoints[&index].state;
            assert_eq!(old, EndpointState::Stopped, "the endpoint still works");
        } else {
            assert_eq!(self.slots[&slot].endpoints.len(), 1, "it has one already");
        }
        let way = self.slots[&slot].way.clone();
        let id = self.slots[&slot].device;
        let others = self.slots[&slot].endpoints.keys();
        let last = *others.chain(&indexes).max().unwrap();
        self.check_slot(&way, Some(id), contexts[0], last);
        if is_stick {
            self.add_pair(slot, &indexes, &contexts, is_known);
            return 1;
        }
        let [first, second, low, high, fifth, rest @ ..] = contexts[usize::from(index)];
        assert_eq!((first & !(0xff << 16), rest), (0, [0; 3]));
        assert_eq!(second & 0xff, 3 << 1 | 7 << 3, "3 attempts, and the type 7");
        let mut endpoint = Endpoint {
            state: EndpointState::Running,
            next: long(low & !0xf, high),
            cycle: low & 1 != 0,
            packet: (second >> 16) as u16,
            interval: 125 << bits(first, 16, 8),
            is_bulk: false,
            toggle: false,
            job: None,
        };
        assert!(is_known || endpoint.cycle, "a new ring begins with 1");
        let id = self.slots[&slot].device;
        let is_hub = bits(contexts[0][0], 26, 1) != 0;
        let has_lying_hub = self.has_lying_hub;
        if let Some(device) = self.device(&way)
            && device.id == id
            && !device.is_vague
        {
            let (number, size, interval) = device.endpoint;
            let interval = u64::from(interval);
            let burst = u32::from(size >> 11);
            let packet = u32::from(size & 0x7ff);
            assert_eq!(index, 2 * number + 1, "the endpoint");
            assert_eq!(second >> 16, packet, "its packets");
            assert_eq!(bits(second, 8, 8), burst);
            assert_eq!(fifth >> 16, packet * (burst + 1), "how much at most");
            let time = match device.speed {
                Speed::High => 125 << (interval - 1),
                _ => 1_000 * interval,
            };
            assert!(endpoint.interval <= time, "it asks too seldom");
            assert!(2 * endpoint.interval > time, "it asks too often");
            assert_eq!(is_hub, device.hub.is_some());
            assert!(device.stick.is_none());
            if let Some(hub) = &device.hub
                && !has_lying_hub
            {
                assert_eq!(bits(contexts[0][1], 24, 8), hub.ports.len() as u32);
                let is_fast = device.speed == Speed::High;
                let time = if is_fast { hub.think_time } else { 0 };
                assert_eq!(bits(contexts[0][2], 16, 2), time.into());
            }
        }
        assert_ne!(fifth & 0xffff, 0);
        // Whatever is written as long as it has nothing to do.
        endpoint.state = EndpointState::Running;
        let entry = self.slots.get_mut(&slot).unwrap();
        entry.is_hub = is_hub;
        entry.endpoints.insert(index, endpoint);
        let context = entry.context;
        let mut words = contexts[0];
        words[3] = 3 << 27 | u32::from(entry.address);
        self.store_words(context, &words);
        self.show_endpoint(slot, index, contexts[usize::from(index)]);
        1
    }

    /// The same for the endpoints of a stick.
    fn add_pair(&mut self, slot: u8, indexes: &[u8], contexts: &[[u32; 8]], is_known: bool) {
        for index in indexes {
            let words = contexts[usize::from(*index)];
            let [first, second, low, high, fifth, rest @ ..] = words;
            assert_eq!((first, rest), (0, [0; 3]));
            let kind = if index % 2 == 0 { 2 } else { 6 };
            assert_eq!(
                second & 0xff,
                3 << 1 | kind << 3,
                "3 attempts, and the type"
            );
            assert_eq!(fifth >> 16, 0, "only for others");
            assert_ne!(fifth, 0);
            let endpoint = Endpoint {
                state: EndpointState::Running,
                next: long(low & !0xf, high),
                cycle: low & 1 != 0,
                packet: (second >> 16) as u16,
                interval: 0,
                is_bulk: true,
                toggle: false,
                job: None,
            };
            assert!(is_known || endpoint.cycle, "a new ring begins with 1");
            let (way, id) = (self.slots[&slot].way.clone(), self.slots[&slot].device);
            if let Some(device) = self.device(&way)
                && device.id == id
                && let Some(stick) = &device.stick
                && !device.is_vague
            {
                let [from, to] = stick.endpoints;
                let expected = if index % 2 == 0 { 2 * to } else { 2 * from + 1 };
                assert_eq!(*index, expected, "the endpoint");
                assert_eq!(endpoint.packet, stick.packet, "its packets");
                assert_eq!(bits(second, 8, 8), stick.burst.into());
            }
            let entry = self.slots.get_mut(&slot).unwrap();
            entry.endpoints.insert(*index, endpoint);
            self.show_endpoint(slot, *index, words);
        }
        let entry = &self.slots[&slot];
        let mut words = contexts[0];
        words[3] = 3 << 27 | u32::from(entry.address);
        self.store_words(entry.context, &words);
    }

    /// Returns whether the controller can still use the RAM for the data of this server. Every job of
    /// a stick has some of that, or of the other one if there are two.
    pub fn uses_data(&self, service: Service, has_disks: bool) -> bool {
        let endpoints = self.slots.values().flat_map(|slot| slot.endpoints.values());
        let jobs = endpoints
            .filter(|endpoint| endpoint.is_bulk)
            .filter_map(|endpoint| endpoint.job.as_ref());
        let entries = jobs.flat_map(|job| &job.entries);
        let owners = entries.map(|(_, [low, high, ..])| {
            // The list of devices is the first Page of the driver, and the pieces follow each other.
            match (long(*low, *high) - self.devices) / 4_096 {
                24..40 => Service::Devices,
                40..56 if has_disks => Service::Disks,
                page => panic!("the Page {page} is not for data"),
            }
        });
        // Each of them has to be checked.
        { owners }.filter(|owner| *owner == service).count() != 0
    }

    /// "Reset Endpoint" and "Stop Endpoint" (sections 4.6.8 and 4.6.9), which need another state.
    fn change_endpoint(&mut self, slot: u8, index: u8, needed: EndpointState) -> u8 {
        let entry = self.slots.get_mut(&slot).unwrap();
        let endpoint = entry.endpoints.get_mut(&index).unwrap();
        if endpoint.state != needed {
            return 19;
        }
        endpoint.state = EndpointState::Stopped;
        if needed == EndpointState::Halted {
            endpoint.toggle = false;
        }
        let job = endpoint.job.take();
        let is_bulk = endpoint.is_bulk;
        self.show_again(slot, index);
        if let Some(job) = job {
            self.disown(What::Job(slot, index));
            self.disown(What::Buffer(slot, index));
            if (index == 1 || is_bulk) && needed == EndpointState::Running {
                self.fill_buffer(slot, index);
            }
            if self.build.tells_of_stops {
                let (address, [_, _, length, _]) = job.entries[0];
                let left = if is_bulk { length - job.moved } else { 0 };
                if self.build.has_vague_stops {
                    // Table 6-90: "Stopped - Length Invalid".
                    self.tell_of_job(slot, index, address, 27, length / 2);
                } else {
                    self.tell_of_job(slot, index, address, 26, left);
                }
            }
        }
        1
    }

    /// "Set TR Dequeue Pointer" (section 4.6.10).
    fn move_endpoint(&mut self, slot: u8, index: u8, position: u64) -> u8 {
        let entry = self.slots.get_mut(&slot).unwrap();
        let endpoint = entry.endpoints.get_mut(&index).unwrap();
        if endpoint.state != EndpointState::Stopped {
            return 19;
        }
        assert!(endpoint.job.is_none());
        endpoint.next = position & !0xf;
        endpoint.cycle = position & 1 != 0;
        self.show_again(slot, index);
        1
    }

    // --- Jobs ---

    /// Begins with the next job of an endpoint, which has one.
    fn next_job(&mut self, slot: u8, index: u8) {
        let number = self.number();
        let endpoint = &self.slots[&slot].endpoints[&index];
        let (mut next, mut cycle) = (endpoint.next, endpoint.cycle);
        let mut entries = Vec::new();
        while let Some(entry) = self.fetch(&mut next, &mut cycle) {
            entries.push(entry);
        }
        assert!(!entries.is_empty(), "there is no job");
        let time = if index == 1 {
            self.check_request(&entries);
            self.request_time
        } else {
            assert_eq!(entries.len(), 1, "one report at a time");
            assert_eq!(entries[0].1[3] & !1, 1 << 10 | 1 << 5 | 1 << 2);
            if endpoint.is_bulk {
                self.data_entries.extend(&entries);
                self.data_time
            } else {
                endpoint.interval
            }
        };
        let address = self.slots[&slot].address;
        if let Some(hub) = self.translator(slot) {
            let buffers = &hub.hub.as_ref().unwrap().buffers;
            assert!(
                !buffers.contains(&buffer(address, index)),
                "the hub is not ready"
            );
        }
        for (address, _) in &entries {
            self.own(What::Job(slot, index), *address, 16);
        }
        let buffer = if index == 1 {
            entries.get(1)
        } else {
            entries.first()
        };
        if let Some((_, [low, high, length, _])) = buffer
            && *length != 0
        {
            let (start, length) = (long(*low, *high), *length);
            assert_eq!(length >> 17, 0, "this is the only entry with data");
            assert!(start % 0x1_0000 + u64::from(length) <= 0x1_0000);
            self.own(What::Buffer(slot, index), start, length as usize);
        }
        let endpoint = self.slots.get_mut(&slot).unwrap();
        let endpoint = endpoint.endpoints.get_mut(&index).unwrap();
        (endpoint.next, endpoint.cycle) = (next, cycle);
        endpoint.job = Some(Job {
            number,
            moved: 0,
            entries,
        });
        self.later(time, Action::Job(slot, index, number));
    }

    /// Checks the entries of a request (sections 4.11.2.2 and 6.4.1.2).
    fn check_request(&self, entries: &[(u64, [u32; 4])]) {
        let words: Vec<_> = entries.iter().map(|(_, words)| *words).collect();
        let [first, high, size, control] = words[0];
        assert_eq!(size, 8);
        let length = high >> 16;
        let has_data = length != 0;
        let kind = if has_data { 3 << 16 } else { 0 };
        assert_eq!(control & !1, 2 << 10 | 1 << 6 | kind, "the first entry");
        if has_data {
            assert_ne!(first & 0x80, 0, "the data comes from the device");
            assert_eq!(words.len(), 3);
            assert_eq!(words[1][2], length);
            assert_eq!(words[1][3] & !1, 3 << 10 | 1 << 16 | 1 << 2);
        } else {
            assert_eq!(words.len(), 2);
        }
        let back = if has_data { 0 } else { 1 << 16 };
        let [a, b, c, control] = *words.last().unwrap();
        assert_eq!((a, b, c), (0, 0, 0));
        assert_eq!(control & !1, 4 << 10 | 1 << 5 | back, "the last entry");
    }

    /// Notes that a fast hub keeps what it has of a job of a slow device.
    fn fill_buffer(&mut self, slot: u8, index: u8) {
        let address = self.slots[&slot].address;
        if let Some(hub) = self.translator(slot) {
            let buffers = &mut hub.hub.as_mut().unwrap().buffers;
            buffers.insert(buffer(address, index));
        }
    }

    /// Moves some packets of a stick.
    fn move_packets(&mut self, slot: u8, index: u8) {
        /// How many at once.
        const COUNT: usize = 16;
        let entry = &self.slots[&slot];
        let (way, id, address) = (entry.way.clone(), entry.device, entry.address);
        let is_there = self.is_reachable(&way, id, address);
        for _ in 0..COUNT {
            let endpoint = &self.slots[&slot].endpoints[&index];
            let (toggle, packet) = (endpoint.toggle, u32::from(endpoint.packet));
            let job = endpoint.job.clone().unwrap();
            let (entry, [low, high, length, _]) = job.entries[0];
            let place = long(low, high) + u64::from(job.moved);
            let left = length - job.moved;
            let size = left.min(packet);
            let is_towards = index % 2 == 1;
            let answer = if !is_there {
                Packet::Error(4)
            } else if is_towards {
                self.device(&way).unwrap().as_stick().send()
            } else {
                let cells = self.cells(place, size as usize);
                let bytes: Vec<u8> = cells.iter().map(Cell::get).collect();
                self.device(&way).unwrap().as_stick().take(&bytes, toggle)
            };
            let halt = match &answer {
                Packet::Nothing => break,
                Packet::Stall => Some(6),
                Packet::Error(code) => Some(*code),
                Packet::Bytes(bytes, _) if bytes.len() > size as usize => Some(3),
                Packet::Bytes(..) => None,
            };
            if let Some(code) = halt {
                if code != 3 {
                    self.fill_buffer(slot, index);
                }
                self.halt_with(slot, index, entry, code, left);
                return;
            }
            let Packet::Bytes(bytes, sent) = answer else {
                panic!("all others are over");
            };
            if is_towards && sent != toggle {
                // The controller takes it for the last one again, and drops it.
                self.lost_reports += 1;
                continue;
            }
            let size = if is_towards { bytes.len() as u32 } else { size };
            if is_towards {
                self.store(place, &bytes);
            }
            let slots = self.slots.get_mut(&slot).unwrap();
            let endpoint = slots.endpoints.get_mut(&index).unwrap();
            endpoint.toggle = !toggle;
            endpoint.job.as_mut().unwrap().moved += size;
            if size == left || size < packet {
                self.end_job(slot, index);
                let code = if size == left { 1 } else { 13 };
                self.tell_of_job(slot, index, entry, code, left - size);
                return;
            }
        }
        let endpoint = &self.slots[&slot].endpoints[&index];
        let number = endpoint.job.as_ref().unwrap().number;
        self.later(self.data_time, Action::Job(slot, index, number));
    }

    /// Goes on with the job of an endpoint.
    fn go_on(&mut self, slot: u8, index: u8) {
        if self.slots[&slot].endpoints[&index].is_bulk {
            self.move_packets(slot, index);
            return;
        }
        let now = self.now;
        let entry = &self.slots[&slot];
        let (way, id, address) = (entry.way.clone(), entry.device, entry.address);
        let endpoint = &entry.endpoints[&index];
        let (packet, interval) = (endpoint.packet, endpoint.interval);
        let job = endpoint.job.clone().unwrap();
        let is_there = self.is_reachable(&way, id, address);
        let words = job.entries[0].1;
        if index == 1 {
            let [first, second, ..] = words;
            let [a, b, c, d] = first.to_le_bytes();
            let [e, f, g, h] = second.to_le_bytes();
            let request = [a, b, c, d, e, f, g, h];
            let answer = if is_there {
                self.requests.push((way.clone(), request));
                self.steps.push(REQUEST + u32::from(request[1]));
                let device = self.device(&way).unwrap();
                let length = u16::from_le_bytes([g, h]);
                assert!(
                    device.is_vague || packet == device.control_packet() || length <= 8,
                    "the packets have the wrong length"
                );
                device.ask(request, now)
            } else {
                Answer::Error(4)
            };
            self.answer(slot, &job, answer);
            return;
        }
        let answer = if is_there {
            self.device(&way).unwrap().report(now)
        } else {
            Some(Answer::Error(4))
        };
        let (address, [low, high, length, _]) = job.entries[0];
        match answer {
            None | Some(Answer::Never) => {
                self.later(interval, Action::Job(slot, index, job.number));
            }
            // The controller takes it for the last one again, and drops it (section 8.6.4 of USB
            // 2.0).
            Some(Answer::Bytes(_)) if self.is_repeated(slot, index, &way) => {
                self.lost_reports += 1;
                self.later(interval, Action::Job(slot, index, job.number));
            }
            Some(Answer::Bytes(bytes)) if bytes.len() <= length as usize => {
                self.store(long(low, high), &bytes);
                let left = length - bytes.len() as u32;
                let code = if left == 0 { 1 } else { 13 };
                self.end_job(slot, index);
                let resets = self.device(&way).unwrap().resets;
                self.reports.push((way, (id, resets), bytes));
                self.tell_of_job(slot, index, address, code, left);
            }
            // "Babble": more bytes than there is room for.
            Some(Answer::Bytes(_)) => self.halt(slot, index, address, 3),
            Some(Answer::Stall) => self.halt(slot, index, address, 6),
            Some(Answer::Error(code)) => self.halt(slot, index, address, code),
        }
    }

    /// Counts a packet of an endpoint for reports on both sides, and returns whether the bits of
    /// the two did not agree.
    fn is_repeated(&mut self, slot: u8, index: u8, way: &[u8]) -> bool {
        let device = self.device(way).unwrap();
        let sent = device.toggle;
        device.toggle = !sent;
        let slot = self.slots.get_mut(&slot).unwrap();
        let endpoint = slot.endpoints.get_mut(&index).unwrap();
        let is_new = endpoint.toggle == sent;
        endpoint.toggle ^= is_new;
        !is_new
    }

    /// Ends a request.
    fn answer(&mut self, slot: u8, job: &Job, answer: Answer) {
        let entries = &job.entries;
        let (last, _) = *entries.last().unwrap();
        // An error comes with the data, if there is any.
        let (second, [low, high, length, _]) = entries[1];
        match answer {
            Answer::Bytes(bytes) => {
                if entries.len() == 3 {
                    self.store(long(low, high), &bytes);
                    let left = length - bytes.len() as u32;
                    if left != 0 {
                        // The request goes on, and the driver hears of this first.
                        self.tell_of_job(slot, 1, second, 13, left);
                        self.later(1_500, Action::LastEntry(slot, job.number));
                        return;
                    }
                }
                self.end_job(slot, 1);
                self.tell_of_job(slot, 1, last, 1, 0);
            }
            Answer::Stall => {
                self.fill_buffer(slot, 1);
                self.halt(slot, 1, second, 6);
            }
            Answer::Error(code) => {
                self.fill_buffer(slot, 1);
                self.halt(slot, 1, second, code);
            }
            // It stays until somebody stops it.
            Answer::Never => {}
        }
    }

    fn end_job(&mut self, slot: u8, index: u8) {
        self.check();
        self.disown(What::Job(slot, index));
        self.disown(What::Buffer(slot, index));
        let slot = self.slots.get_mut(&slot).unwrap();
        slot.endpoints.get_mut(&index).unwrap().job = None;
    }

    /// Stops an endpoint after an error (section 4.10.2.1).
    fn halt(&mut self, slot: u8, index: u8, address: u64, code: u8) {
        self.halt_with(slot, index, address, code, 8);
    }

    /// The same, with how many bytes are missing.
    fn halt_with(&mut self, slot: u8, index: u8, address: u64, code: u8, left: u32) {
        self.end_job(slot, index);
        let entry = self.slots.get_mut(&slot).unwrap();
        if !self.has_soft_errors {
            entry.endpoints.get_mut(&index).unwrap().state = EndpointState::Halted;
        }
        self.show_again(slot, index);
        self.tell_of_job(slot, index, address, code, left);
    }

    fn tell_of_job(&mut self, slot: u8, index: u8, address: u64, code: u8, left: u32) {
        let [low, high] = halves(address);
        let control = 32 << 10 | u32::from(index) << 16 | u32::from(slot) << 24;
        let event = [low, high, u32::from(code) << 24 | left, control];
        if self.slots[&slot].endpoints[&index].is_bulk {
            self.data_events.push(event);
        }
        self.post(event);
    }

    /// Returns how many devices the controller knows.
    pub fn count_slots(&self) -> usize {
        self.slots.len()
    }

    /// Returns the slot of the device at this way.
    pub fn slot(&self, way: &[u8]) -> Option<u8> {
        let mut slots = self.slots.iter();
        let found = slots.find(|(_, slot)| slot.is_addressed && slot.way == way);
        found.map(|(number, _)| *number)
    }

    /// Returns the address of the entry of the job that this endpoint has.
    pub fn job(&self, slot: u8, index: u8) -> Option<u64> {
        let endpoint = self.slots.get(&slot)?.endpoints.get(&index)?;
        Some(endpoint.job.as_ref()?.entries.last()?.0)
    }
}

/// Returns the settings of the PCI device, with its two capabilities for messages.
fn settings(build: &Build) -> Vec<u8> {
    let mut settings = vec![0; 256];
    let mut put = |place: usize, value: u32| {
        settings[place..place + 4].copy_from_slice(&value.to_le_bytes());
    };
    put(0x00, build.names);
    put(0x04, 1 << 20 | 0b10);
    put(0x08, 0x0c03_3000);
    let [low, high] = halves(REGISTERS);
    put(0x10, low | 0b100);
    put(0x14, high);
    // The lowest two bits mean nothing.
    put(0x34, 0x51);
    let table = u32::from(if build.has_table { 0x11_u8 } else { 0x01 });
    let message = u32::from(if build.has_message { 0x05_u8 } else { 0x01 });
    put(0x50, message | 0x70 << 8);
    put(0x70, table | 0x90 << 8 | 7 << 16);
    put(0x74, MESSAGES as u32);
    put(0x90, 0x10);
    settings
}
