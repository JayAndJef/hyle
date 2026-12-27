//! Sticks: offering them to the servers for devices, and carrying out the orders of both
//! (`docs/spec/usb-devices.md`).
//!
//! **The driver never waits here.** An order is something that the driver remembers, like a request
//! or a command. Each event, and each time that is over, brings it one step further. Meanwhile
//! everything else goes on.
//!
//! **The two servers never wait for each other.** Each one has an order in progress of its own,
//! with a time limit, a buffer, and RAM for the data. Only the queue for commands to the controller
//! is the same for both.
//!
//! **The controller writes only to RAM of the driver.** The buffer of a server lies in memory that
//! the root program does not give to a device. So the driver copies the data between the two. Each
//! server has only one order at a time, so one area of 16 Pages is enough for all of its sticks.

use alloc::vec::Vec;

use protocol::usb_devices::{Answer, BUFFER_PAGES, Ending, Order, Request, Task};
use protocol::{Error, Failure};

use crate::device::{Device, State, Stick};
use crate::driver::{Usb, data_of};
use crate::hardware::{Hardware, Service, Signals};
use crate::path::Path;
use crate::pipe::{Clearing, Flow};
use crate::place::{Side, Work};
use crate::ram::Ram;
use crate::request::Request as ToDevice;
use crate::timer::Timer;
use crate::trouble::Fault;

/// How many Pages the data of an order needs.
pub(crate) const DATA_PAGES: u16 = BUFFER_PAGES as u16;

/// How long the driver waits until it looks for a server again, in thousandths of a second.
const RETRY_TIME: u32 = 1_000;
/// How often `usb-devices` may end while it has the same device.
const MOST_ENDS: u8 = 2;
/// How often one call of [`Usb::handle`] asks each server for an order. So a server that gives out nonsense
/// without end does not keep the program from its keyboards.
const MOST_FETCHES: u8 = 16;
/// How many bytes the driver copies at once. They lie on its stack.
const COPIED: usize = 1_024;

/// How far an order has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// This endpoint moves so many bytes.
    Move(Side, u32),
    /// The stick must reset the part that carries out commands. The flag says that it has the
    /// request.
    Reset(bool),
    /// This endpoint is cleared.
    Clear(Side),
}

/// An order that the driver carries out.
#[derive(Clone, Copy, Debug)]
struct Current {
    /// The number of the order.
    number: u64,
    /// Where the device is.
    path: Path,
    /// The number of its place.
    place: usize,
    /// What to do.
    task: Task,
    /// Until when. `None` after that.
    timer: Option<Timer>,
    /// How far it has come.
    stage: Stage,
    /// What has gone wrong.
    fault: Option<Fault>,
    /// How many bytes all parts before this one have moved.
    moved: u32,
}

/// The connection to a server for devices, and its order.
#[derive(Debug)]
pub(crate) struct Server {
    /// Whether the driver is connected to a server.
    is_connected: bool,
    /// Whether this server has ended, and the driver has not acted on that yet.
    has_ended: bool,
    /// When the driver looks for a server again.
    pub(crate) retry: Option<Timer>,
    /// Whether the server can have an order that the driver has not fetched. Its signal sets this,
    /// and only an answer without an order ends it.
    has_order: bool,
    /// Whether a stick can be offered now. Between two offers, the driver hears its signals. If the
    /// server has ended because of the first stick, the second one has nothing to do with that.
    can_offer: bool,
    /// How often the driver may still ask for an order in this call.
    fetches: u8,
    /// The order in progress.
    current: Option<Current>,
}

impl Server {
    /// Is not connected yet.
    const fn new() -> Self {
        Self {
            is_connected: false,
            has_ended: false,
            retry: None,
            has_order: false,
            can_offer: true,
            fetches: 0,
            current: None,
        }
    }
}

/// Both servers.
#[derive(Debug)]
pub(crate) struct Sticks {
    /// `usb-disks`. `None` without the setting `disks`, and as soon as that server is not there or
    /// has ended. The driver never asks for it again.
    disks: Option<Server>,
    /// `usb-devices`.
    pub(crate) devices: Server,
    /// The number of the last device that the driver has offered, to whichever server.
    last: u64,
}

impl Sticks {
    /// Is not connected yet. `disks` says whether `usb-disks` comes first.
    pub(crate) fn new(disks: bool) -> Self {
        Self {
            disks: disks.then(Server::new),
            devices: Server::new(),
            last: 0,
        }
    }

    /// Returns a server, unless the driver does not use it.
    const fn server(&self, service: Service) -> Option<&Server> {
        match service {
            Service::Disks => self.disks.as_ref(),
            Service::Devices => Some(&self.devices),
        }
    }

    /// The same, to change it.
    const fn server_mut(&mut self, service: Service) -> Option<&mut Server> {
        match service {
            Service::Disks => self.disks.as_mut(),
            Service::Devices => Some(&mut self.devices),
        }
    }

    /// Returns those that the driver uses.
    fn servers_mut(&mut self) -> impl Iterator<Item = &mut Server> {
        self.disks.iter_mut().chain([&mut self.devices])
    }

    /// Returns the order in progress of a server, to change it.
    fn current_mut(&mut self, service: Service) -> Option<&mut Current> {
        self.server_mut(service)?.current.as_mut()
    }

    /// Returns the time of the order in progress for the stick with this place.
    pub(crate) fn order_timer(&self, place: usize) -> Option<Timer> {
        let servers = self.disks.iter().chain([&self.devices]);
        let mut orders = servers.filter_map(|server| server.current);
        orders.find(|order| order.place == place)?.timer
    }

    /// Returns the times of all orders in progress, to change them.
    pub(crate) fn order_timers_mut(&mut self) -> impl Iterator<Item = &mut Timer> {
        self.servers_mut()
            .filter_map(|server| server.current.as_mut()?.timer.as_mut())
    }

    /// Returns which server gets a stick next that none has.
    const fn next_for(&self, device: &Device) -> Service {
        if self.disks.is_some() && !device.skips_disks {
            Service::Disks
        } else {
            Service::Devices
        }
    }
}

impl<H: Hardware, C> Usb<H, C> {
    /// Notes what the servers for devices have signalled.
    pub(crate) fn hear_servers(&mut self, signals: Signals) {
        for service in Service::ALL {
            let signals = signals.of(service);
            if let Some(server) = self.sticks.server_mut(service) {
                server.fetches = MOST_FETCHES;
                server.can_offer = true;
                server.has_order |= signals.has_order && server.is_connected;
                server.has_ended |= signals.has_ended && server.is_connected;
            }
        }
    }

    /// Returns whether there can be orders, or sticks to offer, that the driver has only put off.
    pub(crate) fn has_put_off(&self) -> bool {
        Service::ALL.into_iter().any(|service| {
            let server = self.sticks.server(service);
            server.is_some_and(|server| {
                let has_orders =
                    server.has_order && server.fetches == 0 && server.current.is_none();
                let has_sticks = !server.can_offer && self.next_stick(service).is_some();
                server.is_connected && (has_orders || has_sticks)
            })
        })
    }

    /// Returns a stick that this server gets next.
    fn next_stick(&self, service: Service) -> Option<Device> {
        let is_new = |device: &&Device| {
            matches!(device.state, State::Stick(Stick { owner: None }))
                && self.sticks.next_for(device) == service
        };
        self.devices.iter().find(is_new).copied()
    }

    /// Does what the sticks of a server need now. Returns whether something has changed.
    pub(crate) fn tend_server(&mut self, service: Service, now: u64) -> bool {
        let Some(server) = self.sticks.server(service) else {
            return false;
        };
        if server.has_ended {
            self.lose_server(service);
            return true;
        }
        let new = self.next_stick(service);
        if !server.is_connected {
            // Without a server, it has no stick either.
            if new.is_none() {
                if let Some(server) = self.sticks.server_mut(service) {
                    server.retry = None;
                }
                return false;
            }
            return self.find_server(service, now);
        }
        if let Some(device) = new.filter(|_| server.can_offer) {
            let is_running = self.hardware.is_running(service);
            if let Some(server) = self.sticks.server_mut(service) {
                server.can_offer = false;
                server.has_ended = !is_running;
            }
            if is_running {
                self.offer(service, &device);
            }
            return true;
        }
        if let Some(current) = server.current {
            return self.go_on_with_order(service, current, now);
        }
        // The controller can still use the RAM for an order whose device is gone.
        let uses_data = self.places.iter().any(|place| place.uses_data(service));
        if !server.has_order || server.fetches == 0 || uses_data {
            return false;
        }
        if let Some(server) = self.sticks.server_mut(service) {
            server.fetches -= 1;
        }
        self.fetch_order(service);
        true
    }

    /// Looks for a server, if it is time for that. Returns whether it was. If `usb-disks` is not
    /// there, the driver goes on without it.
    fn find_server(&mut self, service: Service, now: u64) -> bool {
        let is_early = |timer| !self.is_over(timer, now);
        let retry = self.sticks.server(service).and_then(|server| server.retry);
        if retry.is_some_and(is_early) {
            return false;
        }
        let is_connected = self.hardware.connect_devices(service).is_ok();
        if !is_connected && service == Service::Disks {
            self.give_disks_up();
            return true;
        }
        let retry = (!is_connected).then(|| self.begin(RETRY_TIME));
        if let Some(server) = self.sticks.server_mut(service) {
            server.is_connected = is_connected;
            server.retry = retry;
        }
        true
    }

    /// Says to `usb-disks` that the driver has looked at everything. Connects to it first if no
    /// stick has led to that yet.
    pub(crate) fn say_looked(&mut self, now: u64) {
        let is_connected = |server: &Server| server.is_connected;
        if !self.sticks.disks.as_ref().is_some_and(is_connected) {
            self.find_server(Service::Disks, now);
        }
        // If the server has ended, that is noted. Nothing else that it can answer matters.
        let _ = self.ask_server(Service::Disks, Request::Looked);
    }

    /// Goes on without `usb-disks`, and never asks for it again.
    fn give_disks_up(&mut self) {
        self.sticks.disks = None;
        self.looking = None;
        self.patience = None;
    }

    /// Asks a server, and notes if it has ended.
    fn ask_server(&mut self, service: Service, request: Request) -> Result<Answer, Failure> {
        let gone = Failure::Error(Error::Gone);
        let server = self.sticks.server_mut(service);
        let server = server.filter(|server| server.is_connected && !server.has_ended);
        let Some(server) = server else {
            return Err(gone);
        };
        let result = self.hardware.ask_devices(service, request);
        server.has_ended = result == Err(gone);
        result
    }

    /// Forgets a server that has ended. A new one knows nothing, and the other one has not heard of
    /// these sticks. So every stick that the old one had begins anew, and can be waiting for nothing
    /// any more.
    fn lose_server(&mut self, service: Service) {
        match service {
            Service::Disks => self.give_disks_up(),
            Service::Devices => self.sticks.devices = Server::new(),
        }
        let devices = self.devices.iter();
        let paths = devices.filter_map(|device| match device.state {
            State::Stick(Stick {
                owner: Some((owner, _)),
            }) if owner == service => Some(device.path),
            _ => None,
        });
        for path in paths.collect::<Vec<_>>() {
            self.set_owner(path, None);
            // After the end of `usb-disks`, another server gets the device. That one shall have as
            // many attempts as with every other device.
            let mut ends = 0;
            if service == Service::Devices {
                self.change(path, |device| {
                    device.server_ends += 1;
                    ends = device.server_ends;
                });
            }
            if ends < MOST_ENDS {
                self.begin_anew(path);
            } else {
                // What is on it is probably the reason.
                self.put_away(path, State::Ignored(false));
                let text = format_args!("ignored, the server for sticks has ended twice with it");
                self.write(path, true, text);
            }
        }
    }

    /// Notes which server has a stick, and under which number.
    fn set_owner(&mut self, path: Path, owner: Option<(Service, u64)>) {
        self.change(path, |device| {
            if let State::Stick(stick) = &mut device.state {
                stick.owner = owner;
            }
        });
    }

    /// Offers a stick to a server.
    fn offer(&mut self, service: Service, device: &Device) {
        let path = device.path;
        self.sticks.last += 1;
        let number = self.sticks.last;
        self.set_owner(path, Some((service, number)));
        self.change(path, |device| {
            device.doubt = None;
            device.skips_disks |= service == Service::Devices;
        });
        let arrived = Request::Arrived {
            device: number,
            maker: device.names.maker,
            model: device.names.model,
        };
        let answer = self.ask_server(service, arrived);
        let is_wanted = matches!(answer, Ok(Answer::Arrived { is_wanted: true }));
        let server = self.sticks.server(service);
        // If the server has ended with that, it had the device.
        if is_wanted || server.is_none_or(|server| server.has_ended) {
            return;
        }
        match service {
            // It has never got an order, so the next server can have it as it is.
            Service::Disks => {
                self.set_owner(path, None);
                self.change(path, |device| device.skips_disks = true);
            }
            Service::Devices => self.put_away(path, State::Ignored(false)),
        }
    }

    /// Tells its server that it cannot use a stick any more. Does nothing if the device is none, or
    /// if no server has it. The order for it has ended with that.
    pub(crate) fn part_with(&mut self, path: Path) {
        let state = self.device(path).map(|device| device.state);
        let Some(State::Stick(Stick {
            owner: Some((service, number)),
        })) = state
        else {
            return;
        };
        self.set_owner(path, None);
        if let Some(server) = self.sticks.server_mut(service)
            && server.current.is_some_and(|order| order.path == path)
        {
            server.current = None;
        }
        // If the server has ended, or does not know the stick, nothing is left to do.
        let _ = self.ask_server(service, Request::Gone { device: number });
    }

    /// Asks a server for an order, and begins with it.
    fn fetch_order(&mut self, service: Service) {
        let Ok(Answer::Next(Some(order))) = self.ask_server(service, Request::Next) else {
            if let Some(server) = self.sticks.server_mut(service) {
                server.has_order = false;
            }
            return;
        };
        let mut devices = self.devices.iter();
        let found = devices.find_map(|device| match device.state {
            State::Stick(stick) if stick.owner == Some((service, order.device)) => {
                Some((device.path, device.place?))
            }
            _ => None,
        });
        let Some((path, number)) = found else {
            // The server has heard that it is gone, or never had it. So this makes no sense.
            self.answer_order(service, order.number.get(), Err(Fault::Senseless), 0);
            return;
        };
        self.begin_order(service, order, path, number);
    }

    /// Begins with an order for the stick at `path`, which has the place `number`.
    fn begin_order(&mut self, service: Service, order: Order, path: Path, number: usize) {
        let stage = match order.task {
            Task::PassOn if service == Service::Disks => {
                // The server has forgotten the stick already, and hears no more of it.
                self.set_owner(path, None);
                self.change(path, |device| device.skips_disks = true);
                self.begin_anew(path);
                return;
            }
            // Nobody comes behind `usb-devices`.
            Task::Forget | Task::PassOn => {
                self.put_away(path, State::Ignored(false));
                return;
            }
            Task::Send { bytes } => {
                self.copy_from_server(service, bytes);
                Stage::Move(Side::Send, 0)
            }
            Task::Receive { .. } => Stage::Move(Side::Receive, 0),
            Task::Reset => Stage::Reset(false),
            Task::ClearSending => Stage::Clear(Side::Send),
            Task::ClearReceiving => Stage::Clear(Side::Receive),
        };
        let timer = self.begin(order.milliseconds);
        if let Some(server) = self.sticks.server_mut(service) {
            server.current = Some(Current {
                number: order.number.get(),
                path,
                place: number,
                task: order.task,
                timer: Some(timer),
                stage,
                fault: None,
                moved: 0,
            });
        }
        match stage {
            Stage::Move(side, _) => {
                let place = self.places.get(number);
                if place.is_some_and(|place| place.pipe(side).is_idle()) {
                    self.move_part(service, number, side, 0);
                } else {
                    // It stands still, and the server has not cleared it.
                    self.end_order(service, Err(Fault::Refused));
                }
            }
            Stage::Clear(side) => self.clear(service, number, side),
            Stage::Reset(_) => {}
        }
    }

    /// Lets an endpoint move the next part of the data. `moved` bytes have moved already.
    ///
    /// The RAM lies in pieces of 4 Pages, and each part has one of them at most. So 65,536 bytes
    /// are 4 parts, or a few more.
    fn move_part(&mut self, service: Service, number: usize, side: Side, moved: u32) {
        let Some(current) = self.sticks.current_mut(service) else {
            return;
        };
        let bytes = u32::try_from(current.task.bytes()).unwrap_or_default();
        let (Some(timer), Some(place)) = (current.timer, self.places.get_mut(number)) else {
            return;
        };
        let (address, size) = self
            .ram
            .run(data_of(service), moved, bytes.saturating_sub(moved));
        current.stage = Stage::Move(side, size);
        current.moved = moved;
        // The data must be there before the entry.
        self.ram.keep_order();
        place.data = Some(service);
        let pipe = place.pipe_mut(side);
        pipe.move_data(&self.ram, address, size, timer);
        let index = pipe.index;
        self.controller.ring(place.slot, index);
    }

    /// Begins to clear an endpoint.
    fn clear(&mut self, service: Service, number: usize, side: Side) {
        if let Some(current) = self.sticks.current_mut(service) {
            current.stage = Stage::Clear(side);
        }
        if let Some(place) = self.places.get_mut(number) {
            place.pipe_mut(side).clear();
        }
    }

    /// Notes that something has gone wrong with the data of a stick.
    pub(crate) fn fail_order(&mut self, number: usize, fault: Fault) {
        let servers = self.sticks.servers_mut();
        for current in servers.filter_map(|server| server.current.as_mut()) {
            if current.place == number {
                current.fault = Some(fault);
            }
        }
    }

    /// Brings the order in progress of a server further, if that is possible now. Returns whether it
    /// was.
    fn go_on_with_order(&mut self, service: Service, current: Current, now: u64) -> bool {
        let number = current.place;
        let is_late = current.timer.is_some_and(|timer| self.is_over(timer, now));
        let Some(place) = self.places.get_mut(number) else {
            return false;
        };
        // The stick is taken away next, and the order ends with that.
        if place.is_broken {
            return false;
        }
        match current.stage {
            Stage::Move(side, size) => {
                let pipe = place.pipe_mut(side);
                if pipe.uses_ram() {
                    // A part that is late must stop first.
                    if !is_late {
                        return false;
                    }
                    pipe.give_up();
                    self.miss_time(service, Fault::Late);
                    return true;
                }
                let part = pipe.moved;
                let moved = current.moved + part;
                let is_full = part == size && u64::from(moved) < current.task.bytes();
                match current.fault {
                    None if is_full => self.move_part(service, number, side, moved),
                    fault => {
                        if let Some(current) = self.sticks.current_mut(service) {
                            current.moved = moved;
                        }
                        self.end_order(service, fault.map_or(Ok(()), Err));
                    }
                }
            }
            // The request ends with the order at the latest.
            Stage::Reset(true) => {
                let Work::Done(result) = place.work else {
                    return false;
                };
                place.work = Work::None;
                match result {
                    Ok(_) => self.clear(service, number, Side::Receive),
                    Err(fault) => self.end_order(service, Err(fault)),
                }
            }
            Stage::Reset(false) => {
                let interface = place.pair.map_or(0, |pair| pair.interface);
                let can_ask = place.can_ask();
                match current.timer {
                    Some(_) if can_ask && !is_late => {
                        if let Some(current) = self.sticks.current_mut(service) {
                            current.stage = Stage::Reset(true);
                        }
                        self.send_request_of_order(number, ToDevice::reset_stick(interface));
                    }
                    _ if is_late => self.end_order(service, Err(Fault::Late)),
                    _ => return false,
                }
            }
            Stage::Clear(side) => {
                let pipe = place.pipe_mut(side);
                match (pipe.flow, pipe.clearing) {
                    (Flow::Idle, Clearing::No) => {
                        let is_last = current.task != Task::Reset || side == Side::Send;
                        match current.fault {
                            _ if is_last => self.end_order(service, Ok(())),
                            None => self.clear(service, number, Side::Send),
                            Some(fault) => self.end_order(service, Err(fault)),
                        }
                    }
                    (Flow::Still, Clearing::Failed(fault)) => self.end_order(service, Err(fault)),
                    _ if is_late => {
                        pipe.stop_clearing(Fault::Late);
                        self.miss_time(service, Fault::Late);
                    }
                    _ => return false,
                }
            }
        }
        true
    }

    /// Notes that the time of the order is over. It can end only when the controller has finished
    /// with what it does now.
    fn miss_time(&mut self, service: Service, fault: Fault) {
        if let Some(current) = self.sticks.current_mut(service) {
            current.timer = None;
            current.fault = Some(fault);
        }
    }

    /// Ends the order in progress, and gives the server what the stick has sent.
    fn end_order(&mut self, service: Service, result: Result<(), Fault>) {
        let server = self.sticks.server_mut(service);
        let Some(current) = server.and_then(|server| server.current.take()) else {
            return;
        };
        if let Task::Receive { .. } = current.task {
            self.copy_to_server(service, current.moved);
        }
        self.answer_order(service, current.number, result, current.moved);
    }

    /// Says how an order has ended.
    fn answer_order(
        &mut self,
        service: Service,
        order: u64,
        result: Result<(), Fault>,
        bytes: u32,
    ) {
        let ending = match result {
            Ok(()) => Ending::Worked,
            Err(Fault::Refused) => Ending::Refused,
            Err(Fault::Late) => Ending::TookTooLong,
            Err(_) => Ending::LineFailed,
        };
        // If the server has ended, that is noted. Any other error means that it does not wait for
        // this any more.
        let done = Request::Done {
            order,
            ending,
            bytes: bytes.into(),
        };
        let _ = self.ask_server(service, done);
    }

    /// Copies the data for a stick to the RAM of the controller.
    fn copy_from_server(&mut self, service: Service, bytes: u64) {
        each_piece(bytes, |place, piece| {
            self.hardware.read_buffer(service, place, piece);
            self.ram.fill(data_of(service), place, piece);
        });
    }

    /// Copies the data from a stick to the buffer of the server.
    fn copy_to_server(&mut self, service: Service, bytes: u32) {
        let (ram, hardware): (&Ram, _) = (&self.ram, &mut self.hardware);
        ram.keep_order();
        each_piece(bytes.into(), |place, piece| {
            ram.take(data_of(service), place, piece);
            hardware.write_buffer(service, place, piece);
        });
    }
}

/// Calls this for each piece of so many bytes, with its place. No piece lies in two Pages.
fn each_piece(bytes: u64, mut copy: impl FnMut(usize, &mut [u8])) {
    let mut piece = [0; COPIED];
    let bytes = usize::try_from(bytes).unwrap_or_default();
    for place in (0..bytes).step_by(COPIED) {
        let (piece, _) = piece.split_at_mut(COPIED.min(bytes - place));
        copy(place, piece);
    }
}
