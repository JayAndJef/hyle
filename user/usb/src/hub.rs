//! What the driver does with a hub that works (chapter 11 of USB 2.0). All sections named here are
//! of that specification.
//!
//! A hub takes one request at a time. So whatever anybody wants from it is noted elsewhere, and
//! the hub looks there for its next request as soon as it has time.

use crate::controller::Look;
use crate::device::{Device, Hub, Question, Seen, State, Step};
use crate::driver::{MOST_ERRORS, Usb};
use crate::hardware::Hardware;
use crate::path::Path;
use crate::pipe::Flow;
use crate::place::{Side, Work};
use crate::request::Request;
use crate::speed::Speed;
use crate::trouble::Fault;

/// In the status of a port (table 11-21): there is a device.
const IS_CONNECTED: u16 = 1 << 0;
/// The port is on.
const IS_ENABLED: u16 = 1 << 1;
/// The port gives too much power.
const HAS_TOO_MUCH: u16 = 1 << 3;
/// The port is being reset.
const IS_IN_RESET: u16 = 1 << 4;
/// The port has power.
const HAS_POWER: u16 = 1 << 8;
/// The device has the lowest speed.
const IS_LOW: u16 = 1 << 9;
/// The device has the highest speed.
const IS_HIGH: u16 = 1 << 10;

/// In the changes of a port (table 11-22): a device has come or gone.
const HAS_CHANGED: u16 = 1 << 0;
/// The port gives too much power, or does not any more.
const POWER_CHANGED: u16 = 1 << 3;
/// A reset is over.
const RESET_OVER: u16 = 1 << 4;
/// All five changes that there are.
const PORT_CHANGES: u16 = 0b1_1111;

/// How often the driver looks at a port in a row, as long as something changes there.
const MOST_LOOKS: u8 = 8;

/// In the status of a hub (table 11-19): it has lost its own power, or gives too much.
const HUB_TROUBLE: u16 = 0b11;
/// The changes of a hub (table 11-20), for the same two.
const HUB_CHANGES: u16 = 0b11;

impl<H: Hardware, C> Usb<H, C> {
    /// Changes something about a hub that works.
    pub(crate) fn change_hub(&mut self, path: Path, change: impl FnOnce(&mut Hub)) {
        self.change(path, |device| {
            if let State::Hub(hub) = &mut device.state {
                change(hub);
            }
        });
    }

    /// Does what a hub needs. Returns whether something has changed.
    pub(crate) fn tend_hub(&mut self, device: Device, hub: Hub, now: u64) -> bool {
        let path = device.path;
        let Some(place) = self.place_of(&device) else {
            return false;
        };
        if let (Work::Done(result), Some(question)) = (place.work, hub.question) {
            self.set_work(&device, Work::None);
            self.change_hub(path, |hub| hub.question = None);
            self.read_answer(&device, hub, question, result);
            return true;
        }
        if let Some(timer) = hub.power_timer
            && self.is_over(timer, now)
        {
            self.change_hub(path, |hub| {
                hub.unseen |= hub.powered;
                hub.powered = 0;
                hub.power_timer = None;
            });
            return true;
        }
        let is_free = place.work == Work::None && place.control.is_idle();
        if is_free
            && let Some(number) = device.place
            && let Some(question) = self.next_question(path, hub)
        {
            let request = self.request(hub, question);
            self.change_hub(path, |hub| hub.question = Some(question));
            self.send_request(number, request);
            if let Question::Reset(port) = question
                && let Some(path) = path.behind(port)
            {
                self.begin_reset(path);
            }
            return true;
        }
        // Until the hub has heard that the driver knows of all changes, it would only report them
        // again (section 11.12.3).
        if hub.unseen == 0 && hub.seen.is_none() {
            return self.wait_for_report(&device, hub.endpoint.report_size());
        }
        false
    }

    /// Chooses what to ask a hub next.
    fn next_question(&self, path: Path, hub: Hub) -> Option<Question> {
        if let Some(seen) = hub.seen {
            return Some(match seen.to_clear {
                0 => Question::Look(seen.port),
                changes => Question::Clear(first_bit(changes)),
            });
        }
        // Before anything new begins at the same translator.
        let mut places = self.places.iter().enumerate();
        let to_forget = places.find_map(|(number, place)| {
            let translator = place.translator?;
            let mut sides = Side::ALL.into_iter();
            let side = sides.find(|side| matches!(place.pipe(*side).flow, Flow::Forget))?;
            (translator.hub == path).then_some(Question::Forget(number, side))
        });
        if to_forget.is_some() {
            return to_forget;
        }
        let mut devices = self.devices.iter();
        let mut question = devices.find_map(|device| {
            let (hub, port) = device.path.hub()?;
            if hub != path {
                return None;
            }
            match device.state {
                State::Preparing(preparing) => {
                    matches!(preparing.step, Step::ResetPort).then_some(Question::Reset(port))
                }
                State::Keyboard(_) | State::Hub(_) | State::Stick(_) => None,
                _ => device.is_on.then_some(Question::Disable(port)),
            }
        });
        if question.is_none() && hub.without_power != 0 {
            question = Some(Question::Power(first_bit(hub.without_power)));
        }
        if question.is_none() && hub.unseen != 0 {
            question = Some(Question::Look(first_bit(hub.unseen)));
        }
        question
    }

    /// Returns the request for a question.
    fn request(&self, hub: Hub, question: Question) -> Request {
        match question {
            Question::Forget(number, side) => {
                let place = self.places.get(number);
                // As long as a device has no address, it answers at 0.
                let address = place.map_or(0, |place| place.address(&self.ram));
                Request::clear_buffer(address, place.map_or(0, |place| place.pipe(side).index))
            }
            Question::Disable(port) => Request::disable_port(port),
            Question::Reset(port) => Request::reset_port(port),
            Question::Power(port) => Request::power_port(port),
            Question::Look(0) => Request::hub_status(),
            Question::Look(port) => Request::port_status(port),
            Question::Clear(change) => match hub.seen.map_or(0, |seen| seen.port) {
                0 => Request::clear_hub_change(change),
                port => Request::clear_port_change(port, change),
            },
        }
    }

    /// Reads the answer of a hub.
    fn read_answer(
        &mut self,
        device: &Device,
        hub: Hub,
        question: Question,
        result: Result<u32, Fault>,
    ) {
        let path = device.path;
        let mut answer = [0; 4];
        if let Some(place) = self.place_of(device) {
            place.answer(&self.ram, &mut answer);
        }
        let result = match (question, result) {
            // Tables 11-19 to 11-22: two numbers, with 16 bits each.
            (Question::Look(_), Ok(length)) if length != 4 => Err(Fault::Senseless),
            (_, result) => result,
        };
        let failures = if result.is_ok() { 0 } else { hub.failures + 1 };
        self.change_hub(path, |hub| hub.failures = failures);
        // A question that has failed comes again, because whatever led to it is still so. Only
        // these two do not.
        match question {
            Question::Forget(number, side) => {
                if let Some(place) = self.places.get_mut(number)
                    && matches!(place.pipe(side).flow, Flow::Forget)
                {
                    place.pipe_mut(side).has_forgotten();
                }
            }
            Question::Reset(port) if result.is_err() => {
                let path = path.behind(port);
                let device = path.and_then(|path| self.device(path));
                // Another one can be there meanwhile.
                if let Some(device) = device
                    && let State::Preparing(_) = device.state
                {
                    self.fail(device.path, Fault::Hub);
                }
            }
            _ => {}
        }
        if failures >= MOST_ERRORS {
            self.begin_anew(path);
            return;
        }
        if result.is_err() {
            return;
        }
        match question {
            Question::Forget(..) | Question::Reset(_) => {}
            Question::Disable(port) => {
                if let Some(path) = path.behind(port) {
                    self.note_port_off(path);
                }
            }
            Question::Power(port) => {
                self.look_anew();
                let timer = self.begin(hub.power_time.into());
                self.change_hub(path, |hub| {
                    hub.without_power &= !(1 << port);
                    hub.powered |= 1 << port;
                    if hub.without_power == 0 {
                        hub.power_timer = Some(timer);
                    }
                });
            }
            Question::Look(port) => {
                let [a, b, c, d] = answer;
                let changes = u16::from_le_bytes([c, d]);
                let known = if port == 0 { HUB_CHANGES } else { PORT_CHANGES };
                // If this is not the first look, everything from the earlier ones still counts.
                let (earlier, looks) = hub.seen.map_or((0, 0), |seen| (seen.changes, seen.looks));
                let seen = Seen {
                    port,
                    status: u16::from_le_bytes([a, b]),
                    changes: changes | earlier,
                    to_clear: changes & known,
                    looks: looks + 1,
                };
                self.change_hub(path, |hub| hub.unseen &= !(1 << port));
                if seen.to_clear == 0 {
                    self.act_on(path, seen);
                } else {
                    self.change_hub(path, |hub| hub.seen = Some(seen));
                }
            }
            Question::Clear(change) => {
                if let Some(mut seen) = hub.seen {
                    seen.to_clear &= !(1 << change);
                    if seen.to_clear == 0 && seen.looks >= MOST_LOOKS {
                        self.act_on(path, seen);
                    } else {
                        self.change_hub(path, |hub| hub.seen = Some(seen));
                    }
                }
            }
        }
    }

    /// Acts on what was seen. The hub has heard that the driver knows of all changes, and after that
    /// the driver has looked once more. If something changes now, the hub reports it again.
    ///
    /// Without the second look, a device could come after the first one, and before the driver
    /// clears the change. The hub would never report it.
    fn act_on(&mut self, path: Path, seen: Seen) {
        self.change_hub(path, |hub| hub.seen = None);
        let Seen {
            port,
            status,
            changes,
            ..
        } = seen;
        if port == 0 {
            // It has power again, so its ports can have it too (section 11.12.5).
            if changes & HUB_CHANGES != 0 && status & HUB_TROUBLE == 0 {
                self.change_hub(path, |hub| hub.without_power = hub.ports);
            }
            return;
        }
        let is_power_missing = status & (HAS_POWER | HAS_TOO_MUCH) == 0;
        if changes & POWER_CHANGED != 0 && is_power_missing {
            self.change_hub(path, |hub| hub.without_power |= 1 << port);
        }
        if let Some(path) = path.behind(port) {
            self.see(path, read_port(status, changes));
        }
    }
}

/// Reads the status of a port (section 11.24.2.7).
fn read_port(status: u16, changes: u16) -> Look {
    Look {
        is_connected: status & IS_CONNECTED != 0,
        has_changed: changes & HAS_CHANGED != 0,
        is_enabled: status & IS_ENABLED != 0,
        is_reset_over: changes & RESET_OVER != 0 && status & IS_IN_RESET == 0,
        speed: match (status & IS_LOW != 0, status & IS_HIGH != 0) {
            (true, false) => Some(Speed::Low),
            (false, false) => Some(Speed::Full),
            (false, true) => Some(Speed::High),
            (true, true) => None,
        },
        // Missing power needs a request of its own, and only a port of USB 3 trains a connection.
        ..Look::default()
    }
}

/// Returns the number of the lowest bit that is set.
fn first_bit(bits: u16) -> u8 {
    u8::try_from(bits.trailing_zeros()).unwrap_or_default()
}
