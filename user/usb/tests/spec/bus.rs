//! Everything behind the ports of the controller: hubs, keyboards and other devices on paper, as
//! "Universal Serial Bus 2.0" and "Device Class Definition for Human Interface Devices 1.11"
//! describe them. They notice what a real one would suffer from. What a port for USB 3 does comes
//! from the section 4.19.1.2 of xHCI 1.2.

use std::collections::{BTreeMap, VecDeque};

use crate::stick::{Moved, Stick, Way};

/// One thousandth of a second, in microseconds.
pub const MS: u64 = 1_000;

/// Where a device is: the port of the controller, and those of the hubs behind it.
pub type Place = Vec<u8>;

/// How a port has changed, as in `wPortChange` of a hub.
const CONNECTION: u16 = 1;
const RESET: u16 = 1 << 4;
/// The same for ports of USB 3, as in the bits from 17 on of `PORTSC`.
const WARM_RESET: u16 = 1 << 2;
const LINK: u16 = 1 << 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Full,
    Low,
    High,
    /// USB 3, with the number that the controller shows for it, from 4 on.
    Super(u8),
}

/// What comes of an attempt of a port for USB 3 to train its connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Training {
    Works,
    /// It ends in the "compliance mode". There is no event, and the port shows no device.
    Compliance,
    /// The same, but it ends "inactive", and there is an event.
    Inactive,
    /// The port shows a device, but is not enabled.
    Unfinished,
}

/// The state of the link of a port (5.4.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    Works = 0,
    Disabled = 4,
    Detects = 5,
    Inactive = 6,
    Polling = 7,
    Compliance = 10,
}

/// How long a port of USB 3 trains.
const TRAINING: u64 = 12 * MS;

/// The first packet of a control request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup {
    pub kind: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

impl Setup {
    pub fn is_in(self) -> bool {
        self.kind & 0x80 != 0
    }
}

/// What a device does with a control request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// It works, with these bytes if the request asks for some.
    Data(Vec<u8>),
    /// It refuses.
    Stall,
    /// It does not answer at all, or its answer is damaged.
    Silent,
    /// It says "not yet" for ever.
    Hang,
    /// The same reply, but only after so many microseconds.
    Late(u64, Box<Self>),
}

/// What comes from an endpoint for interrupts when the controller asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packet {
    Data(Vec<u8>),
    Stall,
    Silent,
}

/// The requests of a driver, to choose one that goes wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Address,
    First8,
    Description,
    Configuration,
    Configure,
    Protocol,
    Idle,
    ClearHalt,
    MassReset,
    HubDescription,
    PortPower,
    PortReset,
    PortStatus,
    PortClear,
    ClearTt,
    Other,
}

impl Step {
    fn of(setup: Setup) -> Self {
        match (setup.kind, setup.request, setup.value >> 8, setup.value) {
            (0x00, 5, ..) => Self::Address,
            (0x80, 6, 1, _) if setup.length == 8 => Self::First8,
            (0x80, 6, 1, _) => Self::Description,
            (0x80, 6, 2, _) => Self::Configuration,
            (0x00, 9, ..) => Self::Configure,
            (0x21, 11, ..) => Self::Protocol,
            (0x21, 10, ..) => Self::Idle,
            (0x02, 1, ..) => Self::ClearHalt,
            (0x21, 0xff, ..) => Self::MassReset,
            (0xa0, 6, ..) => Self::HubDescription,
            (0x23, 3, _, 8) => Self::PortPower,
            (0x23, 3, _, 4) => Self::PortReset,
            (0xa3, 0, ..) => Self::PortStatus,
            (0x23, 1, ..) => Self::PortClear,
            (0x23, 8, ..) => Self::ClearTt,
            _ => Self::Other,
        }
    }
}

/// Something that goes wrong at a device.
#[derive(Clone, Debug)]
pub struct Fault {
    pub step: Step,
    /// How many of these requests work before.
    pub skip: usize,
    /// How many go wrong then.
    pub count: usize,
    pub reply: Reply,
}

#[derive(Debug)]
pub struct Keyboard {
    /// The number of its interface.
    pub interface: u8,
    /// Whether it sends the simple reports.
    pub is_boot: bool,
    /// How often it repeats a report that has not changed. `None` for never.
    pub idle: Option<u64>,
    /// When it does so next.
    again: u64,
    /// The last report.
    last: Vec<u8>,
}

#[derive(Debug)]
pub struct Hub {
    pub count: u8,
    /// How long its ports need to switch their power on, in units of 2 ms.
    pub power_good: u8,
    /// How long its translator thinks.
    pub think: u8,
    /// Whether it can have a translator for each port.
    pub is_multi: bool,
    /// Whether the driver has chosen that.
    pub uses_multi: bool,
    /// The address of the device and the endpoint for which its translator still waits.
    stuck: Vec<(u8, u8)>,
}

#[derive(Debug)]
pub enum Kind {
    Keyboard(Keyboard),
    Hub(Hub),
    Stick(Box<Stick>),
    Other,
}

#[derive(Debug)]
pub struct Device {
    pub speed: Speed,
    pub kind: Kind,
    /// Its description, whose byte 7 says how long its packets can be.
    pub description: Vec<u8>,
    pub configuration: Vec<u8>,
    /// How long the packets of its endpoint 0 really are.
    pub packet: usize,
    /// The address of its endpoint for interrupts.
    pub endpoint: u8,
    /// Whether it says about itself what is true. Otherwise the driver must believe it, and
    /// nobody can check what it does then.
    pub is_honest: bool,
    pub faults: Vec<Fault>,
    /// What its endpoint for interrupts will send.
    pub queue: VecDeque<Packet>,
    /// Whether that endpoint refuses everything until somebody clears that.
    is_halted: bool,
    /// Whether its next packet is an odd one.
    is_odd: bool,
    /// Its address, 0 after a reset.
    pub address: u8,
    /// Which configuration is chosen.
    pub configured: u8,
    /// When its last reset ended, and when it got its address.
    reset_at: u64,
    addressed_at: u64,
    /// Whether it has sent all of its configuration, so that the driver can know what it is.
    pub is_read: bool,
    /// All requests so far.
    pub requests: Vec<Setup>,
    /// How often it has been reset. At USB 3, each training counts too.
    pub resets: usize,
    /// What comes of the attempts to train a connection after the reset of the controller. After
    /// these, all work.
    pub trainings: VecDeque<Training>,
    /// Those that are over.
    trained: Vec<Training>,
}

/// Returns the description of an endpoint for interrupts towards the computer.
pub fn endpoint(address: u8, packet: u16, interval: u8) -> Vec<u8> {
    let [low, high] = packet.to_le_bytes();
    vec![7, 5, address, 3, low, high, interval]
}

/// Returns the description of a bulk endpoint, with what USB 3 adds to it.
pub fn bulk(address: u8, packet: u16, burst: Option<u8>) -> Vec<u8> {
    let [low, high] = packet.to_le_bytes();
    let mut bytes = vec![7, 5, address, 2, low, high, 0];
    if let Some(burst) = burst {
        bytes.extend([6, 0x30, burst, 0, 0, 0]);
    }
    bytes
}

/// Returns the description of an interface.
pub fn interface(number: u8, endpoints: u8, class: [u8; 3]) -> Vec<u8> {
    vec![9, 4, number, 0, endpoints, class[0], class[1], class[2], 0]
}

/// The description that a device for people has between its interface and its endpoint.
pub fn human() -> Vec<u8> {
    vec![9, 0x21, 0x11, 0x01, 0, 1, 0x22, 63, 0]
}

/// Puts the head of a configuration before its parts.
pub fn configuration(value: u8, interfaces: u8, parts: &[Vec<u8>]) -> Vec<u8> {
    let parts = parts.concat();
    let [low, high] = u16::try_from(parts.len() + 9).unwrap().to_le_bytes();
    let mut whole = vec![9, 2, low, high, interfaces, value, 0, 0xa0, 50];
    whole.extend(parts);
    whole
}

impl Device {
    /// Any device, which does nothing on its own.
    pub fn new(speed: Speed, class: [u8; 3], packet: u8, ids: (u16, u16)) -> Self {
        let (maker, model) = (ids.0.to_le_bytes(), ids.1.to_le_bytes());
        let mut description = vec![18, 1, 0x00, 0x02, class[0], class[1], class[2], packet];
        description.extend([
            maker[0], maker[1], model[0], model[1], 0x00, 0x01, 1, 2, 0, 1,
        ]);
        Self {
            speed,
            kind: Kind::Other,
            description,
            configuration: configuration(1, 1, &[interface(0, 0, [8, 6, 80])]),
            packet: usize::from(packet),
            endpoint: 0x81,
            is_honest: true,
            faults: Vec::new(),
            queue: VecDeque::new(),
            is_halted: false,
            is_odd: false,
            address: 0,
            configured: 0,
            reset_at: 0,
            addressed_at: 0,
            is_read: false,
            requests: Vec::new(),
            resets: 0,
            trainings: VecDeque::new(),
            trained: Vec::new(),
        }
    }

    /// A usual slow keyboard, as in the example of the page.
    pub fn keyboard() -> Self {
        Self::keyboard_with(Speed::Low, 8, 8, 10)
    }

    /// A keyboard with other packets: those of endpoint 0, those with the reports, and how often
    /// these come.
    pub fn keyboard_with(speed: Speed, packet: u8, report: u16, interval: u8) -> Self {
        let parts = [
            interface(0, 1, [3, 1, 1]),
            human(),
            endpoint(0x81, report, interval),
        ];
        Self::keyboard_from(speed, packet, 0, configuration(1, 1, &parts), 0x81)
    }

    /// A keyboard with this configuration.
    pub fn keyboard_from(
        speed: Speed,
        packet: u8,
        interface: u8,
        configuration: Vec<u8>,
        endpoint: u8,
    ) -> Self {
        Self {
            kind: Kind::Keyboard(Keyboard {
                interface,
                is_boot: false,
                idle: Some(500 * MS),
                again: 0,
                last: vec![0; 8],
            }),
            configuration,
            endpoint,
            ..Self::new(speed, [0, 0, 0], packet, (0x046d, 0xc31c))
        }
    }

    /// A hub.
    pub fn hub(speed: Speed, count: u8) -> Self {
        let bytes = u16::from(count) / 8 + 1;
        let interval = if speed == Speed::High { 12 } else { 255 };
        let parts = [interface(0, 1, [9, 0, 0]), endpoint(0x81, bytes, interval)];
        let protocol = u8::from(speed == Speed::High);
        Self {
            kind: Kind::Hub(Hub {
                count,
                power_good: 50,
                think: 1,
                is_multi: false,
                uses_multi: false,
                stuck: Vec::new(),
            }),
            configuration: configuration(1, 1, &parts),
            ..Self::new(speed, [9, 0, protocol], 64, (0x05e3, 0x0608))
        }
    }

    /// A fast hub with a translator for each port.
    pub fn multi_hub(count: u8) -> Self {
        let mut device = Self::hub(Speed::High, count);
        device.description[6] = 2;
        let bytes = u16::from(count) / 8 + 1;
        let mut second = interface(0, 1, [9, 0, 2]);
        second[3] = 1;
        let parts = [
            interface(0, 1, [9, 0, 1]),
            endpoint(0x81, bytes, 12),
            second,
            endpoint(0x81, bytes, 12),
        ];
        device.configuration = configuration(1, 1, &parts);
        device.as_hub().is_multi = true;
        device
    }

    /// A usual stick, with this number for its model.
    pub fn stick(speed: Speed, model: u16) -> Self {
        let (packet, burst) = match speed {
            Speed::Full | Speed::Low => (64, None),
            Speed::High => (512, None),
            Speed::Super(_) => (1_024, Some(3)),
        };
        let parts = [
            interface(0, 2, [8, 6, 0x50]),
            bulk(0x81, packet, burst),
            bulk(0x02, packet, burst),
        ];
        let stick = Stick::new(0, 0x02, 0x81, usize::from(packet));
        Self::stick_from(speed, model, configuration(1, 1, &parts), stick)
    }

    /// A stick with this configuration.
    pub fn stick_from(speed: Speed, model: u16, configuration: Vec<u8>, stick: Stick) -> Self {
        let mut device = Self::new(speed, [0, 0, 0], 64, (0x0781, model));
        if matches!(speed, Speed::Super(_)) {
            device.use_super_speed();
        }
        Self {
            kind: Kind::Stick(Box::new(stick)),
            configuration,
            endpoint: 0,
            ..device
        }
    }

    /// The half of a hub for USB 3.
    pub fn super_hub() -> Self {
        let mut device = Self::new(Speed::Super(4), [9, 0, 3], 64, (0x05e3, 0x0626));
        device.use_super_speed();
        let mut end = endpoint(0x81, 2, 8);
        end.extend([6, 0x30, 0, 0, 2, 0]);
        device.configuration = configuration(1, 1, &[interface(0, 1, [9, 0, 0]), end]);
        device
    }

    /// Lets the description say what USB 3 wants.
    pub fn use_super_speed(&mut self) {
        // Version 3.0, and packets of 2^9 bytes.
        self.description[2..4].copy_from_slice(&[0, 3]);
        self.description[7] = 9;
        self.packet = 512;
    }

    /// Lets the first attempts to train its connection end like this.
    pub fn trains(mut self, trainings: &[Training]) -> Self {
        self.trainings = trainings.iter().copied().collect();
        self
    }

    pub fn as_stick(&mut self) -> &mut Stick {
        match &mut self.kind {
            Kind::Stick(stick) => stick,
            _ => panic!("this is no stick"),
        }
    }

    /// Adds something that goes wrong at the first `count` requests of this kind.
    pub fn fails(self, step: Step, count: usize, reply: Reply) -> Self {
        self.fails_later(step, 0, count, reply)
    }

    pub fn fails_later(mut self, step: Step, skip: usize, count: usize, reply: Reply) -> Self {
        self.faults.push(Fault {
            step,
            skip,
            count,
            reply,
        });
        self
    }

    pub fn as_hub(&mut self) -> &mut Hub {
        match &mut self.kind {
            Kind::Hub(hub) => hub,
            _ => panic!("this is no hub"),
        }
    }

    pub fn as_keyboard(&mut self) -> &mut Keyboard {
        match &mut self.kind {
            Kind::Keyboard(keyboard) => keyboard,
            _ => panic!("this is no keyboard"),
        }
    }

    /// Whether it is configured, and sends the simple reports if it is a keyboard.
    pub fn is_in_use(&self) -> bool {
        self.configured != 0
            && match &self.kind {
                Kind::Keyboard(keyboard) => keyboard.is_boot,
                _ => true,
            }
    }

    /// How many requests of this kind have come.
    pub fn count(&self, step: Step) -> usize {
        let steps = self.requests.iter().map(|setup| Step::of(*setup));
        steps.filter(|other| *other == step).count()
    }

    /// Lets a keyboard report which keys are down.
    pub fn report(&mut self, report: &[u8], now: u64) {
        let keyboard = self.as_keyboard();
        keyboard.last = report.to_vec();
        if let Some(idle) = keyboard.idle {
            keyboard.again = now + idle;
        }
        let packet = if keyboard.is_boot {
            report.to_vec()
        } else {
            // The full reports of a keyboard can have any form. This one has a number first.
            [&[1], report].concat()
        };
        self.queue.push_back(Packet::Data(packet));
    }

    fn reset(&mut self, now: u64) {
        self.reset_at = now;
        self.resets += 1;
        self.address = 0;
        self.unconfigure();
        self.queue.clear();
        match &mut self.kind {
            Kind::Keyboard(keyboard) => {
                keyboard.is_boot = false;
                keyboard.idle = Some(500 * MS);
                keyboard.again = now + 500 * MS;
            }
            Kind::Hub(hub) => {
                hub.uses_multi = false;
                hub.stuck.clear();
            }
            Kind::Stick(stick) => stick.reset(),
            Kind::Other => {}
        }
    }

    fn unconfigure(&mut self) {
        self.configured = 0;
        self.is_halted = false;
        self.is_odd = false;
        if let Kind::Stick(stick) = &mut self.kind {
            stick.sending.clear();
            stick.receiving.clear();
        }
    }

    /// Returns what goes wrong with this request.
    fn fault(&mut self, setup: Setup) -> Option<Reply> {
        let step = Step::of(setup);
        for fault in &mut self.faults {
            if fault.step != step || fault.count == 0 {
                continue;
            }
            if fault.skip > 0 {
                fault.skip -= 1;
                continue;
            }
            fault.count -= 1;
            return Some(fault.reply.clone());
        }
        None
    }

    /// Answers a request that every device has, or that belongs to a keyboard.
    fn standard(&mut self, setup: Setup, now: u64) -> Reply {
        let wanted = usize::from(setup.length);
        let cut = |bytes: &[u8]| Reply::Data(bytes[..bytes.len().min(wanted)].to_vec());
        let is_configured = self.configured != 0;
        match (setup.kind, setup.request) {
            (0x80, 6) if setup.value == 0x0100 => cut(&self.description),
            (0x80, 6) if setup.value == 0x0200 => {
                self.is_read |= wanted >= self.configuration.len().min(16_384);
                Reply::Data(self.configuration[..self.configuration.len().min(wanted)].to_vec())
            }
            (0x00, 9) if setup.length == 0 && setup.index == 0 => {
                let value = setup.value.to_le_bytes()[0];
                if value != 0 && self.configuration.get(5) != Some(&value) {
                    return Reply::Stall;
                }
                self.unconfigure();
                self.configured = value;
                Reply::Data(Vec::new())
            }
            (0x02, 1) if is_configured && setup.value == 0 && setup.length == 0 => {
                if let Kind::Stick(stick) = &mut self.kind {
                    let [address, high] = setup.index.to_le_bytes();
                    return if high == 0 && stick.clear(address) {
                        Reply::Data(Vec::new())
                    } else {
                        Reply::Stall
                    };
                }
                if setup.index != u16::from(self.endpoint) {
                    return Reply::Stall;
                }
                self.is_halted = false;
                self.is_odd = false;
                Reply::Data(Vec::new())
            }
            (0x21, 0xff) if is_configured && setup.value == 0 && setup.length == 0 => {
                match &mut self.kind {
                    Kind::Stick(stick) if setup.index == u16::from(stick.interface) => {
                        stick.reset_store();
                        Reply::Data(Vec::new())
                    }
                    _ => Reply::Stall,
                }
            }
            (0x21, 10 | 11) if is_configured && setup.length == 0 => {
                let Kind::Keyboard(keyboard) = &mut self.kind else {
                    return Reply::Stall;
                };
                if setup.index != u16::from(keyboard.interface) {
                    return Reply::Stall;
                }
                if setup.request == 11 {
                    assert!(setup.value < 2, "there are only two protocols");
                    keyboard.is_boot = setup.value == 0;
                } else {
                    let time = u64::from(setup.value >> 8) * 4 * MS;
                    keyboard.idle = (time != 0).then_some(time);
                    keyboard.again = now + time;
                }
                Reply::Data(Vec::new())
            }
            _ => Reply::Stall,
        }
    }

    /// When its endpoint for interrupts has something, unless something changes before.
    fn packet_at(&self) -> Option<u64> {
        if self.configured == 0 {
            return None;
        }
        if self.is_halted || !self.queue.is_empty() {
            return Some(0);
        }
        match &self.kind {
            Kind::Keyboard(keyboard) => keyboard.idle.map(|_| keyboard.again),
            _ => None,
        }
    }
}

/// Something that came to a stick or from it. `Watch` looks for whom that was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Traffic {
    /// The stick has taken a packet, or the controller has.
    Packet {
        place: Place,
        way: Way,
        bytes: Vec<u8>,
        /// Whether the stick was waiting for the data of a command before, and whether it is now.
        waited: bool,
        waits: bool,
    },
    /// One of the control requests that belong to an order.
    Request { place: Place, step: Step },
}

/// A port, of the controller or of a hub.
#[derive(Clone, Debug, Default)]
pub struct Port {
    /// Since when its power is good.
    power: Option<u64>,
    /// When the driver has switched its power on. If it was on before, that is when the reset was.
    pub on_since: Option<u64>,
    /// When the driver has switched off a port of USB 3, for the last time.
    pub off_since: Option<u64>,
    /// Since when its connection has failed also after three warm resets.
    pub gave_up: Option<u64>,
    /// When the driver has looked at it last, and since when the device was there that it saw.
    pub looked: Option<(u64, Option<u64>)>,
    /// Whether it shows a device.
    pub is_connected: bool,
    /// Since when it does or does not.
    since: u64,
    /// When the driver has asked a hub about this port and was shown a device, and since when that
    /// one was there.
    shown: Option<(u64, u64)>,
    pub is_enabled: bool,
    /// When the reset ends that goes on.
    pub reset: Option<u64>,
    pub changes: u16,
    /// The state of the link, if this is a port of USB 3.
    pub link: Option<Link>,
    /// Whether the reset that goes on is a warm one.
    is_warm: bool,
    /// When each reset by the driver began, and whether it was a warm one.
    pub resets: Vec<(u64, bool)>,
}

impl Port {
    pub fn usb3() -> Self {
        Self {
            link: Some(Link::Detects),
            ..Self::default()
        }
    }

    pub fn has_power(&self) -> bool {
        self.power.is_some()
    }

    /// Since when the second runs that the driver has to wait before it says that it has looked. "The
    /// second begins anew whenever the driver switches off the USB 3 half of a hub, or when a port of
    /// USB 3 gives up".
    pub fn begun(&self) -> Option<u64> {
        self.on_since.max(self.off_since).max(self.gave_up)
    }

    /// Since when it shows a device, or none.
    pub fn since(&self) -> u64 {
        self.since
    }

    /// When something happens at it by itself.
    fn due(&self, is_there: bool) -> Option<u64> {
        let power = self.power?;
        if self.reset.is_some() {
            return self.reset;
        }
        match self.link {
            None => {}
            // It sees nothing any more, not even that a device is gone (4.19.1.2.1).
            Some(Link::Disabled) => return None,
            Some(Link::Detects) => return is_there.then_some(power),
            Some(Link::Polling) if is_there && !self.is_connected => {
                return Some(self.since + TRAINING);
            }
            Some(_) => return (!is_there).then_some(power),
        }
        (is_there != self.is_connected).then_some(power)
    }
}

/// The devices and all ports.
#[derive(Debug, Default)]
pub struct Bus {
    /// How much later the program wakes up than it should.
    pub lag: u64,
    pub devices: BTreeMap<Place, Device>,
    pub ports: BTreeMap<Place, Port>,
    /// How long a port needs for a reset, and whether it never ends.
    pub reset_time: u64,
    pub is_reset_stuck: bool,
    /// What has moved since somebody has taken this list.
    pub traffic: Vec<Traffic>,
}

fn starts_with(place: &Place, start: &[u8]) -> bool {
    place.len() > start.len() && place.starts_with(start)
}

impl Bus {
    /// Plugs in a device.
    pub fn plug(&mut self, place: &[u8], device: Device) {
        if let Kind::Hub(hub) = &device.kind {
            for port in 1..=hub.count {
                let port = [place, &[port]].concat();
                self.ports.insert(port, Port::default());
            }
        }
        let old = self.devices.insert(place.to_vec(), device);
        assert!(old.is_none(), "a device is there already");
    }

    /// Pulls out a device with everything behind it.
    pub fn pull(&mut self, place: &[u8]) -> Option<Device> {
        self.devices.retain(|other, _| !starts_with(other, place));
        self.ports.retain(|other, _| !starts_with(other, place));
        self.devices.remove(place)
    }

    pub fn device(&mut self, place: &[u8]) -> &mut Device {
        self.devices.get_mut(place).expect("no device is here")
    }

    /// Whether the port at this place passes on what the controller sends, and there is a device.
    pub fn is_reachable(&self, place: &[u8]) -> bool {
        (1..=place.len()).all(|length| {
            let part = &place[..length];
            let is_open = |port: &Port| port.is_enabled && port.is_connected;
            let Some(device) = self.devices.get(part) else {
                return false;
            };
            let is_passing = length == place.len() || device.configured != 0;
            is_passing && self.ports.get(part).is_some_and(is_open)
        })
    }

    pub fn set_power(&mut self, place: &[u8], is_on: bool, now: u64, wait: u64) {
        let port = self.ports.get_mut(place).unwrap();
        if !is_on {
            *port = Port {
                link: port.link.map(|_| Link::Detects),
                resets: std::mem::take(&mut port.resets),
                off_since: port.link.map(|_| now),
                ..Port::default()
            };
            self.forget_behind(place);
        } else if port.power.is_none() {
            port.power = Some(now + wait);
            port.on_since = Some(now);
        }
    }

    /// The controller is reset, and all ports begin anew.
    pub fn begin_anew(&mut self) {
        for device in self.devices.values_mut() {
            for training in device.trained.drain(..).rev() {
                device.trainings.push_front(training);
            }
        }
    }

    /// A hub that is reset or has no power forgets its ports.
    fn forget_behind(&mut self, place: &[u8]) {
        for (other, port) in &mut self.ports {
            if starts_with(other, place) {
                *port = Port::default();
            }
        }
    }

    /// The driver looks at a port of the controller.
    pub fn look(&mut self, place: &[u8], now: u64) {
        if let Some(port) = self.ports.get_mut(place) {
            port.looked = Some((now, port.is_connected.then_some(port.since)));
        }
    }

    /// Whether something came to this port or went, and the driver has not confirmed it yet.
    pub fn has_news(&self, place: &[u8]) -> bool {
        self.ports[place].changes & CONNECTION != 0
    }

    /// Begins to reset the device at a port.
    pub fn reset(&mut self, place: &[u8], now: u64) {
        let is_stuck = self.is_reset_stuck;
        let time = self.reset_time;
        let between = 4 * MS + self.lag;
        let port = self.ports.get_mut(place).unwrap();
        if port.reset.is_some() {
            return;
        }
        port.resets.push((now, false));
        // Looking at the port of a hub and resetting it are two requests. No driver can notice that
        // somebody exchanges the device in between.
        let was_exchanged = port
            .shown
            .is_some_and(|(at, since)| now >= since + 100 * MS && now < at + between);
        // The driver may not know yet that nobody is there any more.
        assert!(
            !port.is_connected
                || port.link.is_some()
                || now >= port.since + 100 * MS
                || was_exchanged,
            "at {now}, the device at {place:?} was not connected for 100 ms, but since {}",
            port.since
        );
        port.is_enabled = false;
        port.reset = Some(if is_stuck { u64::MAX } else { now + time });
    }

    /// Begins a warm reset at a port of USB 3 (4.19.5.1).
    pub fn reset_warm(&mut self, place: &[u8], now: u64) {
        let is_stuck = self.is_reset_stuck;
        let port = self.ports.get_mut(place).unwrap();
        if port.reset.is_some() {
            return;
        }
        port.resets.push((now, true));
        port.is_enabled = false;
        port.is_warm = true;
        port.reset = Some(if is_stuck { u64::MAX } else { now + 120 * MS });
    }

    pub fn disable(&mut self, place: &[u8]) {
        let port = self.ports.get_mut(place).unwrap();
        port.is_enabled = false;
        if port.link.is_some() {
            port.link = Some(Link::Disabled);
            port.changes |= u16::from(port.is_connected) * CONNECTION;
            port.is_connected = false;
            port.reset = None;
        }
    }

    /// Lets a port of USB 3 look for a device again, after it was disabled.
    pub fn detect(&mut self, place: &[u8]) {
        let port = self.ports.get_mut(place).unwrap();
        if port.link == Some(Link::Disabled) {
            port.link = Some(Link::Detects);
        }
    }

    /// Does what is due at a port of USB 3 (figures 4-27 and 4-28).
    fn run_link(port: &mut Port, device: Option<&mut Device>, now: u64) {
        let was_connected = port.is_connected;
        let was_reset = port.reset.take().is_some();
        if was_reset {
            port.changes |= RESET;
            if std::mem::take(&mut port.is_warm) {
                port.changes |= WARM_RESET;
            }
        }
        port.is_enabled = false;
        port.is_connected = false;
        let Some(device) = device else {
            port.link = Some(Link::Detects);
            port.changes |= u16::from(was_connected) * CONNECTION;
            port.since = now;
            return;
        };
        if !was_reset && port.link == Some(Link::Detects) {
            port.link = Some(Link::Polling);
            port.since = now;
            return;
        }
        let training = device.trainings.pop_front();
        device.trained.extend(training);
        match training.unwrap_or(Training::Works) {
            Training::Works => {
                port.link = Some(Link::Works);
                port.is_connected = true;
                port.is_enabled = true;
                device.reset(now);
            }
            Training::Unfinished => {
                port.link = Some(Link::Polling);
                port.is_connected = true;
            }
            Training::Compliance => port.link = Some(Link::Compliance),
            Training::Inactive => {
                port.link = Some(Link::Inactive);
                port.changes |= LINK;
            }
        }
        port.changes |= u16::from(was_connected != port.is_connected) * CONNECTION;
        port.since = now;
        let has_failed = matches!(port.link, Some(Link::Compliance | Link::Inactive));
        let warm = port.resets.iter().filter(|(_, is_warm)| *is_warm).count();
        if has_failed && warm >= 3 && port.gave_up.is_none() {
            port.gave_up = Some(now);
        }
    }

    pub fn due(&self) -> Option<u64> {
        let ports = self.ports.iter();
        ports
            .filter_map(|(place, port)| port.due(self.devices.contains_key(place)))
            .min()
    }

    /// Lets the ports do what is due. Returns those that have changed.
    pub fn run(&mut self, now: u64) -> Vec<Place> {
        let mut changed = Vec::new();
        for (place, port) in &mut self.ports {
            let is_there = self.devices.contains_key(place);
            if port.due(is_there).is_none_or(|due| due > now) {
                continue;
            }
            if port.link.is_some() {
                Self::run_link(port, self.devices.get_mut(place), now);
            } else if port.reset.take().is_some() {
                // A port of USB 2 does not see that somebody pulls out a device during a reset.
                port.changes |= RESET;
                if let Some(device) = self.devices.get_mut(place) {
                    port.is_enabled = true;
                    device.reset(now);
                }
            } else {
                port.is_connected = is_there;
                port.is_enabled = false;
                port.since = now;
                port.changes |= CONNECTION;
            }
            changed.push(place.clone());
        }
        for place in &changed {
            self.forget_behind(place);
        }
        changed
    }

    /// Exchanges the device before anybody has looked. The port says that something has changed,
    /// and shows a device as before.
    pub fn swap(&mut self, place: &[u8], device: Device, now: u64) {
        self.pull(place);
        self.plug(place, device);
        let port = self.ports.get_mut(place).unwrap();
        port.is_enabled = false;
        port.reset = None;
        port.since = now;
        port.changes |= CONNECTION;
        if port.link.is_some() {
            port.is_connected = false;
            port.link = Some(Link::Detects);
        }
    }

    /// Tells the only device without an address its new one.
    pub fn set_address(&mut self, place: &[u8], address: u8, now: u64) -> Reply {
        let places = self.devices.keys();
        let places = places.filter(|place| self.is_reachable(place));
        let places: Vec<Place> = places.cloned().collect();
        // At USB 3, each packet goes to one place only.
        let is_super = |place: &Place| matches!(self.devices[place].speed, Speed::Super(_));
        let has_link = self.devices.contains_key(place) && is_super(&place.to_vec());
        let is_new = |other: &&Place| {
            let is_near = if has_link {
                *other == place
            } else {
                !is_super(other)
            };
            self.devices[*other].address == 0 && is_near
        };
        let new: Vec<&Place> = places.iter().filter(is_new).collect();
        assert!(new.len() < 2, "the devices at {new:?} all answer at 0");
        let others = places.iter().filter(|other| !has_link && !is_super(other));
        for other in others {
            assert_ne!(
                self.devices[other].address, address,
                "the device at {other:?} still has the address {address}"
            );
        }
        if new.first().is_none_or(|new| *new != place) || self.is_stuck(place, 0) {
            return Reply::Silent;
        }
        let device = self.device(place);
        assert!(
            has_link || now >= device.reset_at + 50 * MS,
            "the device at {place:?} needs 50 ms after its reset"
        );
        let setup = Setup {
            kind: 0,
            request: 5,
            value: u16::from(address),
            index: 0,
            length: 0,
        };
        device.requests.push(setup);
        let reply = device.fault(setup);
        let late = match &reply {
            None => Some(0),
            Some(Reply::Late(late, reply)) if matches!(**reply, Reply::Data(_)) => Some(*late),
            Some(_) => None,
        };
        if let Some(late) = late {
            device.address = address;
            device.addressed_at = now + late;
        }
        reply.unwrap_or(Reply::Data(Vec::new()))
    }

    /// Returns the place of the fast hub that translates for the device at this one, and its
    /// port.
    pub fn translator(&self, place: &[u8]) -> Option<(Place, u8)> {
        if !matches!(self.devices.get(place)?.speed, Speed::Full | Speed::Low) {
            return None;
        }
        (1..place.len()).rev().find_map(|length| {
            let hub = &place[..length];
            let is_fast = self.devices.get(hub)?.speed == Speed::High;
            is_fast.then(|| (hub.to_vec(), place[length]))
        })
    }

    /// Whether a translator still waits for an earlier request to this address.
    fn is_stuck(&mut self, place: &[u8], address: u8) -> bool {
        let Some((hub, _)) = self.translator(place) else {
            return false;
        };
        self.device(&hub).as_hub().stuck.contains(&(address, 0))
    }

    /// Remembers that a translator waits for an answer that never comes.
    pub fn get_stuck(&mut self, place: &[u8], address: u8) {
        if let Some((hub, _)) = self.translator(place) {
            let stuck = &mut self.device(&hub).as_hub().stuck;
            if !stuck.contains(&(address, 0)) {
                stuck.push((address, 0));
            }
        }
    }

    /// Passes a control request to the device at this place, if it has this address.
    pub fn control(&mut self, place: &[u8], address: u8, setup: Setup, now: u64) -> Reply {
        if !self.is_reachable(place)
            || self.device(place).address != address
            || self.is_stuck(place, address)
        {
            return Reply::Silent;
        }
        let device = self.device(place);
        assert!(
            now >= device.addressed_at + 10 * MS,
            "the device at {place:?} needs 10 ms after it has got its address"
        );
        device.requests.push(setup);
        let step = Step::of(setup);
        if matches!(device.kind, Kind::Stick(_))
            && matches!(step, Step::MassReset | Step::ClearHalt)
        {
            let place = place.to_vec();
            self.traffic.push(Traffic::Request { place, step });
        }
        let device = self.device(place);
        match device.fault(setup) {
            None => self.answer(place, setup, now),
            Some(Reply::Late(late, reply)) => {
                let reply = match *reply {
                    // It only takes longer.
                    Reply::Data(bytes) if bytes.is_empty() => self.answer(place, setup, now),
                    other => other,
                };
                Reply::Late(late, Box::new(reply))
            }
            Some(reply) => reply,
        }
    }

    fn answer(&mut self, place: &[u8], setup: Setup, now: u64) -> Reply {
        let device = self.device(place);
        let is_for_hub = matches!(device.kind, Kind::Hub(_)) && setup.kind & 0x60 == 0x20;
        if is_for_hub || matches!(setup.kind, 0x01 | 0x81) {
            self.hub(place, setup, now)
        } else {
            device.standard(setup, now)
        }
    }

    /// Answers a request that belongs to a hub, or to an interface.
    fn hub(&mut self, place: &[u8], setup: Setup, now: u64) -> Reply {
        let done = Reply::Data(Vec::new());
        let device = self.device(place);
        let is_configured = device.configured != 0;
        let Kind::Hub(hub) = &mut device.kind else {
            return Reply::Stall;
        };
        let count = hub.count;
        let wanted = usize::from(setup.length);
        let wait = u64::from(hub.power_good) * 2 * MS;
        match (setup.kind, setup.request) {
            (0xa0, 6) if setup.value >> 8 == 0x29 => {
                let bytes = usize::from(count) / 8 + 1;
                let length = u8::try_from(7 + 2 * bytes).unwrap();
                let think = hub.think << 5 | 1;
                let mut answer = vec![length, 0x29, count, think, 0, hub.power_good, 100];
                answer.resize(7 + bytes, 0);
                answer.resize(7 + 2 * bytes, 0xff);
                answer.truncate(wanted);
                return Reply::Data(answer);
            }
            _ if !is_configured => return Reply::Stall,
            (0x01, 11) => {
                if setup.index != 0 || setup.value > u16::from(hub.is_multi) {
                    return Reply::Stall;
                }
                hub.uses_multi = setup.value == 1;
                device.is_odd = false;
                device.is_halted = false;
                return done;
            }
            (0xa0, 0) => return Reply::Data(vec![0; wanted.min(4)]),
            (0x23, 8) => {
                let address = (setup.value >> 4 & 0x7f).to_le_bytes()[0];
                let endpoint = (setup.value & 15).to_le_bytes()[0];
                // USB 2.0, 11.24.2.3: 0 is for control requests, and 2 for bulk.
                assert!(
                    matches!(setup.value & 0x1800, 0 | 0x1000),
                    "only control requests and bulk need this"
                );
                assert_eq!(device.speed, Speed::High, "only a fast hub translates");
                if hub.uses_multi {
                    assert!((1..=u16::from(count)).contains(&setup.index));
                } else if !hub.is_multi {
                    assert_eq!(setup.index, 1, "this hub has only one translator");
                }
                hub.stuck.retain(|stuck| *stuck != (address, endpoint));
                return done;
            }
            _ => {}
        }
        let [port, high] = setup.index.to_le_bytes();
        if port == 0 || port > count || high != 0 {
            return Reply::Stall;
        }
        self.hub_port(&[place, &[port]].concat(), setup, now, wait)
    }

    /// Answers a request that belongs to a port of a hub.
    fn hub_port(&mut self, place: &Place, setup: Setup, now: u64, wait: u64) -> Reply {
        let state = self.ports.get_mut(place).unwrap();
        match (setup.kind, setup.request, setup.value) {
            (0xa3, 0, 0) => {
                state.shown = state.is_connected.then_some((now, state.since));
                state.looked = Some((now, state.is_connected.then_some(state.since)));
                let mut status = u16::from(state.is_connected);
                status |= u16::from(state.is_enabled) << 1;
                status |= u16::from(state.reset.is_some()) << 4;
                status |= u16::from(state.power.is_some()) << 8;
                if state.is_connected
                    && let Some(device) = self.devices.get(place)
                {
                    // Whether a device is fast, only the reset shows.
                    status |= match device.speed {
                        Speed::Low => 1 << 9,
                        Speed::High if state.is_enabled => 1 << 10,
                        _ => 0,
                    };
                }
                let mut bytes = [status.to_le_bytes(), state.changes.to_le_bytes()].concat();
                bytes.truncate(usize::from(setup.length));
                return Reply::Data(bytes);
            }
            (0x23, 3, 8) => self.set_power(place, true, now, wait),
            // Without power or a device, a hub ignores this.
            (0x23, 3, 4) if !state.is_connected => {}
            (0x23, 3, 4) => self.reset(place, now),
            (0x23, 1, 1) => self.disable(place),
            (0x23, 1, 8) => self.set_power(place, false, now, 0),
            (0x23, 1, change @ 16..=20) => state.changes &= !(1 << (change - 16)),
            (0x23, 1 | 3, 2 | 22) => {}
            _ => return Reply::Stall,
        }
        Reply::Data(Vec::new())
    }

    /// The ports of a hub that have changed, one bit for each.
    fn news(&self, place: &[u8]) -> Vec<u8> {
        let mut news = Vec::new();
        for (other, port) in &self.ports {
            if starts_with(other, place) && other.len() == place.len() + 1 {
                let number = usize::from(other[place.len()]);
                news.resize(news.len().max(number / 8 + 1), 0);
                news[number / 8] |= u8::from(port.changes != 0) << (number % 8);
            }
        }
        news
    }

    /// Since when the endpoint for interrupts of this device has something.
    pub fn packet_at(&self, place: &[u8]) -> Option<u64> {
        let device = self.devices.get(place)?;
        let is_working = matches!(device.kind, Kind::Hub(_)) && device.configured != 0;
        if is_working && self.news(place).iter().any(|byte| *byte != 0) {
            return Some(0);
        }
        device.packet_at()
    }

    /// Since when a bulk endpoint of this device can move something.
    pub fn bulk_at(&self, place: &[u8], way: Way) -> Option<u64> {
        match &self.devices.get(place)?.kind {
            Kind::Stick(stick) => stick.ready_at(way),
            _ => Some(0),
        }
    }

    /// Moves one packet through a bulk endpoint. `count` is the number of the packet.
    pub fn move_bulk(
        &mut self,
        place: &[u8],
        way: Way,
        address: u8,
        count: u8,
        bytes: &[u8],
        now: u64,
    ) -> Moved {
        let device = self.device(place);
        let is_honest = device.is_honest;
        if device.configured == 0 {
            assert!(!is_honest, "the device has no configuration");
            return Moved::Silent;
        }
        if let Kind::Stick(stick) = &mut device.kind {
            let side = match way {
                Way::Send => &stick.sending,
                Way::Receive => &stick.receiving,
            };
            if side.address == address {
                let (waited, taken) = (stick.is_waiting(), stick.packets.len());
                let moved = stick.work(way, count, bytes, now);
                let waits = stick.is_waiting();
                let bytes = match &moved {
                    // Also if the controller does not hear that it has arrived.
                    _ if way == Way::Send && stick.packets.len() > taken => bytes.to_vec(),
                    Moved::Packet(bytes) if way == Way::Receive => bytes.clone(),
                    _ => return moved,
                };
                let place = place.to_vec();
                self.traffic.push(Traffic::Packet {
                    place,
                    way,
                    bytes,
                    waited,
                    waits,
                });
                return moved;
            }
        }
        assert!(!is_honest, "the endpoint {address:#x} is not described");
        Moved::Silent
    }

    /// Asks an endpoint for interrupts. `is_odd` says which packet the controller expects next.
    /// Returns `None` if there is nothing, or if the packet is thrown away as one that has come
    /// already.
    pub fn poll(&mut self, place: &[u8], endpoint: u8, is_odd: bool, now: u64) -> Option<Packet> {
        let news = self.news(place);
        let device = self.device(place);
        if device.endpoint != endpoint {
            assert!(!device.is_honest, "this endpoint is not described");
            return Some(Packet::Silent);
        }
        assert_ne!(device.configured, 0, "the device has no configuration");
        if device.is_halted {
            return Some(Packet::Stall);
        }
        let packet = match (device.queue.pop_front(), &mut device.kind) {
            (Some(packet), _) => packet,
            (None, Kind::Hub(_)) if news.iter().any(|byte| *byte != 0) => Packet::Data(news),
            (None, Kind::Keyboard(keyboard)) => {
                let idle = keyboard.idle.filter(|_| keyboard.again <= now)?;
                keyboard.again = now + idle;
                let mut bytes = keyboard.last.clone();
                if !keyboard.is_boot {
                    bytes.insert(0, 1);
                }
                Packet::Data(bytes)
            }
            _ => return None,
        };
        match packet {
            Packet::Stall => device.is_halted = true,
            Packet::Data(_) => {
                let is_expected = device.is_odd == is_odd;
                device.is_odd = !device.is_odd;
                if !is_expected {
                    return None;
                }
            }
            Packet::Silent => {}
        }
        Some(packet)
    }
}
