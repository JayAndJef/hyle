//! Sticks: offering them to the server for devices, and carrying out its orders
//! (`docs/spec/usb-devices.md`).
//!
//! **The driver never waits here.** An order is something that the driver remembers, like a request
//! or a command. Each event, and each time that is over, brings it one step further. Meanwhile
//! everything else goes on.
//!
//! **The controller writes only to RAM of the driver.** The buffer of the server lies in memory
//! that the root program does not give to a device. So the driver copies the data between the two.
//! There is only one order at a time, so one area of 16 Pages is enough for all sticks.

use alloc::vec::Vec;

use protocol::usb_devices::{Answer, BUFFER_PAGES, Ending, Order, Request, Task};
use protocol::{Error, Failure};

use crate::device::{Device, State, Stick};
use crate::driver::{DATA, Usb};
use crate::hardware::{Hardware, Signals};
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
/// How often the server may end while it has the same device.
const MOST_ENDS: u8 = 2;
/// How often one call of [`Usb::handle`] asks for an order. So a server that gives out nonsense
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

/// The order that the driver carries out.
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

/// The connection to the server for devices, and its order.
#[derive(Debug)]
pub(crate) struct Sticks {
    /// Whether the driver is connected to a server.
    is_connected: bool,
    /// Whether this server has ended, and the driver has not acted on that yet.
    has_ended: bool,
    /// When the driver looks for a server again.
    pub(crate) retry: Option<Timer>,
    /// The number of the last device that it has offered.
    last: u64,
    /// Whether the server can have an order that the driver has not fetched.
    has_order: bool,
    /// How often the driver may still ask for an order in this call.
    fetches: u8,
    /// The order in progress.
    current: Option<Current>,
}

impl Sticks {
    /// Is not connected yet.
    pub(crate) const fn new() -> Self {
        Self {
            is_connected: false,
            has_ended: false,
            retry: None,
            last: 0,
            has_order: false,
            fetches: 0,
            current: None,
        }
    }

    /// Returns the time of the order in progress.
    pub(crate) fn order_timer(&self) -> Option<Timer> {
        self.current?.timer
    }

    /// The same, to change it.
    pub(crate) fn order_timer_mut(&mut self) -> Option<&mut Timer> {
        self.current.as_mut()?.timer.as_mut()
    }
}

impl<H: Hardware, C> Usb<H, C> {
    /// Notes what the server for devices has signalled.
    pub(crate) fn hear_server(&mut self, signals: Signals) {
        let sticks = &mut self.sticks;
        sticks.fetches = MOST_FETCHES;
        sticks.has_order |= signals.has_order && sticks.is_connected;
        sticks.has_ended |= signals.devices_ended && sticks.is_connected;
    }

    /// Returns whether there can be orders that the driver has only put off.
    pub(crate) const fn wants_more_orders(&self) -> bool {
        let sticks = &self.sticks;
        sticks.is_connected && sticks.has_order && sticks.fetches == 0 && sticks.current.is_none()
    }

    /// Does what the sticks need now. Returns whether something has changed.
    pub(crate) fn tend_sticks(&mut self, now: u64) -> bool {
        if self.sticks.has_ended {
            self.lose_server();
            return true;
        }
        let is_new =
            |device: &&Device| matches!(device.state, State::Stick(Stick { number: None }));
        let new = self.devices.iter().find(is_new).copied();
        if !self.sticks.is_connected {
            // Without a server, no stick has a number.
            if new.is_none() {
                self.sticks.retry = None;
                return false;
            }
            return self.find_server(now);
        }
        if let Some(device) = new {
            self.offer(&device);
            return true;
        }
        if let Some(current) = self.sticks.current {
            return self.go_on_with_order(current, now);
        }
        // The controller can still use the RAM for an order whose device is gone.
        let uses_data = self.places.iter().any(|place| place.uses_data());
        if !self.sticks.has_order || self.sticks.fetches == 0 || uses_data {
            return false;
        }
        self.sticks.fetches -= 1;
        self.fetch_order();
        true
    }

    /// Looks for a server, if it is time for that.
    fn find_server(&mut self, now: u64) -> bool {
        let is_early = |timer| !self.is_over(timer, now);
        if self.sticks.retry.is_some_and(is_early) {
            return false;
        }
        if self.hardware.connect_devices().is_ok() {
            self.sticks.is_connected = true;
            self.sticks.retry = None;
            // Whether there is an order already, the server only says if somebody asks.
            self.sticks.has_order = true;
        } else {
            self.sticks.retry = Some(self.begin(RETRY_TIME));
        }
        true
    }

    /// Asks the server, and notes if it has ended.
    fn ask_server(&mut self, request: Request) -> Result<Answer, Failure> {
        let gone = Failure::Error(Error::Gone);
        if !self.sticks.is_connected || self.sticks.has_ended {
            return Err(gone);
        }
        let result = self.hardware.ask_devices(request);
        self.sticks.has_ended = result == Err(gone);
        result
    }

    /// Forgets the server that has ended. A new one knows nothing. So every stick that the old one
    /// had begins anew, and can be waiting for nothing any more.
    fn lose_server(&mut self) {
        self.sticks.is_connected = false;
        self.sticks.has_ended = false;
        self.sticks.has_order = false;
        self.sticks.current = None;
        let devices = self.devices.iter();
        let paths = devices.filter_map(|device| match device.state {
            State::Stick(Stick { number: Some(_) }) => Some(device.path),
            _ => None,
        });
        for path in paths.collect::<Vec<_>>() {
            self.set_number(path, None);
            let mut ends = 0;
            self.change(path, |device| {
                device.server_ends += 1;
                ends = device.server_ends;
            });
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

    /// Notes under which number the server has a stick.
    fn set_number(&mut self, path: Path, number: Option<u64>) {
        self.change(path, |device| {
            if let State::Stick(stick) = &mut device.state {
                stick.number = number;
            }
        });
    }

    /// Offers a stick to the server.
    fn offer(&mut self, device: &Device) {
        let path = device.path;
        self.sticks.last += 1;
        let number = self.sticks.last;
        self.set_number(path, Some(number));
        let answer = self.ask_server(Request::Arrived {
            device: number,
            maker: device.names.maker,
            model: device.names.model,
        });
        let is_wanted = matches!(answer, Ok(Answer::Arrived { is_wanted: true }));
        // If the server has ended with that, it had the device.
        if !is_wanted && !self.sticks.has_ended {
            self.put_away(path, State::Ignored(false));
        }
    }

    /// Tells the server that it cannot use a stick any more. Does nothing if the device is none, or
    /// if the server does not have it. The order for it has ended with that.
    pub(crate) fn part_with(&mut self, path: Path) {
        let state = self.device(path).map(|device| device.state);
        let Some(State::Stick(Stick {
            number: Some(number),
        })) = state
        else {
            return;
        };
        self.set_number(path, None);
        if self.sticks.current.is_some_and(|order| order.path == path) {
            self.sticks.current = None;
            // There can be another one for another stick.
            self.sticks.has_order = true;
        }
        // If the server has ended, or does not know the stick, nothing is left to do.
        let _ = self.ask_server(Request::Gone { device: number });
    }

    /// Asks the server for an order, and begins with it.
    fn fetch_order(&mut self) {
        let Ok(Answer::Next(Some(order))) = self.ask_server(Request::Next) else {
            self.sticks.has_order = false;
            return;
        };
        let mut devices = self.devices.iter();
        let found = devices.find_map(|device| match device.state {
            State::Stick(stick) if stick.number == Some(order.device) => {
                Some((device.path, device.place?))
            }
            _ => None,
        });
        let Some((path, number)) = found else {
            // The server has heard that it is gone, so this makes no sense.
            self.answer_order(order.number.get(), Err(Fault::Senseless), 0);
            return;
        };
        self.begin_order(order, path, number);
    }

    /// Begins with an order for the stick at `path`, which has the place `number`.
    fn begin_order(&mut self, order: Order, path: Path, number: usize) {
        let stage = match order.task {
            Task::Forget => {
                self.set_number(path, None);
                self.put_away(path, State::Ignored(false));
                return;
            }
            Task::Send { bytes } => {
                self.copy_from_server(bytes);
                Stage::Move(Side::Send, 0)
            }
            Task::Receive { .. } => Stage::Move(Side::Receive, 0),
            Task::Reset => Stage::Reset(false),
            Task::ClearSending => Stage::Clear(Side::Send),
            Task::ClearReceiving => Stage::Clear(Side::Receive),
        };
        let timer = self.begin(order.milliseconds);
        self.sticks.current = Some(Current {
            number: order.number.get(),
            path,
            place: number,
            task: order.task,
            timer: Some(timer),
            stage,
            fault: None,
            moved: 0,
        });
        match stage {
            Stage::Move(side, _) => {
                let place = self.places.get(number);
                if place.is_some_and(|place| place.pipe(side).is_idle()) {
                    self.move_part(number, side, 0);
                } else {
                    // It stands still, and the server has not cleared it.
                    self.end_order(Err(Fault::Refused));
                }
            }
            Stage::Clear(side) => self.clear(number, side),
            Stage::Reset(_) => {}
        }
    }

    /// Lets an endpoint move the next part of the data. `moved` bytes have moved already.
    ///
    /// The RAM lies in pieces of 4 Pages, and each part has one of them at most. So 65,536 bytes
    /// are 4 parts, or a few more.
    fn move_part(&mut self, number: usize, side: Side, moved: u32) {
        let Some(current) = &mut self.sticks.current else {
            return;
        };
        let bytes = u32::try_from(current.task.bytes()).unwrap_or_default();
        let (Some(timer), Some(place)) = (current.timer, self.places.get_mut(number)) else {
            return;
        };
        let (address, size) = self.ram.run(DATA, moved, bytes.saturating_sub(moved));
        current.stage = Stage::Move(side, size);
        current.moved = moved;
        // The data must be there before the entry.
        self.ram.keep_order();
        let pipe = place.pipe_mut(side);
        pipe.move_data(&self.ram, address, size, timer);
        let index = pipe.index;
        self.controller.ring(place.slot, index);
    }

    /// Begins to clear an endpoint.
    fn clear(&mut self, number: usize, side: Side) {
        if let Some(current) = &mut self.sticks.current {
            current.stage = Stage::Clear(side);
        }
        if let Some(place) = self.places.get_mut(number) {
            place.pipe_mut(side).clear();
        }
    }

    /// Notes that something has gone wrong with the data of a stick.
    pub(crate) fn fail_order(&mut self, number: usize, fault: Fault) {
        if let Some(current) = &mut self.sticks.current
            && current.place == number
        {
            current.fault = Some(fault);
        }
    }

    /// Brings the order in progress further, if that is possible now. Returns whether it was.
    fn go_on_with_order(&mut self, current: Current, now: u64) -> bool {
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
                    self.miss_time(Fault::Late);
                    return true;
                }
                let part = pipe.moved;
                let moved = current.moved + part;
                let is_full = part == size && u64::from(moved) < current.task.bytes();
                match current.fault {
                    None if is_full => self.move_part(number, side, moved),
                    fault => {
                        if let Some(current) = &mut self.sticks.current {
                            current.moved = moved;
                        }
                        self.end_order(fault.map_or(Ok(()), Err));
                    }
                }
            }
            // The request has the same time as the order.
            Stage::Reset(true) => {
                let Work::Done(result) = place.work else {
                    return false;
                };
                place.work = Work::None;
                match result {
                    Ok(_) => self.clear(number, Side::Receive),
                    Err(fault) => self.end_order(Err(fault)),
                }
            }
            Stage::Reset(false) => {
                let interface = place.pair.map_or(0, |pair| pair.interface);
                let can_ask = place.can_ask();
                match current.timer {
                    Some(timer) if can_ask && !is_late => {
                        if let Some(current) = &mut self.sticks.current {
                            current.stage = Stage::Reset(true);
                        }
                        self.send_request_until(number, ToDevice::reset_stick(interface), timer);
                    }
                    _ if is_late => self.end_order(Err(Fault::Late)),
                    _ => return false,
                }
            }
            Stage::Clear(side) => {
                let pipe = place.pipe_mut(side);
                match (pipe.flow, pipe.clearing) {
                    (Flow::Idle, Clearing::No) => {
                        let is_last = current.task != Task::Reset || side == Side::Send;
                        match current.fault {
                            _ if is_last => self.end_order(Ok(())),
                            None => self.clear(number, Side::Send),
                            Some(fault) => self.end_order(Err(fault)),
                        }
                    }
                    (Flow::Still, Clearing::Failed(fault)) => self.end_order(Err(fault)),
                    _ if is_late => {
                        pipe.stop_clearing(Fault::Late);
                        self.miss_time(Fault::Late);
                    }
                    _ => return false,
                }
            }
        }
        true
    }

    /// Notes that the time of the order is over. It can end only when the controller has finished
    /// with what it does now.
    const fn miss_time(&mut self, fault: Fault) {
        if let Some(current) = &mut self.sticks.current {
            current.timer = None;
            current.fault = Some(fault);
        }
    }

    /// Ends the order in progress, and gives the server what the stick has sent.
    fn end_order(&mut self, result: Result<(), Fault>) {
        let Some(current) = self.sticks.current.take() else {
            return;
        };
        if let Task::Receive { .. } = current.task {
            self.copy_to_server(current.moved);
        }
        self.answer_order(current.number, result, current.moved);
    }

    /// Says how an order has ended.
    fn answer_order(&mut self, order: u64, result: Result<(), Fault>, bytes: u32) {
        let ending = match result {
            Ok(()) => Ending::Worked,
            Err(Fault::Refused) => Ending::Refused,
            Err(Fault::Late) => Ending::TookTooLong,
            Err(_) => Ending::LineFailed,
        };
        // If the server has ended, that is noted. Any other error means that it does not wait for
        // this any more.
        let _ = self.ask_server(Request::Done {
            order,
            ending,
            bytes: bytes.into(),
        });
        // Perhaps it has signalled the next one already.
        self.sticks.has_order = true;
    }

    /// Copies the data for a stick to the RAM of the controller.
    fn copy_from_server(&mut self, bytes: u64) {
        each_piece(bytes, |place, piece| {
            self.hardware.read_buffer(place, piece);
            self.ram.fill(DATA, place, piece);
        });
    }

    /// Copies the data from a stick to the buffer of the server.
    fn copy_to_server(&mut self, bytes: u32) {
        let (ram, hardware): (&Ram, _) = (&self.ram, &mut self.hardware);
        ram.keep_order();
        each_piece(bytes.into(), |place, piece| {
            ram.take(DATA, place, piece);
            hardware.write_buffer(place, piece);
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
