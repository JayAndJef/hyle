//! Everything behind the ports of the controller: hubs, keyboards and other devices on paper, as
//! "Universal Serial Bus 2.0" and "Device Class Definition for Human Interface Devices 1.11"
//! describe them. They notice what a real one would suffer from.

use std::collections::{BTreeMap, VecDeque};

/// One thousandth of a second, in microseconds.
pub const MS: u64 = 1_000;

/// Where a device is: the port of the controller, and those of the hubs behind it.
pub type Place = Vec<u8>;

/// How a port has changed, as in `wPortChange` of a hub.
const CONNECTION: u16 = 1;
const RESET: u16 = 1 << 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Full,
    Low,
    High,
}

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
    /// All requests so far.
    pub requests: Vec<Setup>,
    /// How often it has been reset.
    pub resets: usize,
}

/// Returns the description of an endpoint for interrupts towards the computer.
pub fn endpoint(address: u8, packet: u16, interval: u8) -> Vec<u8> {
    let [low, high] = packet.to_le_bytes();
    vec![7, 5, address, 3, low, high, interval]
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
            requests: Vec::new(),
            resets: 0,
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
            Kind::Other => {}
        }
    }

    fn unconfigure(&mut self) {
        self.configured = 0;
        self.is_halted = false;
        self.is_odd = false;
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
            (0x80, 6) if setup.value == 0x0200 => cut(&self.configuration),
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
                if setup.index != u16::from(self.endpoint) {
                    return Reply::Stall;
                }
                self.is_halted = false;
                self.is_odd = false;
                Reply::Data(Vec::new())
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

/// A port, of the controller or of a hub.
#[derive(Clone, Debug, Default)]
pub struct Port {
    /// Since when its power is good.
    power: Option<u64>,
    /// Whether it shows a device.
    pub is_connected: bool,
    /// Since when it does or does not.
    since: u64,
    pub is_enabled: bool,
    /// When the reset ends that goes on.
    pub reset: Option<u64>,
    pub changes: u16,
}

impl Port {
    pub fn has_power(&self) -> bool {
        self.power.is_some()
    }

    /// When something happens at it by itself.
    fn due(&self, is_there: bool) -> Option<u64> {
        let power = self.power?;
        if self.reset.is_some() {
            return self.reset;
        }
        (is_there != self.is_connected).then_some(power)
    }
}

/// The devices and all ports.
#[derive(Debug, Default)]
pub struct Bus {
    pub devices: BTreeMap<Place, Device>,
    pub ports: BTreeMap<Place, Port>,
    /// How long a port needs for a reset, and whether it never ends.
    pub reset_time: u64,
    pub is_reset_stuck: bool,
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

    pub fn set_power(&mut self, place: &[u8], is_on: bool, good: u64) {
        let port = self.ports.get_mut(place).unwrap();
        if !is_on {
            *port = Port::default();
            self.forget_behind(place);
        } else if port.power.is_none() {
            port.power = Some(good);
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

    /// Begins to reset the device at a port.
    pub fn reset(&mut self, place: &[u8], now: u64) {
        let is_stuck = self.is_reset_stuck;
        let time = self.reset_time;
        let port = self.ports.get_mut(place).unwrap();
        if port.reset.is_some() {
            return;
        }
        // The driver may not know yet that nobody is there any more.
        assert!(
            !port.is_connected || now >= port.since + 100 * MS,
            "at {now}, the device at {place:?} was not connected for 100 ms, but since {}",
            port.since
        );
        port.is_enabled = false;
        port.reset = Some(if is_stuck { u64::MAX } else { now + time });
    }

    pub fn disable(&mut self, place: &[u8]) {
        self.ports.get_mut(place).unwrap().is_enabled = false;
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
            if port.reset.take().is_some() {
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
    }

    /// Tells the only device without an address its new one.
    pub fn set_address(&mut self, place: &[u8], address: u8, now: u64) -> Reply {
        let places = self.devices.keys();
        let places = places.filter(|place| self.is_reachable(place));
        let places: Vec<Place> = places.cloned().collect();
        let is_new = |place: &&Place| self.devices[*place].address == 0;
        let new: Vec<&Place> = places.iter().filter(is_new).collect();
        assert!(new.len() < 2, "the devices at {new:?} all answer at 0");
        for other in &places {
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
            now >= device.reset_at + 50 * MS,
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
        if self.devices.get(place)?.speed == Speed::High {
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
        let good = now + u64::from(hub.power_good) * 2 * MS;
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
                assert_eq!(setup.value & 0x1800, 0, "only control requests need this");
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
        self.hub_port(&[place, &[port]].concat(), setup, now, good)
    }

    /// Answers a request that belongs to a port of a hub.
    fn hub_port(&mut self, place: &Place, setup: Setup, now: u64, good: u64) -> Reply {
        let state = self.ports.get_mut(place).unwrap();
        match (setup.kind, setup.request, setup.value) {
            (0xa3, 0, 0) => {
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
            (0x23, 3, 8) => self.set_power(place, true, good),
            // Without power or a device, a hub ignores this.
            (0x23, 3, 4) if !state.is_connected => {}
            (0x23, 3, 4) => self.reset(place, now),
            (0x23, 1, 1) => self.disable(place),
            (0x23, 1, 8) => self.set_power(place, false, 0),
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
