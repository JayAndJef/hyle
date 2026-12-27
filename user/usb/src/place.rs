//! What the driver and the controller keep for each device: a Page of RAM, a slot, and its
//! endpoints. All sections named here are of xHCI 1.2.
//!
//! A place outlives its device: it is free again only when the controller has forgotten the
//! device, because it can use the RAM until then.

use crate::descriptors::{Bulk, Endpoint, HubFacts, Pair};
use crate::hardware::Service;
use crate::path::Path;
use crate::pipe::{Clearing, Flow, Halt, Pipe};
use crate::ram::{Frame, Ram, halves};
use crate::trouble::Fault;

/// Where the controller writes what it knows about the device (section 6.2.1). The first byte of
/// the Page.
const CONTEXT: u16 = 0;
/// How many times 4 bytes that can take.
const CONTEXT_WORDS: usize = 32 * 64 / 4;
/// Where the ring for endpoint 0 starts, and how many entries it has without the last one.
const CONTROL_RING: (u16, u16) = (2_048, 15);
/// The same for reports.
const REPORT_RING: (u16, u16) = (2_304, 15);
/// Where the answers to requests go, apart from configurations.
const ANSWERS: u16 = 2_560;
/// Where the reports go.
const REPORTS: u16 = 3_584;
/// The ring for what a stick sends, behind the 64 bytes of a report. It ends before a new Page.
const RECEIVE_RING: (u16, u16) = (3_648, 13);
/// The ring for what goes to a stick.
const SEND_RING: (u16, u16) = (3_872, 13);
/// How many bytes an entry of a stick moves on average. Section 4.14.1.1 suggests this number.
const AVERAGE: u32 = 3_072;

/// The number of endpoint 0 for the controller (section 4.5.1).
const CONTROL: u8 = 1;

/// An endpoint of a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    /// Endpoint 0, which takes requests.
    Control,
    /// The endpoint that reports keys, or changes at a hub.
    Reports,
    /// The endpoint of a stick towards the computer.
    Receive,
    /// The endpoint towards the stick.
    Send,
}

impl Side {
    /// All of them, in the order in which they get their commands.
    pub(crate) const ALL: [Self; 4] = [Self::Control, Self::Reports, Self::Receive, Self::Send];

    /// Returns whether it moves data for a stick.
    pub(crate) const fn is_bulk(self) -> bool {
        matches!(self, Self::Receive | Self::Send)
    }
}

/// A command to the controller, which belongs to one place (section 4.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Order {
    /// Gives the device a slot.
    TakeSlot,
    /// Forgets the device.
    LeaveSlot,
    /// Gives the device an address.
    SetAddress,
    /// Changes how long a packet of endpoint 0 can be.
    SetPacketSize,
    /// Begins to use all endpoints apart from endpoint 0.
    AddEndpoints,
    /// Resets an endpoint after an error.
    Reset(Side),
    /// Stops an endpoint.
    Stop(Side),
    /// Drops an endpoint and adds it again.
    Renew(Side),
    /// Sets where an endpoint goes on.
    Move(Side),
}

/// What the device is waiting for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Work {
    /// For nothing.
    None,
    /// For this command. The controller may not have it yet.
    Order(Order),
    /// For the answer to a request.
    Request,
    /// It is over. A request has brought this many bytes.
    Done(Result<u32, Fault>),
}

/// Who uses a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Use {
    /// Nobody.
    Free,
    /// A device.
    Taken,
    /// Nobody any more, but the controller has not forgotten the device yet. The number says how
    /// often that command was given up.
    Leaving(u8),
}

/// The fast hub before a slow device. It talks to the device on its behalf (section 4.3.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Translator {
    /// Where the hub is.
    pub(crate) hub: Path,
    /// Its slot.
    pub(crate) slot: u8,
    /// The port of this hub behind which the device is.
    pub(crate) port: u8,
}

/// A place for a device.
#[derive(Debug)]
pub(crate) struct Place {
    /// Its Page.
    pub(crate) frame: Frame,
    /// Who uses it.
    pub(crate) usage: Use,
    /// The number that the controller has given to the device. 0 if it has none.
    pub(crate) slot: u8,
    /// Endpoint 0.
    pub(crate) control: Pipe,
    /// The endpoint for reports.
    pub(crate) reports: Pipe,
    /// The endpoint of a stick towards the computer.
    receive: Pipe,
    /// The endpoint towards the stick.
    send: Pipe,
    /// What the device is waiting for.
    pub(crate) work: Work,
    /// The endpoint for reports, and what kind of hub the device is if it is one.
    pub(crate) reporter: Option<(Endpoint, Option<HubFacts>)>,
    /// The two endpoints if it is a stick.
    pub(crate) pair: Option<Pair>,
    /// The server whose data the endpoints of the stick have moved, if they have moved any. A device
    /// that changes to the other server after that gets another place.
    pub(crate) data: Option<Service>,
    /// The endpoint whose halt the device is asked to end.
    pub(crate) resuming: Option<Side>,
    /// Whether the last request has asked for a configuration. Its answer goes to RAM that all devices
    /// share.
    pub(crate) has_shared_answer: bool,
    /// Whether an endpoint cannot be used any more.
    pub(crate) is_broken: bool,
    /// Whether that is so because the controller did not stop an endpoint.
    pub(crate) is_stuck: bool,
    /// The hub that talks to it, if it is slow and the hub is fast.
    pub(crate) translator: Option<Translator>,
    /// Whether the controller has got the command that gives the device an address. Whatever came of
    /// it, the device may have that address.
    pub(crate) may_have_address: bool,
    /// While nobody uses the place any more: the port that must be off before the controller
    /// forgets the device. Otherwise the device could still answer at its address, and the
    /// controller gives that to the next one.
    pub(crate) open_port: Option<Path>,
}

impl Place {
    /// Makes one from a Page that is full of zeros.
    pub(crate) fn new(ram: &Ram, frame: Frame) -> Self {
        Self {
            frame,
            usage: Use::Free,
            slot: 0,
            control: Pipe::new(ram, frame, CONTROL_RING, CONTROL),
            reports: Pipe::new(ram, frame, REPORT_RING, 0),
            receive: Pipe::new(ram, frame, RECEIVE_RING, 0),
            send: Pipe::new(ram, frame, SEND_RING, 0),
            work: Work::None,
            reporter: None,
            pair: None,
            data: None,
            resuming: None,
            has_shared_answer: false,
            is_broken: false,
            is_stuck: false,
            translator: None,
            may_have_address: false,
            open_port: None,
        }
    }

    /// Gives it to a device. The controller has forgotten the last one, so all of the Page belongs
    /// to the driver.
    pub(crate) fn take(&mut self, ram: &Ram, translator: Option<Translator>) {
        self.usage = Use::Taken;
        self.slot = 0;
        for side in Side::ALL {
            self.pipe_mut(side).begin_anew(ram);
        }
        self.work = Work::None;
        self.reporter = None;
        self.pair = None;
        self.data = None;
        self.resuming = None;
        self.has_shared_answer = false;
        self.is_broken = false;
        self.is_stuck = false;
        self.translator = translator;
        self.may_have_address = false;
        self.open_port = None;
    }

    /// Notes that the device does not use it any more. If a port is given, the device is still there,
    /// and hears everything until this port is off.
    pub(crate) fn leave(&mut self, open_port: Option<Path>) {
        self.open_port = open_port.filter(|_| self.may_have_address);
        self.usage = Use::Leaving(0);
        self.work = Work::None;
        self.resuming = None;
        for side in Side::ALL {
            self.pipe_mut(side).give_up();
        }
    }

    /// Returns whether the controller can still use the RAM for the data of this server, because of
    /// this device.
    pub(crate) fn uses_data(&self, service: Service) -> bool {
        let is_unknown = self.is_broken && self.slot != 0;
        self.usage != Use::Free
            && self.data == Some(service)
            && (is_unknown || self.receive.uses_ram() || self.send.uses_ram())
    }

    /// Returns whether the controller can still write a configuration into the RAM for that, because
    /// of this device.
    pub(crate) fn uses_shared_answer(&self) -> bool {
        let is_unknown = self.is_broken && self.slot != 0;
        self.usage != Use::Free && self.has_shared_answer && (is_unknown || self.control.uses_ram())
    }

    /// Returns whether the device can take a request that no step has asked for.
    pub(crate) fn can_ask(&self) -> bool {
        self.control.is_idle() && self.work == Work::None && self.resuming.is_none()
    }

    /// Returns whether nobody uses it any more, but the controller may.
    pub(crate) const fn is_leaving(&self) -> bool {
        matches!(self.usage, Use::Leaving(_))
    }

    /// Returns an endpoint.
    pub(crate) const fn pipe(&self, side: Side) -> &Pipe {
        match side {
            Side::Control => &self.control,
            Side::Reports => &self.reports,
            Side::Receive => &self.receive,
            Side::Send => &self.send,
        }
    }

    /// Returns an endpoint, to change it.
    pub(crate) const fn pipe_mut(&mut self, side: Side) -> &mut Pipe {
        match side {
            Side::Control => &mut self.control,
            Side::Reports => &mut self.reports,
            Side::Receive => &mut self.receive,
            Side::Send => &mut self.send,
        }
    }

    /// Notes which endpoints the device has, for reports or for a stick.
    pub(crate) fn set_endpoints(
        &mut self,
        reporter: Option<(Endpoint, Option<HubFacts>)>,
        pair: Option<Pair>,
    ) {
        self.reporter = reporter;
        self.reports.index = reporter.map_or(0, |(endpoint, _)| endpoint.index());
        self.pair = pair;
        (self.receive.index, self.send.index) = pair.map_or((0, 0), Pair::indexes);
    }

    /// Returns the endpoint with this number for the controller.
    pub(crate) fn side(&self, index: u8) -> Option<Side> {
        let mut sides = Side::ALL.into_iter();
        sides.find(|side| index != 0 && self.pipe(*side).index == index)
    }

    /// Returns what comes next for an endpoint that stands still. `None` if it does not, or if
    /// nobody needs it.
    pub(crate) fn next_flow(&self, side: Side) -> Option<Flow> {
        let pipe = self.pipe(side);
        let Flow::Still = pipe.flow else {
            return None;
        };
        let is_unused = self.is_leaving() || self.is_broken;
        let keeps = self.translator.is_some() && !pipe.progress.is_forgotten;
        if side == Side::Control {
            // The hub hears of it only after the reset (section 4.6.8).
            return match pipe.reset() {
                Some(reset) => Some(reset),
                None if keeps => Some(Flow::Forget),
                None => (!is_unused).then_some(Flow::Move),
            };
        }
        // The hub has the last job of a stick too (section 4.6.8).
        if side.is_bulk() && keeps {
            return Some(Flow::Forget);
        }
        let is_wanted = !side.is_bulk() || pipe.clearing == Clearing::Wanted;
        if is_unused || !is_wanted {
            return None;
        }
        if !pipe.progress.is_resumed {
            return Some(Flow::Resume);
        }
        // The command "Reset Endpoint" does not work without an error (section 4.6.8).
        let next = pipe.reset();
        Some(next.unwrap_or(if pipe.progress.is_reset {
            Flow::Move
        } else {
            Flow::Renew
        }))
    }

    /// Returns the command that an endpoint, the device or its end needs next.
    pub(crate) fn next_order(&self) -> Option<Order> {
        if self.usage == Use::Free {
            return None;
        }
        for side in Side::ALL {
            match self.pipe(side).flow {
                Flow::Reset(_) => return Some(Order::Reset(side)),
                Flow::Stop(_) => return Some(Order::Stop(side)),
                // The rest means nothing for a device that is gone.
                Flow::Renew if !self.is_leaving() => return Some(Order::Renew(side)),
                Flow::Move if !self.is_leaving() => return Some(Order::Move(side)),
                // The hub is needed before the controller forgets the device.
                Flow::Forget if self.is_leaving() => return None,
                _ if self.is_leaving() && self.next_flow(side).is_some() => return None,
                _ => {}
            }
        }
        match (self.usage, self.work) {
            (Use::Leaving(_), _) if self.slot != 0 && self.open_port.is_none() => {
                Some(Order::LeaveSlot)
            }
            (Use::Taken, Work::Order(order)) => Some(order),
            _ => None,
        }
    }

    /// Notes that an endpoint does not stop, so nobody can use it any more. Only the hub must
    /// still forget the job.
    pub(crate) fn give_up_pipe(&mut self, side: Side) {
        self.is_broken = true;
        self.is_stuck = true;
        self.pipe_mut(side).stand_still(Halt::Stopped);
    }

    /// Returns where the answers to requests go, for the controller.
    pub(crate) fn answers(&self, ram: &Ram) -> u64 {
        ram.address(self.frame, ANSWERS)
    }

    /// Returns where the reports go, for the controller.
    pub(crate) fn report_buffer(&self, ram: &Ram) -> u64 {
        ram.address(self.frame, REPORTS)
    }

    /// Copies the start of the last answer.
    pub(crate) fn answer(&self, ram: &Ram, bytes: &mut [u8]) {
        ram.copy(self.frame, ANSWERS, bytes);
    }

    /// Copies the start of the last report.
    pub(crate) fn report(&self, ram: &Ram, bytes: &mut [u8]) {
        ram.copy(self.frame, REPORTS, bytes);
    }

    /// Clears what the controller knows about the last device, and returns the address of this
    /// part. The slot is new, so all of it belongs to the driver (section 6.2.1).
    pub(crate) fn clear_context(&self, ram: &Ram) -> u64 {
        ram.clear(self.frame, CONTEXT, CONTEXT_WORDS);
        ram.address(self.frame, CONTEXT)
    }

    /// Returns the address of the device on its bus (section 6.2.2, table 6-7).
    pub(crate) fn address(&self, ram: &Ram) -> u8 {
        let [address, ..] = ram.read(self.frame, CONTEXT + 12).to_le_bytes();
        address
    }
}

/// What the controller must know about a device to give it an address or to add an endpoint.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Facts {
    /// Where it is.
    pub(crate) path: Path,
    /// The number of its speed.
    pub(crate) speed: u8,
    /// How long a packet of endpoint 0 can be.
    pub(crate) packet: u16,
    /// Whether it is as fast as USB 2.0 can be.
    pub(crate) is_fast: bool,
}

/// The Page with what a command says about a device (the "Input Context", section 6.2.5).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Input {
    /// The Page.
    pub(crate) frame: Frame,
    /// How many bytes a context has: 32 or 64.
    pub(crate) size: u16,
}

impl Input {
    /// Writes the contexts with these numbers, and says that they count. All others are 0. `dropped`
    /// has a bit for each endpoint that the controller drops first. It has no command now.
    fn write(self, ram: &Ram, dropped: u32, contexts: &[(u8, [u32; 5])]) {
        // The first one says which others count, so all of them are one further.
        ram.clear(self.frame, 0, usize::from(33 * self.size / 4));
        let mut added = 0;
        for (number, words) in contexts {
            added |= 1 << number;
            let place = (u16::from(*number) + 1) * self.size;
            ram.write_all(self.frame, place, words);
        }
        ram.write_all(self.frame, 0, &[dropped, added]);
    }

    /// Describes a new device with its endpoint 0 (section 4.6.5).
    pub(crate) fn describe_device(self, ram: &Ram, place: &Place, facts: Facts) {
        let slot = slot_context(place, facts, CONTROL, None);
        let control = control_context(ram, place, facts.packet);
        self.write(ram, 0, &[(0, slot), (CONTROL, control)]);
    }

    /// Describes endpoint 0 with another length of its packets (section 4.6.7).
    pub(crate) fn describe_packets(self, ram: &Ram, place: &Place, packet: u16) {
        self.write(ram, 0, &[(CONTROL, control_context(ram, place, packet))]);
    }

    /// Describes the endpoints of a device apart from endpoint 0, and what kind of hub it is if it
    /// is one (section 4.6.6). With `only`, it describes this one, which the controller drops
    /// first. `None` if the device has no such endpoints.
    pub(crate) fn describe_endpoints(
        self,
        ram: &Ram,
        place: &Place,
        facts: Facts,
        only: Option<Side>,
    ) -> Option<()> {
        let dropped = only.map_or(0, |side| 1 << place.pipe(side).index);
        let Some(pair) = place.pair else {
            self.describe_reports(ram, place, facts, place.reporter?, dropped);
            return Some(());
        };
        let (receive, send) = pair.indexes();
        let slot = slot_context(place, facts, receive.max(send), None);
        let is_in = |side| only.is_none_or(|only| only == side);
        let receive = is_in(Side::Receive)
            .then(|| (receive, bulk_context(ram, &place.receive, pair.receive)));
        let send = is_in(Side::Send).then(|| (send, bulk_context(ram, &place.send, pair.send)));
        match (receive, send) {
            (Some(receive), Some(send)) => self.write(ram, dropped, &[(0, slot), receive, send]),
            (Some(endpoint), None) | (None, Some(endpoint)) => {
                self.write(ram, dropped, &[(0, slot), endpoint]);
            }
            (None, None) => return None,
        }
        Some(())
    }

    /// The same for the endpoint for reports. `dropped` has the bits of what the controller drops
    /// first.
    fn describe_reports(
        self,
        ram: &Ram,
        place: &Place,
        facts: Facts,
        (endpoint, hub): (Endpoint, Option<HubFacts>),
        dropped: u32,
    ) {
        let index = endpoint.index();
        let slot = slot_context(place, facts, index, hub);
        let [low, high] = halves(place.reports.ring.position(ram));
        // Tables 6-8 to 6-11: the interval, 3 attempts, the type 7 for interrupts towards the
        // computer, the packets, and how many bytes come each time and at most.
        let burst = u32::from(endpoint.burst);
        let packet = u32::from(endpoint.packet);
        let reports = [
            u32::from(endpoint.interval) << 16,
            3 << 1 | 7 << 3 | burst << 8 | packet << 16,
            low,
            high,
            u32::from(endpoint.report_size()) | (packet * (burst + 1)) << 16,
        ];
        self.write(ram, dropped, &[(0, slot), (index, reports)]);
    }
}

/// Describes the device as a whole (section 6.2.2). `last` is the number of its last endpoint.
fn slot_context(place: &Place, facts: Facts, last: u8, hub: Option<HubFacts>) -> [u32; 5] {
    let translator = place.translator;
    let mut first = facts.path.route() | u32::from(facts.speed) << 20 | u32::from(last) << 27;
    let mut second = u32::from(facts.path.root()) << 16;
    let mut third = translator.map_or(0, |translator| {
        u32::from(translator.slot) | u32::from(translator.port) << 8
    });
    if let Some(hub) = hub {
        // Bit 25 would mean that each port has a translator of its own. The driver never asks a
        // hub for that.
        first |= 1 << 26;
        second |= u32::from(hub.ports) << 24;
        if facts.is_fast {
            third |= u32::from(hub.think_time) << 16;
        }
    }
    [first, second, third, 0, 0]
}

/// Describes endpoint 0 (section 6.2.3): 3 attempts, the type 4, the packets, where its ring goes
/// on, and 8 bytes on average, as section 4.14.1.1 wants it.
fn control_context(ram: &Ram, place: &Place, packet: u16) -> [u32; 5] {
    let [low, high] = halves(place.control.ring.position(ram));
    [0, 3 << 1 | 4 << 3 | u32::from(packet) << 16, low, high, 8]
}

/// Describes an endpoint of a stick (section 6.2.3): 3 attempts, the type 2 towards the stick and 6
/// towards the computer, how many packets can follow at once, the packets, and where its ring goes
/// on.
fn bulk_context(ram: &Ram, pipe: &Pipe, bulk: Bulk) -> [u32; 5] {
    let [low, high] = halves(pipe.ring.position(ram));
    // The number of the endpoint is odd towards the computer.
    let kind = if pipe.index & 1 == 0 { 2 } else { 6 };
    let packets = u32::from(bulk.burst) << 8 | u32::from(bulk.packet) << 16;
    [0, 3 << 1 | kind << 3 | packets, low, high, AVERAGE]
}
