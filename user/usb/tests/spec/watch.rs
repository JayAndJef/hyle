//! Watches over the two servers for devices, after every step of every test. The most important
//! rules of `docs/spec/usb-devices.md` are here, so no test can forget them:
//!
//! - Whatever reaches a stick comes from an order of the server that has it now. Whatever is written
//!   into the buffer of a server comes from its own stick, during its own order.
//! - No stick takes something from one server for the data of a command of another one.
//! - Each stick goes to `usb-disks` first, then to `usb-devices`, and never back.
//! - `looked` comes only when everything is so that the page lists.

use std::collections::BTreeSet;

use protocol::usb_devices::{Answer, Ending, Order, Request, Task};
use protocol::{Error, Failure};
use usb::Service;

use crate::bus::{Bus, Kind, Link, MS, Place, Step, Traffic};
use crate::controller::Controller;
use crate::server::Server;
use crate::stick::Way;

/// Which server it was: the service, and how many of them had ended before.
pub type Who = (Service, usize);

/// How many orders it remembers. Two can go on at once, and one of an earlier server for each.
const JOBS: usize = 12;

/// How a device has left a server that wanted it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    PassedOn,
    Forgotten,
    Gone,
}

/// A device that was offered to a server.
#[derive(Clone, Debug)]
pub struct Offer {
    pub at: u64,
    pub who: Who,
    pub number: u64,
    pub model: u16,
    /// Where it is. `None` if several devices say the same about themselves.
    pub place: Option<Place>,
    /// How often it had been reset by then.
    pub resets: usize,
    /// What the server has said. `None` if it has ended or failed instead.
    pub is_wanted: Option<bool>,
    pub left: Option<Left>,
    /// Whether somebody has pulled the device out since then.
    is_old: bool,
}

/// An order that the driver has fetched.
#[derive(Debug)]
struct Job {
    who: Who,
    order: Order,
    place: Option<Place>,
    resets: usize,
    /// What it sends, or what has come so far.
    data: Vec<u8>,
    moved: usize,
    is_done: bool,
    /// Whether the device was reset or pulled out since then.
    is_old: bool,
}

#[derive(Debug, Default)]
pub struct Watch {
    pub offers: Vec<Offer>,
    jobs: Vec<Job>,
    /// The sticks that wait for the data of a command, and who has given that.
    owed: Vec<(Place, Who)>,
    /// The devices that the driver has given up, as its log says.
    given_up: BTreeSet<Place>,
    /// Whether the driver has left out some lines of the log.
    is_vague: bool,
    /// How many packets it has checked.
    pub packets: usize,
}

impl Watch {
    /// A device was pulled out or exchanged, with everything behind it.
    pub fn forget(&mut self, place: &[u8]) {
        let is_there = |other: &Option<Place>| match other {
            Some(other) => other.starts_with(place),
            None => false,
        };
        for offer in &mut self.offers {
            offer.is_old |= is_there(&offer.place);
        }
        for job in &mut self.jobs {
            job.is_old |= is_there(&job.place);
        }
        self.owed.retain(|(other, _)| !other.starts_with(place));
        self.given_up.retain(|other| !other.starts_with(place));
    }

    /// Reads a line of the log.
    pub fn hear(&mut self, line: &str) {
        let Some((_, rest)) = line.split_once(": port ") else {
            self.is_vague |= !line.starts_with("ERROR");
            return;
        };
        if line.contains("the device does not work: ") {
            let (place, _) = rest.split_once(": ").unwrap();
            let place = place.split('.').map(|port| port.parse().unwrap());
            self.given_up.insert(place.collect());
        }
    }

    /// The last offer of the device that is at this place now.
    fn last_offer(&self, place: &Place) -> Option<&Offer> {
        let mut offers = self.offers.iter().rev();
        offers.find(|offer| !offer.is_old && offer.place.as_ref() == Some(place))
    }

    /// Checks everything that has moved.
    pub fn see(&mut self, bus: &mut Bus) {
        for job in &mut self.jobs {
            let device = job.place.as_ref().and_then(|place| bus.devices.get(place));
            job.is_old |= job.place.is_some() && device.is_none_or(|it| it.resets != job.resets);
        }
        if !self.owed.is_empty() {
            self.owed.retain(|(place, _)| {
                let device = bus.devices.get_mut(place);
                device.is_some_and(|device| device.as_stick().is_waiting())
            });
        }
        for traffic in std::mem::take(&mut bus.traffic) {
            let (Traffic::Packet { place, .. } | Traffic::Request { place, .. }) = &traffic;
            let mut jobs = self.jobs.iter_mut().rev().filter(|job| !job.is_old);
            let Some(job) = jobs.find(|job| job.place.as_ref() == Some(place)) else {
                let is_unknown = |job: &Job| !job.is_old && job.place.is_none();
                assert!(
                    self.jobs.iter().any(is_unknown),
                    "no server has ordered this: {traffic:?}"
                );
                continue;
            };
            assert!(!job.is_done, "after `done` of {:?}: {traffic:?}", job.order);
            match traffic {
                Traffic::Request { step, .. } => {
                    let is_right = match job.order.task {
                        Task::Reset => true,
                        Task::ClearSending | Task::ClearReceiving => step == Step::ClearHalt,
                        _ => false,
                    };
                    assert!(is_right, "{step:?} came for {:?}", job.order);
                }
                Traffic::Packet {
                    place,
                    way,
                    bytes,
                    waited,
                    waits,
                } => {
                    self.packets += 1;
                    let owner = self.owed.iter().find(|(other, _)| *other == place);
                    if let Some((_, owner)) = owner
                        && waited
                        && way == Way::Send
                    {
                        assert_eq!(
                            *owner, job.who,
                            "{place:?} takes this for the data of an earlier server"
                        );
                    }
                    if waits && owner.is_none() {
                        self.owed.push((place.clone(), job.who));
                    }
                    job.take(way, &bytes, &place);
                }
            }
        }
    }

    /// Checks a request before the server answers it.
    pub fn check(&self, service: Service, request: &Request, server: &Server, now: u64) {
        let who = (service, server.ends);
        let Request::Done {
            order,
            ending,
            bytes,
        } = request
        else {
            return;
        };
        let jobs = self.jobs.iter().rev();
        let job = jobs
            .filter(|job| job.who == who)
            .find(|job| job.order.number.get() == *order);
        let Some(job) = job.filter(|job| server.is_connected && job.place.is_some()) else {
            return;
        };
        let bytes = usize::try_from(*bytes).unwrap();
        if *ending == Ending::Worked {
            assert_eq!(job.moved, bytes, "at {now}, for {:?}", job.order);
        }
        assert!(bytes <= job.moved, "at {now}, for {:?}", job.order);
        if let Task::Receive { .. } = job.order.task {
            let mut copy = vec![0; bytes];
            server.read(0, &mut copy);
            assert!(copy == job.data[..bytes], "other bytes in {service:?}");
        }
    }

    /// Notes what a server has answered, and checks whether the driver may have asked that.
    pub fn note(
        &mut self,
        who: Who,
        request: &Request,
        answer: &Result<Answer, Failure>,
        server: &Server,
        controller: &Controller,
        now: u64,
    ) {
        match (request, answer) {
            (
                Request::Arrived {
                    device,
                    maker,
                    model,
                },
                _,
            ) if *answer != Err(Error::Gone.into()) || server.ends > who.1 => {
                let is_wanted = match answer {
                    Ok(Answer::Arrived { is_wanted }) => Some(*is_wanted),
                    _ => None,
                };
                let bytes = [maker.to_le_bytes(), model.to_le_bytes()].concat();
                let devices = &controller.bus.devices;
                let mut places = devices.iter();
                let mut places = places
                    .by_ref()
                    .filter(|(_, device)| device.description[8..12] == bytes);
                let place = places.next().map(|(place, _)| place.clone());
                let place = place.filter(|_| places.next().is_none());
                let resets = place.as_ref().map_or(0, |place| devices[place].resets);
                if let Some(place) = &place {
                    self.check_offer(who, place, resets);
                }
                self.offers.push(Offer {
                    at: now,
                    who,
                    number: *device,
                    model: *model,
                    place,
                    resets,
                    is_wanted,
                    left: None,
                    is_old: false,
                });
            }
            (Request::Gone { device }, Ok(_)) => self.leave(*device, Left::Gone),
            (Request::Next, Ok(Answer::Next(Some(order)))) => {
                self.begin(who, *order, server, &controller.bus);
            }
            // Also if the server refuses that. Then it can give the same order again.
            (Request::Done { order, .. }, _) => {
                let mut jobs = self.jobs.iter_mut().rev();
                let job = jobs.find(|job| job.who == who && job.order.number.get() == *order);
                if let Some(job) = job {
                    job.is_done = true;
                }
            }
            _ => {}
        }
    }

    fn leave(&mut self, number: u64, how: Left) {
        let mut offers = self.offers.iter_mut();
        if let Some(offer) = offers.find(|offer| offer.number == number) {
            offer.left = Some(how);
        }
    }

    /// "**A device belongs to one server at a time.** `usb` offers it to the first one. If that does
    /// not want it, passes it on, or ends, `usb` offers it to the second one. It never goes back."
    fn check_offer(&self, who: Who, place: &Place, resets: usize) {
        let Some(last) = self.last_offer(place) else {
            return;
        };
        let name = format!("{who:?} gets the device at {place:?} after {last:?}");
        let is_forward = who.0 == Service::Devices || last.who.0 == Service::Disks;
        assert!(is_forward, "it never goes back: {name}");
        // After a command to the controller that has failed, `usb` can say that the device is gone,
        // and begin with it as if it were new. The page does not say which server it gets then.
        assert!(
            who != last.who || last.left == Some(Left::Gone),
            "the same server twice: {name}"
        );
        assert_ne!(last.left, Some(Left::Forgotten), "{name}");
        assert!(
            last.is_wanted != Some(false) || last.who.0 == Service::Disks,
            "nobody asks again: {name}"
        );
        // One that has ended while it answered can have given no order. But for `usb-devices`, the
        // page wants a reset before each further `arrived`.
        if last.is_wanted == Some(true) || last.who.0 == Service::Devices {
            assert!(resets > last.resets, "without a reset: {name}");
        }
    }

    /// The driver has fetched an order.
    fn begin(&mut self, who: Who, order: Order, server: &Server, bus: &Bus) {
        let mut jobs = self.jobs.iter().rev().filter(|job| job.who == who);
        let is_same = |job: &Job| job.order == order && !job.is_done;
        if jobs.next().is_some_and(is_same) {
            return;
        }
        let mut offers = self.offers.iter();
        let offer = offers.find(|offer| offer.number == order.device && offer.who == who);
        // The server can lie, and name a device that it does not have. Then nothing may move.
        let Some(offer) = offer.filter(|offer| offer.is_wanted == Some(true)) else {
            return;
        };
        if offer.left.is_some() {
            return;
        }
        let (place, is_old) = (offer.place.clone(), offer.is_old);
        match order.task {
            Task::Forget => return self.leave(order.device, Left::Forgotten),
            Task::PassOn if who.0 == Service::Devices => {
                return self.leave(order.device, Left::Forgotten);
            }
            Task::PassOn => return self.leave(order.device, Left::PassedOn),
            _ => {}
        }
        let mut data = Vec::new();
        if let Task::Send { bytes } = order.task {
            // If the server ends right after this answer, the driver finds zeros there, or is ended
            // itself (`docs/spec/memory-server.md`, "`map_shared`").
            data.resize(usize::try_from(bytes).unwrap(), 0);
            server.read(0, &mut data);
        }
        let device = place.as_ref().and_then(|place| bus.devices.get(place));
        let resets = device.map_or(0, |device| device.resets);
        if self.jobs.len() == JOBS {
            self.jobs.remove(0);
        }
        self.jobs.push(Job {
            who,
            order,
            place,
            resets,
            data,
            moved: 0,
            is_done: false,
            is_old,
        });
    }

    /// The last order that the driver has got from this server, if that still runs.
    fn job_of(&self, service: Service, server: &Server) -> Option<&Job> {
        let who = (service, server.ends);
        let job = self.jobs.iter().rev().find(|job| job.who == who);
        job.filter(|_| server.is_connected)
    }

    /// The driver reads from the buffer of a server.
    pub fn check_read(&self, service: Service, server: &Server, place: usize, length: usize) {
        if !server.is_connected {
            return;
        }
        let job = self.job_of(service, server);
        let is_right = |job: &Job| {
            let is_send = matches!(job.order.task, Task::Send { .. });
            is_send && !job.is_done && place + length <= job.data.len()
        };
        assert!(
            job.is_some_and(is_right),
            "{length} bytes at {place} were read from {service:?} for nothing: {job:?}"
        );
    }

    /// The driver writes into the buffer of a server.
    pub fn check_write(&self, service: Service, server: &Server, place: usize, bytes: &[u8]) {
        if !server.is_connected {
            return;
        }
        let job = self.job_of(service, server).expect("there is no order");
        assert!(!job.is_done, "{service:?} has the buffer back");
        if job.place.is_none() {
            return;
        }
        let came = job.data.get(place..place + bytes.len());
        assert!(
            came == Some(bytes),
            "{} bytes at {place} did not come for {:?} of {service:?}",
            bytes.len(),
            job.order
        );
    }

    /// Checks that `looked` does not come too early. The three points are those of the page.
    pub fn check_looked(&self, controller: &Controller, now: u64) {
        let bus = &controller.bus;
        let is_used = |place: &Place| {
            let hub = &place[..place.len() - 1];
            let is_in_use = hub.is_empty() || bus.devices[hub].configured != 0;
            // "Only the first 15 ports of a hub count."
            is_in_use && (hub.is_empty() || place[place.len() - 1] <= 15)
        };
        let ports = bus.ports.iter();
        let ports: Vec<_> = ports.filter(|(place, _)| is_used(place)).collect();
        let last = ports.iter().filter_map(|(_, port)| port.begun()).max();
        let second = last.unwrap_or(0) + 1_000 * MS;
        assert!(
            now >= second,
            "at {now}, a port has changed only at {last:?}"
        );
        for (place, port) in ports.iter().filter(|(_, port)| port.has_power()) {
            let (at, since) = port.looked.unwrap_or_default();
            assert!(
                at >= second,
                "at {now}, the last look at {place:?} was at {at}, and not from {second} on"
            );
            if since.is_some_and(|since| port.is_connected && since == port.since()) {
                self.check_found(bus, place, now);
            }
            if matches!(port.link, Some(Link::Compliance | Link::Inactive)) {
                let resets = port.resets.iter().filter(|(_, is_warm)| *is_warm);
                let count = resets.count();
                assert!(count >= 3, "{place:?} had only {count} warm resets");
            }
        }
    }

    /// "Each device that it has found there has been offered, or is none for a server, or has failed
    /// all 3 attempts."
    fn check_found(&self, bus: &Bus, place: &Place, now: u64) {
        let Some(device) = bus.devices.get(place) else {
            return;
        };
        // "There can be up to 5 hubs one behind the other. […] A device behind more is ignored."
        if place.len() > 6 || self.is_vague || self.given_up.contains(place) {
            return;
        }
        let is_known = match &device.kind {
            Kind::Stick(_) => self.last_offer(place).is_some(),
            Kind::Hub(_) => device.configured != 0,
            // Whether it is one for a server, only its configuration says.
            _ => device.count(Step::Configuration) > 0,
        };
        assert!(is_known, "at {now}, {place:?} was found, but not offered");
    }
}

impl Job {
    /// A packet has moved for this order.
    fn take(&mut self, way: Way, bytes: &[u8], place: &Place) {
        let is_right = match (self.order.task, way) {
            (Task::Send { .. }, Way::Send) => {
                self.data.get(self.moved..self.moved + bytes.len()) == Some(bytes)
            }
            (Task::Receive { .. }, Way::Receive) => {
                self.data.extend(bytes);
                true
            }
            _ => false,
        };
        assert!(
            is_right,
            "{} other bytes at {place:?} after {} of {:?} from {:?}",
            bytes.len(),
            self.moved,
            self.order,
            self.who
        );
        self.moved += bytes.len();
    }
}
