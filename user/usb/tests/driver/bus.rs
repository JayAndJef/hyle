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
    /// Its endpoint for reports: the number, the length of its packets, and the interval.
    pub endpoint: (u8, u16, u8),
    /// The number of the interface that is a keyboard.
    pub interface: Option<u8>,
    pub hub: Option<Hub>,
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
    /// Addresses of slow devices whose last request has failed. The hub keeps what it has of them
    /// until it is told to forget it.
    pub buffers: BTreeSet<u8>,
}

/// A port of a hub.
#[derive(Clone, Debug, Default)]
pub struct Port {
    pub device: Option<Box<Device>>,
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
            endpoint: (0, 0, 0),
            interface: None,
            hub: None,
            tricks: BTreeMap::new(),
            always: None,
            port_tricks: VecDeque::new(),
            trainings: VecDeque::new(),
            errors: VecDeque::new(),
            is_vague: false,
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

    /// A stick, which Hyle cannot use.
    pub fn stick() -> Self {
        let configuration = configure(&[
            &[9, 4, 0, 0, 2, 8, 6, 0x50, 0],
            &[7, 5, 0x81, 2, 0, 2, 0],
            &[7, 5, 0x02, 2, 0, 2, 0],
        ]);
        Self::new(
            Speed::High,
            64,
            describe(0, 64, 0x0781, 0x5567),
            configuration,
        )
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
        if let Some(hub) = &mut self.hub {
            hub.lose_power();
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
            Some(trick) => trick.answer(),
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
            let address = u16::from_le_bytes([request[2], request[3]]) >> 4;
            hub.buffers.remove(&u8::try_from(address & 0x7f).unwrap());
        }
        let answer = match self.next_trick() {
            Some(Trick::Lie(bytes)) if length != 0 => Answer::Bytes(bytes),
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
                assert_eq!((value, index, index_high), (0, 0, 0));
                match value_high {
                    1 => Answer::Bytes(self.description.clone()),
                    2 => Answer::Bytes(self.configuration.clone()),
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
                done
            }
            // ClearFeature(ENDPOINT_HALT)
            (0x02, 1) => {
                assert!(self.is_configured);
                assert_eq!((value, value_high, index_high), (0, 0, 0));
                assert_eq!(index, self.endpoint.0 | 0x80, "the wrong endpoint");
                self.is_halted = false;
                self.toggle = false;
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
            assert_eq!(value & 0xf80f, 0, "it is about endpoint 0");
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
        let port = port.expect("there is no such port");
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
            (0x23, 1, 16..=20) => port.changes &= !(1 << (value - 16)),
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
