//! Devices on paper: keyboards, hubs, and others, as chapters 9 and 11 of USB 2.0 and HID 1.11
//! describe them. They can refuse, lie, and say nothing.
//!
//! **They are stricter than real ones.** A request that makes no sense, comes too early, or comes
//! in the wrong state fails the test.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// The ports on the way to a device: that of the controller, and those of the hubs.
pub type Way = Vec<u8>;

/// How fast a device is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Low,
    Full,
    High,
    /// 5 Gbit/s, and one that the controller does not list.
    Super,
    SuperPlus,
}

impl Speed {
    /// Returns whether it needs a port of USB 3.
    pub fn is_usb3(self) -> bool {
        matches!(self, Self::Super | Self::SuperPlus)
    }
}

/// How a port of USB 3 trains its connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Training {
    /// It ends in "compliance mode", and there is no event.
    Compliance,
    /// It ends in "inactive".
    Inactive,
    /// The device is connected, but the port is off.
    Half,
    /// It takes 300 ms.
    Slow,
}

/// What a device does with a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// It does it, and sends these bytes.
    Bytes(Vec<u8>),
    /// It refuses ("stall").
    Stall,
    /// The controller reports this code.
    Error(u8),
    /// It says nothing.
    Never,
}

/// How a device misbehaves at one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trick {
    /// It refuses.
    Stall,
    /// The controller reports this code.
    Error(u8),
    /// It takes its address, but the answer is lost on the way.
    Lost,
    /// It says nothing.
    Never,
    /// It sends these bytes, as many as it was asked for.
    Lie(Vec<u8>),
}

/// How the reset of a port goes wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortTrick {
    /// It never ends.
    Never,
    /// The port is off after it.
    Off,
    /// The device has a speed that nobody knows.
    Speed,
}

/// A device.
#[derive(Clone, Debug)]
pub struct Device {
    /// Different for each one.
    pub id: u64,
    pub speed: Speed,
    /// How long its packets at endpoint 0 are.
    pub packet: u8,
    pub description: Vec<u8>,
    pub configuration: Vec<u8>,
    /// Its further configurations. It refuses those that it counts, but that are not here.
    pub more: Vec<Vec<u8>>,
    /// Its endpoint for reports: the number, the length of its packets, and the interval.
    pub endpoint: (u8, u16, u8),
    /// The number of the interface that is a keyboard.
    pub interface: Option<u8>,
    pub hub: Option<Hub>,
    pub stick: Option<Stick>,
    /// What it does at the request with this number, counted from 0 since it has got power.
    pub tricks: BTreeMap<usize, Trick>,
    /// What it does at all others.
    pub always: Option<Trick>,
    /// The next resets of its port.
    pub port_tricks: VecDeque<PortTrick>,
    /// How the next trainings go wrong at a port of USB 3.
    pub trainings: VecDeque<Training>,
    /// What the controller reports instead of the next reports. `None` is no error.
    pub errors: VecDeque<Option<u8>>,
    /// Its descriptions do not fit to the rest here. So the driver can ask for strange things.
    pub is_vague: bool,
    /// A trick has kept the driver from reading one of its further configurations.
    pub is_misread: bool,
    /// Since when it is there.
    pub plugged_at: u64,
    /// Since when a port of USB 3 says that it is there.
    pub connected_at: u64,
    /// How many requests it has got.
    pub asked: usize,
    /// How often it was reset.
    pub resets: usize,
    pub address: u8,
    pub is_configured: bool,
    /// Whether it uses the "boot" protocol.
    pub is_simple: bool,
    /// The endpoint for reports refuses until it hears that the halt is over.
    pub is_halted: bool,
    /// The bit of the next packet of the endpoint for reports (section 8.6 of USB 2.0).
    pub toggle: bool,
    /// Before this time, nobody may ask it for anything.
    pub ready_at: u64,
    /// Reports that nobody has asked for yet.
    pub reports: VecDeque<Vec<u8>>,
}

/// What a stick has more than others. The first of two is always for what it sends.
#[derive(Clone, Debug)]
pub struct Stick {
    /// The numbers of its two endpoints.
    pub endpoints: [u8; 2],
    /// How many bytes a packet has, and how many more packets can follow at once.
    pub packet: u16,
    pub burst: u8,
    /// The bits of the next packets.
    pub toggles: [bool; 2],
    pub is_halted: [bool; 2],
    pub is_silent: [bool; 2],
    /// What it sends, one after the other. Each of them ends with a packet that is not full, or
    /// where its bytes end.
    pub replies: VecDeque<Vec<u8>>,
    /// Whether it always has something to send.
    pub is_endless: bool,
    /// What it has got.
    pub received: Vec<u8>,
    /// What goes wrong next at each endpoint, after so many packets.
    pub faults: [VecDeque<(usize, Trick)>; 2],
    /// How often it was asked to reset the part for commands.
    pub command_resets: usize,
    /// How many packets it has dropped, because it took them for repetitions.
    pub lost: usize,
}

/// What a stick does with a packet.
pub enum Packet {
    /// It sends these bytes with this bit, or it has taken what has come.
    Bytes(Vec<u8>, bool),
    Stall,
    Error(u8),
    /// It is not ready.
    Nothing,
}

impl Stick {
    /// Returns what goes wrong with this packet.
    fn fault(&mut self, side: usize) -> Option<Packet> {
        if self.is_halted[side] {
            return Some(Packet::Stall);
        }
        if self.is_silent[side] {
            return Some(Packet::Nothing);
        }
        let (count, _) = self.faults[side].front_mut()?;
        if let Some(rest) = count.checked_sub(1) {
            *count = rest;
            return None;
        }
        match self.faults[side].pop_front()?.1 {
            Trick::Stall => {
                self.is_halted[side] = true;
                Some(Packet::Stall)
            }
            Trick::Lost => Some(Packet::Error(4)),
            Trick::Error(code) => {
                // The packet has come, and the answer to it is lost. So the two sides do not agree
                // any more (section 8.6.4 of USB 2.0).
                self.toggles[side] ^= true;
                Some(Packet::Error(code))
            }
            Trick::Never => {
                self.is_silent[side] = true;
                Some(Packet::Nothing)
            }
            Trick::Lie(_) => None,
        }
    }

    /// Sends the next packet.
    pub fn send(&mut self) -> Packet {
        if self.replies.is_empty() && self.is_endless {
            self.replies.push_back(vec![7; 65_536]);
        }
        if self.replies.is_empty() && !self.is_halted[0] {
            return Packet::Nothing;
        }
        if let Some(fault) = self.fault(0) {
            return fault;
        }
        let reply = &mut self.replies[0];
        let count = reply.len().min(self.packet.into());
        let bytes: Vec<u8> = reply.drain(..count).collect();
        if reply.is_empty() {
            self.replies.pop_front();
        }
        let toggle = self.toggles[0];
        self.toggles[0] = !toggle;
        Packet::Bytes(bytes, toggle)
    }

    /// Takes a packet with this bit.
    pub fn take(&mut self, bytes: &[u8], toggle: bool) -> Packet {
        if let Some(fault) = self.fault(1) {
            return fault;
        }
        if self.toggles[1] == toggle {
            self.toggles[1] = !toggle;
            self.received.extend(bytes);
        } else {
            self.lost += 1;
        }
        Packet::Bytes(Vec::new(), toggle)
    }

    /// Ends the halt of an endpoint, or of both.
    fn clear(&mut self, side: usize) {
        self.toggles[side] = false;
        self.is_halted[side] = false;
        self.is_silent[side] = false;
    }
}

/// What a hub has more than others.
#[derive(Clone, Debug)]
pub struct Hub {
    pub ports: Vec<Port>,
    /// How long its ports need for their power, in microseconds.
    pub power_time: u64,
    pub think_time: u8,
    /// The status and the changes of the hub itself.
    pub status: u16,
    pub changes: u16,
    /// Endpoints of slow devices whose last job has failed, as [`buffer`] writes them. The hub
    /// keeps what it has of them until it is told to forget it.
    pub buffers: BTreeSet<u16>,
    /// Whether it has given a wrong answer, perhaps about how many ports it has.
    pub has_lied: bool,
}

/// A port of a hub.
#[derive(Clone, Debug, Default)]
pub struct Port {
    pub device: Option<Box<Device>>,
    /// This one comes right before the hub hears that the driver knows of the last change.
    pub early: Option<Box<Device>>,
    /// Since when it has power.
    pub powered_at: Option<u64>,
    /// Whether the hub has noticed the device.
    pub is_connected: bool,
    pub is_enabled: bool,
    /// When its reset is over.
    pub reset_ends: Option<u64>,
    /// How the reset goes wrong.
    trick: Option<PortTrick>,
    pub changes: u16,
}

/// How long a hub resets a port, in microseconds.
const HUB_RESET: u64 = 15_000;
/// What a device has at least after a reset, and after it has got an address (sections 7.1.7.5 and
/// 9.2.6.3).
const REST_AFTER_RESET: u64 = 10_000;
const REST_AFTER_ADDRESS: u64 = 2_000;

/// Names an endpoint of a slow device, as `CLEAR_TT_BUFFER` does (section 11.24.2.3). `index` is its
/// number for the controller.
pub fn buffer(address: u8, index: u8) -> u16 {
    let device = u16::from(address) << 4;
    if index == 1 {
        device
    } else {
        device | u16::from(index / 2) | 2 << 11 | u16::from(index % 2) << 15
    }
}

/// Returns the description of a device.
pub fn describe(class: u8, packet: u8, maker: u16, model: u16) -> Vec<u8> {
    let [a, b] = maker.to_le_bytes();
    let [c, d] = model.to_le_bytes();
    vec![
        18, 1, 0, 2, class, 0, 0, packet, a, b, c, d, 0, 1, 1, 2, 0, 1,
    ]
}

/// Returns a configuration with these pieces.
pub fn configure(pieces: &[&[u8]]) -> Vec<u8> {
    let rest = pieces.concat();
    let [low, high] = u16::try_from(9 + rest.len()).unwrap().to_le_bytes();
    [&[9, 2, low, high, 1, 1, 0, 0xa0, 49][..], &rest].concat()
}

/// How long a device must be there before the reset of its port (TATTDB in section 7.1.7.3).
const STAY: u64 = 100_000;
/// Nobody can notice an exchange that happens between the look at a port and its reset.
const TOO_LATE: u64 = 4_000;

impl Device {
    /// Checks that its port may be reset now.
    pub fn check_stay(&self, now: u64) {
        let time = now - self.plugged_at;
        let is_too_early = (TOO_LATE..STAY).contains(&time);
        assert!(!is_too_early, "a reset after {time} us");
    }

    fn new(speed: Speed, packet: u8, description: Vec<u8>, configuration: Vec<u8>) -> Self {
        Self {
            id: 0,
            plugged_at: 0,
            connected_at: 0,
            speed,
            packet,
            description,
            configuration,
            more: Vec::new(),
            endpoint: (0, 0, 0),
            interface: None,
            hub: None,
            stick: None,
            tricks: BTreeMap::new(),
            always: None,
            port_tricks: VecDeque::new(),
            trainings: VecDeque::new(),
            errors: VecDeque::new(),
            is_vague: false,
            is_misread: false,
            asked: 0,
            resets: 0,
            address: 0,
            is_configured: false,
            is_simple: false,
            is_halted: false,
            toggle: false,
            ready_at: 0,
            reports: VecDeque::new(),
        }
    }

    /// A slow keyboard, as most are.
    pub fn keyboard() -> Self {
        Self::keyboard_with(Speed::Low, 8, 8, 10)
    }

    /// A keyboard with this speed, these packets at endpoint 0 and for reports, and this interval.
    pub fn keyboard_with(speed: Speed, packet: u8, size: u16, interval: u8) -> Self {
        let [low, high] = size.to_le_bytes();
        let configuration = configure(&[
            &[9, 4, 0, 0, 1, 3, 1, 1, 0],
            &[9, 0x21, 0x10, 1, 0, 1, 0x22, 65, 0],
            &[7, 5, 0x81, 3, low, high, interval],
        ]);
        Self {
            endpoint: (1, size, interval),
            interface: Some(0),
            ..Self::new(
                speed,
                packet,
                describe(0, packet, 0x046d, 0xc31c),
                configuration,
            )
        }
    }

    /// A stick, as most were for USB 2.
    pub fn stick() -> Self {
        Self::stick_with(Speed::High, [1, 2], 0)
    }

    /// A stick with this speed, these two endpoints, and so many more packets at once.
    pub fn stick_with(speed: Speed, endpoints: [u8; 2], burst: u8) -> Self {
        let (control, packet) = match speed {
            Speed::Low => panic!("there is none"),
            Speed::Full => (64, 64),
            Speed::High => (64, 512),
            Speed::Super | Speed::SuperPlus => (9, 1_024),
        };
        let [low, high] = u16::to_le_bytes(packet);
        let [from, to] = endpoints;
        let [first, second] = [
            [7, 5, 0x80 | from, 2, low, high, 0],
            [7, 5, to, 2, low, high, 0],
        ];
        let addition = [6, 0x30, burst, 0, 0, 0];
        let addition = if speed.is_usb3() { &addition[..] } else { &[] };
        let configuration = configure(&[
            &[9, 4, 0, 0, 2, 8, 6, 0x50, 0],
            &first,
            addition,
            &second,
            addition,
        ]);
        let stick = Stick {
            endpoints,
            packet,
            burst,
            toggles: [false; 2],
            is_halted: [false; 2],
            is_silent: [false; 2],
            replies: VecDeque::new(),
            is_endless: false,
            received: Vec::new(),
            faults: [VecDeque::new(), VecDeque::new()],
            command_resets: 0,
            lost: 0,
        };
        Self {
            stick: Some(stick),
            ..Self::new(
                speed,
                control,
                describe(0, control, 0x0781, 0x5567),
                configuration,
            )
        }
    }

    /// A printer, which Hyle cannot use.
    pub fn printer() -> Self {
        let configuration = configure(&[&[9, 4, 0, 0, 1, 7, 1, 1, 0], &[7, 5, 0x02, 2, 0, 2, 0]]);
        Self::new(
            Speed::High,
            64,
            describe(0, 64, 0x04f9, 0x0027),
            configuration,
        )
    }

    /// Returns the stick, which this device is.
    pub fn as_stick(&mut self) -> &mut Stick {
        self.stick.as_mut().unwrap()
    }

    /// A keyboard with a part for storage, such as one with a reader for cards.
    pub fn keyboard_with_storage(names: [u8; 3]) -> Self {
        let mut device = Self::keyboard_with(Speed::Full, 64, 8, 10);
        let [class, subclass, protocol] = names;
        device
            .configuration
            .extend([9, 4, 1, 0, 2, class, subclass, protocol, 0]);
        device.configuration.extend([7, 5, 0x82, 2, 64, 0, 0]);
        device.configuration.extend([7, 5, 0x02, 2, 64, 0, 0]);
        device.count_configuration();
        device
    }

    /// Storage that speaks only the newer language ("UAS").
    pub fn new_storage() -> Self {
        let mut device = Self::printer();
        device.configuration[9 + 5..9 + 8].copy_from_slice(&[8, 6, 0x62]);
        device
    }

    /// Writes into the configuration how long it is.
    pub fn count_configuration(&mut self) {
        let size = u16::try_from(self.configuration.len()).unwrap();
        self.configuration[2..4].copy_from_slice(&size.to_le_bytes());
    }

    /// Gives it one more configuration, with these pieces.
    pub fn add_configuration(&mut self, pieces: &[&[u8]]) {
        let mut new = configure(pieces);
        self.description[17] += 1;
        new[5] = self.description[17];
        self.more.push(new);
    }

    /// Makes its first configuration so long. The new parts are of no use for Hyle.
    pub fn stretch(&mut self, size: usize) {
        while self.configuration.len() < size {
            let rest = size - self.configuration.len();
            // No part can have only one byte.
            let length = if rest > 201 { 200 } else { rest.min(199) };
            let length = if rest - length == 1 {
                length - 1
            } else {
                length
            };
            let start = self.configuration.len();
            self.configuration.resize(start + length, 0);
            self.configuration[start..start + 2].copy_from_slice(&[length as u8, 0x24]);
        }
        self.count_configuration();
    }

    /// Returns whether a part of it is for storage, in any configuration.
    pub fn has_storage(&self) -> bool {
        let has_storage = |configuration: &Vec<u8>| {
            let mut rest = &configuration[..];
            while let [length, kind, ..] = *rest
                && length >= 2
            {
                if kind == 4 && rest.get(5) == Some(&8) {
                    return true;
                }
                rest = rest.get(usize::from(length)..).unwrap_or_default();
            }
            false
        };
        has_storage(&self.configuration) || self.more.iter().any(has_storage)
    }

    /// Returns whether the driver cannot know that it has no storage.
    pub fn can_have_storage(&self) -> bool {
        let is_long = |configuration: &Vec<u8>| configuration.len() > 16_384;
        self.has_storage()
            || self.is_misread
            || self.description[17] > 8
            || is_long(&self.configuration)
            || self.more.iter().any(is_long)
    }

    /// A hub with this speed and so many ports.
    pub fn hub(speed: Speed, ports: usize) -> Self {
        let interval = if speed == Speed::High { 12 } else { 255 };
        let size = u16::try_from(ports / 8 + 1).unwrap();
        let [low, high] = size.to_le_bytes();
        let configuration = configure(&[
            &[9, 4, 0, 0, 1, 9, 0, 0, 0],
            &[7, 5, 0x81, 3, low, high, interval],
        ]);
        let hub = Hub {
            ports: vec![Port::default(); ports],
            power_time: 100_000,
            think_time: 1,
            status: 0,
            changes: 0,
            buffers: BTreeSet::new(),
            has_lied: false,
        };
        Self {
            endpoint: (1, size, interval),
            hub: Some(hub),
            ..Self::new(speed, 64, describe(9, 64, 0x05e3, 0x0608), configuration)
        }
    }

    /// Returns how long its packets at endpoint 0 really are.
    pub fn control_packet(&self) -> u16 {
        if self.speed.is_usb3() {
            1 << self.packet
        } else {
            self.packet.into()
        }
    }

    /// A camera with USB 3, which Hyle cannot use.
    pub fn camera(speed: Speed) -> Self {
        let configuration = configure(&[&[9, 4, 0, 0, 0, 6, 1, 1, 0]]);
        Self::new(speed, 9, describe(0, 9, 0x04a9, 0x32b4), configuration)
    }

    /// The half for USB 3 of a hub. Nobody may use it.
    pub fn fast_hub() -> Self {
        Self::new(
            Speed::Super,
            9,
            describe(9, 9, 0x05e3, 0x0626),
            configure(&[]),
        )
    }

    /// Forgets everything, as after a reset. From `ready_at` on, it answers.
    pub fn reset(&mut self, ready_at: u64) {
        self.resets += 1;
        self.lose_state();
        self.ready_at = ready_at + REST_AFTER_RESET;
    }

    fn lose_state(&mut self) {
        self.address = 0;
        self.is_configured = false;
        self.is_simple = false;
        self.is_halted = false;
        self.toggle = false;
        self.reports.clear();
        self.clear_stick();
        if let Some(stick) = &mut self.stick {
            // It waits for a new command.
            stick.replies.clear();
        }
        if let Some(hub) = &mut self.hub {
            hub.lose_power();
        }
    }

    /// Ends the halt of both endpoints of a stick.
    fn clear_stick(&mut self) {
        if let Some(stick) = &mut self.stick {
            stick.clear(0);
            stick.clear(1);
        }
    }

    /// Calls this for each port behind this device that has power: since when, and the device there.
    pub fn each_powered(
        &self,
        way: &Way,
        visit: &mut impl FnMut(&Way, Option<u64>, Option<&Self>),
    ) {
        let ports = self.hub.iter().flat_map(|hub| &hub.ports);
        for (port, number) in ports.zip(1..=255) {
            let way = [&way[..], &[number]].concat();
            if port.powered_at.is_some() {
                visit(&way, port.powered_at, port.device.as_deref());
                if let Some(device) = &port.device {
                    device.each_powered(&way, visit);
                }
            }
        }
    }

    /// Lets the time of a hub pass.
    pub fn tick(&mut self, now: u64) {
        if let Some(hub) = &mut self.hub {
            for port in &mut hub.ports {
                port.tick(now, hub.power_time);
            }
        }
    }

    /// Takes the request `SET_ADDRESS`.
    pub fn set_address(&mut self, address: u8, now: u64) -> Answer {
        assert!(now >= self.ready_at, "the device needs a rest");
        assert_eq!(self.address, 0, "it has an address");
        match self.next_trick() {
            None | Some(Trick::Lie(_)) => {
                self.address = address;
                self.ready_at = now + REST_AFTER_ADDRESS;
                Answer::Bytes(Vec::new())
            }
            Some(trick) => {
                if let Trick::Lost = trick {
                    self.address = address;
                }
                trick.answer()
            }
        }
    }

    fn next_trick(&mut self) -> Option<Trick> {
        let number = self.asked;
        self.asked += 1;
        let trick = self.tricks.remove(&number);
        trick.or_else(|| self.always.clone())
    }

    /// Takes a request: its 8 bytes (section 9.3).
    pub fn ask(&mut self, request: [u8; 8], now: u64) -> Answer {
        assert!(now >= self.ready_at, "the device needs a rest");
        assert_ne!(self.address, 0, "it has no address yet");
        self.tick(now);
        let [_, _, _, _, _, _, low, high] = request;
        let length = usize::from(u16::from_le_bytes([low, high]));
        if let ([0x23, 8, ..], Some(hub)) = (request, &mut self.hub) {
            // Whoever has asked for it need not do so again, whatever the hub does.
            hub.buffers
                .remove(&u16::from_le_bytes([request[2], request[3]]));
        }
        let trick = self.next_trick();
        self.is_misread |= trick.is_some() && matches!(request, [0x80, 6, 1..=255, 2, ..]);
        let answer = match trick {
            Some(Trick::Lie(bytes)) if length != 0 => {
                if let Some(hub) = &mut self.hub {
                    hub.has_lied = true;
                }
                Answer::Bytes(bytes)
            }
            None | Some(Trick::Lie(_)) if self.is_vague => self.answer_vaguely(request, now),
            None | Some(Trick::Lie(_)) => self.answer(request, now),
            Some(trick) => return trick.answer(),
        };
        match answer {
            Answer::Bytes(mut bytes) => {
                bytes.truncate(length);
                Answer::Bytes(bytes)
            }
            other => other,
        }
    }

    /// Refuses whatever makes no sense, instead of failing the test.
    fn answer_vaguely(&mut self, request: [u8; 8], now: u64) -> Answer {
        let [kind, number, value, value_high, index, ..] = request;
        match (kind, number) {
            (0x80, 6) => self.answer(request, now),
            (0x00, 9) => {
                self.is_configured = true;
                Answer::Bytes(Vec::new())
            }
            (0x21, 0x0b | 0x0a) => Answer::Bytes(Vec::new()),
            (0xa0 | 0xa3 | 0x20 | 0x23, _) if self.is_configured && self.hub.is_some() => {
                let ports = 1..=self.hub.as_ref().map_or(0, |hub| hub.ports.len());
                let is_known = kind & 3 == 0 || ports.contains(&usize::from(index));
                let is_known = is_known && (value_high == 0 || number != 1 && number != 3);
                if is_known && (kind, number, value) != (0x20, 3, 0) {
                    self.answer(request, now)
                } else {
                    Answer::Stall
                }
            }
            _ => Answer::Stall,
        }
    }

    fn answer(&mut self, request: [u8; 8], now: u64) -> Answer {
        let [kind, number, value, value_high, index, index_high, ..] = request;
        let done = Answer::Bytes(Vec::new());
        let is_hub = self.hub.is_some();
        match (kind, number) {
            // GetDescriptor
            (0x80, 6) => {
                assert_eq!((index, index_high), (0, 0));
                assert!(value_high == 2 || value == 0);
                let count = self.description[17].min(8);
                match value_high {
                    1 => Answer::Bytes(self.description.clone()),
                    2 if value == 0 => Answer::Bytes(self.configuration.clone()),
                    2 => {
                        assert!(!self.is_configured, "all are read before one is chosen");
                        assert!(self.is_vague || value < count, "there are fewer");
                        match self.more.get(usize::from(value) - 1) {
                            Some(more) => Answer::Bytes(more.clone()),
                            None => Answer::Stall,
                        }
                    }
                    _ => panic!("nobody needs this description"),
                }
            }
            // SetConfiguration
            (0x00, 9) => {
                assert_eq!((value_high, index, index_high), (0, 0, 0));
                assert_eq!(value, self.configuration[5], "the wrong configuration");
                self.is_configured = true;
                self.is_halted = false;
                self.toggle = false;
                self.clear_stick();
                done
            }
            // ClearFeature(ENDPOINT_HALT)
            (0x02, 1) => {
                assert!(self.is_configured);
                assert_eq!((value, value_high, index_high), (0, 0, 0));
                if let Some(stick) = &mut self.stick {
                    let [from, to] = stick.endpoints;
                    let sides = [from | 0x80, to];
                    let side = sides.iter().position(|other| *other == index);
                    stick.clear(side.expect("the wrong endpoint"));
                    return done;
                }
                assert_eq!(index, self.endpoint.0 | 0x80, "the wrong endpoint");
                self.is_halted = false;
                self.toggle = false;
                done
            }
            // "Bulk-Only Mass Storage Reset" (section 3.1 of "Bulk-Only Transport").
            (0x21, 0xff) => {
                assert!(self.is_configured);
                assert_eq!((value, value_high, index, index_high), (0, 0, 0, 0));
                let stick = self.as_stick();
                stick.command_resets += 1;
                stick.replies.clear();
                done
            }
            // SetProtocol and SetIdle (sections 7.2.4 and 7.2.6 of HID 1.11).
            (0x21, 0x0b | 0x0a) => {
                assert!(self.is_configured);
                assert_eq!(Some(index), self.interface, "the wrong interface");
                assert_eq!((value, value_high, index_high), (0, 0, 0));
                self.is_simple |= number == 0x0b;
                done
            }
            // The requests to hubs (section 11.24.2).
            (0xa0, 6) if is_hub => {
                assert!(self.is_configured, "it answers only then");
                assert_eq!((value, value_high, index, index_high), (0, 0x29, 0, 0));
                Answer::Bytes(self.hub.as_ref().unwrap().describe())
            }
            (0xa0 | 0xa3 | 0x20 | 0x23, _) if is_hub => {
                assert!(self.is_configured, "it answers only then");
                let hub = self.hub.as_mut().unwrap();
                let value = u16::from_le_bytes([value, value_high]);
                assert!(index_high == 0 || value == 21);
                hub.answer(kind, number, value, index, now)
            }
            _ => panic!("nobody needs the request {request:02x?}"),
        }
    }

    /// Returns the next report, if there is one. `None` if there is nothing to tell.
    pub fn report(&mut self, now: u64) -> Option<Answer> {
        self.tick(now);
        if self.is_vague && (self.hub.is_none() || !self.is_configured) {
            return None;
        }
        assert!(self.is_configured);
        assert!(
            self.hub.is_some() || self.is_simple,
            "the protocol is not chosen yet"
        );
        if self.is_halted {
            return Some(Answer::Stall);
        }
        let report = match &self.hub {
            Some(hub) => hub.report()?,
            None => self.reports.front()?.clone(),
        };
        if let Some(Some(code)) = self.errors.pop_front() {
            // Both sides count the packets, and do not agree any more (section 5.8.5).
            self.is_halted = true;
            self.toggle = !self.toggle;
            return Some(match code {
                6 => Answer::Stall,
                code => Answer::Error(code),
            });
        }
        self.reports.pop_front();
        Some(Answer::Bytes(report))
    }

    /// Returns the device at this way, from here on.
    pub fn find(&mut self, way: &[u8]) -> Option<&mut Self> {
        let Some((port, rest)) = way.split_first() else {
            return Some(self);
        };
        self.port(*port)?.device.as_mut()?.find(rest)
    }

    pub fn port(&mut self, number: u8) -> Option<&mut Port> {
        self.hub.as_mut()?.ports.get_mut(usize::from(number) - 1)
    }

    /// Calls this for the device, and each one behind it that hears what is said on the bus.
    pub fn each_reachable(&self, way: &Way, visit: &mut impl FnMut(&Way, &Self)) {
        visit(way, self);
        for (port, number) in self
            .hub
            .iter()
            .flat_map(|hub| hub.ports.iter())
            .zip(1..=255)
        {
            if let Some(device) = &port.device
                && port.is_enabled
            {
                let way = [&way[..], &[number]].concat();
                device.each_reachable(&way, visit);
            }
        }
    }
}

impl Trick {
    fn answer(self) -> Answer {
        match self {
            Self::Stall => Answer::Stall,
            Self::Error(code) => Answer::Error(code),
            Self::Lost => Answer::Error(4),
            Self::Never => Answer::Never,
            Self::Lie(bytes) => Answer::Bytes(bytes),
        }
    }
}

impl Hub {
    /// Table 11-13.
    fn describe(&self) -> Vec<u8> {
        let ports = u8::try_from(self.ports.len()).unwrap();
        let time = u8::try_from(self.power_time / 2_000).unwrap();
        // Each port has power of its own.
        let flags = 1 | self.think_time << 5;
        let maps = usize::from(ports / 8 + 1);
        let mut bytes = vec![0; 7 + 2 * maps];
        bytes[..7].copy_from_slice(&[7 + 2 * ports.div_ceil(8), 0x29, ports, flags, 0, time, 50]);
        bytes[0] = u8::try_from(bytes.len()).unwrap();
        bytes
    }

    pub fn lose_power(&mut self) {
        self.changes = 0;
        self.buffers.clear();
        for port in &mut self.ports {
            port.lose_power();
            port.changes = 0;
        }
    }

    /// Section 11.12.4: a bit for each port with changes, and bit 0 for the hub.
    fn report(&self) -> Option<Vec<u8>> {
        let mut bits = vec![0; self.ports.len() / 8 + 1];
        bits[0] |= u8::from(self.changes != 0);
        for (port, number) in self.ports.iter().zip(1..) {
            if port.changes != 0 {
                bits[number / 8] |= 1 << (number % 8);
            }
        }
        bits.iter().any(|byte| *byte != 0).then_some(bits)
    }

    fn answer(&mut self, kind: u8, number: u8, value: u16, index: u8, now: u64) -> Answer {
        let done = Answer::Bytes(Vec::new());
        let status = |status: u16, changes: u16| {
            Answer::Bytes([status.to_le_bytes(), changes.to_le_bytes()].concat())
        };
        // CLEAR_TT_BUFFER (section 11.24.2.3). All ports share one translator.
        if (kind, number) == (0x23, 8) {
            assert_eq!(index, 1, "there is only one translator");
            assert!(
                value & 0xf80f == 0 || value >> 11 & 3 == 2,
                "bulk, or endpoint 0"
            );
            return done;
        }
        if kind == 0xa0 || kind == 0x20 {
            assert_eq!(index, 0);
            return match (number, value) {
                (0, 0) => status(self.status, self.changes),
                (1, 0 | 1) => {
                    self.changes &= !(1 << value);
                    done
                }
                _ => panic!("nobody needs this request"),
            };
        }
        let port = usize::from(index)
            .checked_sub(1)
            .and_then(|port| self.ports.get_mut(port));
        let Some(port) = port else {
            assert!(self.has_lied, "there is no such port");
            return Answer::Stall;
        };
        match (kind, number, value) {
            (0xa3, 0, 0) => return status(port.status(), port.changes),
            // SetPortFeature: the reset and the power.
            (0x23, 3, 4) => {
                port.is_enabled = false;
                // Without power, nothing happens.
                if let Some(device) = &mut port.device
                    && port.is_connected
                {
                    device.check_stay(now);
                    port.reset_ends = Some(now + HUB_RESET);
                    port.trick = device.port_tricks.pop_front();
                    if port.trick == Some(PortTrick::Never) {
                        port.reset_ends = Some(u64::MAX);
                    }
                }
            }
            (0x23, 3, 8) => {
                port.powered_at.get_or_insert(now);
            }
            // ClearPortFeature: the port itself, and its five changes.
            (0x23, 1, 1) => port.is_enabled = false,
            (0x23, 1, 16..=20) => {
                if value == 16
                    && let Some(mut device) = port.early.take()
                {
                    assert!(port.device.is_none());
                    device.plugged_at = now;
                    port.device = Some(device);
                    port.is_connected = true;
                }
                port.changes &= !(1 << (value - 16));
            }
            _ => panic!("nobody needs this request"),
        }
        done
    }
}

impl Port {
    fn has_power(&self, now: u64, time: u64) -> bool {
        self.powered_at.is_some_and(|since| since + time <= now)
    }

    fn tick(&mut self, now: u64, time: u64) {
        if self.has_power(now, time) && self.device.is_some() && !self.is_connected {
            self.is_connected = true;
            self.changes |= 1;
        }
        if self.reset_ends.is_some_and(|end| end <= now) {
            let end = self.reset_ends.take().unwrap_or(now);
            self.changes |= 1 << 4;
            if let Some(device) = &mut self.device {
                self.is_enabled = self.trick != Some(PortTrick::Off);
                device.reset(end);
            }
        }
        if let Some(device) = &mut self.device {
            device.tick(now);
        }
    }

    /// Table 11-21.
    fn status(&self) -> u16 {
        let speed = match self.device.as_ref().map(|device| device.speed) {
            Some(Speed::Super | Speed::SuperPlus) => panic!("it needs another port"),
            Some(_) if self.trick == Some(PortTrick::Speed) => 0b11 << 9,
            Some(Speed::Low) => 1 << 9,
            Some(Speed::High) => 1 << 10,
            _ => 0,
        };
        u16::from(self.is_connected)
            | u16::from(self.is_enabled) << 1
            | u16::from(self.reset_ends.is_some()) << 4
            | u16::from(self.powered_at.is_some()) << 8
            | if self.is_connected { speed } else { 0 }
    }

    pub fn lose_power(&mut self) {
        self.powered_at = None;
        self.is_connected = false;
        self.is_enabled = false;
        self.reset_ends = None;
        if let Some(device) = &mut self.device {
            device.lose_state();
        }
    }

    /// Plugs a device in, or pulls it out.
    pub fn plug(&mut self, device: Option<Device>) -> Option<Device> {
        self.is_enabled = false;
        self.reset_ends = None;
        if std::mem::take(&mut self.is_connected) {
            self.changes |= 1;
        }
        let old = self.device.take();
        self.device = device.map(Box::new);
        old.map(|device| *device)
    }

    /// Switches the port off after an error (section 11.8.1).
    pub fn switch_off(&mut self) {
        if std::mem::take(&mut self.is_enabled) {
            self.changes |= 1 << 1;
        }
    }

    /// Takes the power away because of an overload (section 11.12.5).
    pub fn overload(&mut self) {
        self.lose_power();
        self.changes |= 1 << 3 | 1;
    }
}
