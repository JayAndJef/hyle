//! The server for devices on paper, as `docs/spec/usb-devices.md` describe it, and what it has
//! heard from the driver. It stops the test if the driver breaks a rule of the page.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use protocol::usb_devices::{Answer, Ending, MAX_BYTES, NEXT, Order, Request, Task};
use protocol::{Error, Failure};

use crate::bus::{Bus, Place};
use crate::stick::{Upset, Way};

/// What the driver has said, or got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    Arrived {
        device: u64,
        ids: (u16, u16),
        is_wanted: bool,
    },
    Gone(u64),
    /// The driver has looked at everything.
    Looked,
    /// It has got this order for the first time.
    Fetched(Order),
    Done(Done),
    /// The server has ended at this operation.
    Crashed(u16),
}

/// How an order has ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Done {
    pub order: Order,
    pub ending: Ending,
    /// How many bytes have moved, and what was at the start of the buffer when receiving.
    pub bytes: u64,
    pub data: Vec<u8>,
    /// How long it has taken since the driver fetched it.
    pub time: u64,
}

/// What the stick does during an order, from the moment on at which the driver fetches it.
#[derive(Clone, Debug)]
pub struct Script {
    /// What it gives, and whether that ends with a packet that is not full.
    pub gives: Vec<u8>,
    pub is_ended: bool,
    /// What goes wrong after so many packets.
    pub upset: Option<(Way, usize, Upset)>,
    /// What the driver must say at the end.
    pub result: (Ending, u64),
}

/// An order that the test wants to give, as soon as the device with this model is there.
#[derive(Clone, Debug)]
struct Plan {
    model: u16,
    task: Task,
    data: Vec<u8>,
    milliseconds: u32,
    script: Option<Script>,
}

#[derive(Debug)]
struct Current {
    order: Order,
    fetched: Option<u64>,
    data: Vec<u8>,
    script: Option<Script>,
}

#[derive(Debug)]
struct Known {
    model: u16,
    /// Where it is, if only one device has these numbers.
    place: Option<Place>,
}

/// When the server ends by itself: at which operation, after how many others of this kind, and
/// whether the driver still gets the answer.
#[derive(Clone, Copy, Debug)]
pub struct Crash {
    pub operation: u16,
    pub skip: usize,
    pub has_answered: bool,
}

/// How a server breaks the rules of the page, once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lie {
    /// It answers `next` with this order, whatever its state is.
    Order(Order),
    /// It refuses this operation, and does nothing.
    Error(u16, Error),
}

#[derive(Debug, Default)]
pub struct Server {
    pub is_there: bool,
    /// Whether the driver is connected to it.
    pub is_connected: bool,
    /// How many have ended before the one that runs now, or ran last.
    pub ends: usize,
    /// When the driver has tried to connect.
    pub attempts: Vec<u64>,
    buffer: Vec<u8>,
    devices: BTreeMap<u64, Known>,
    /// All numbers that the driver has ever used.
    used: BTreeSet<u64>,
    /// The models that it does not want.
    pub refused: Vec<u16>,
    plans: VecDeque<Plan>,
    current: Option<Current>,
    last_order: u64,
    /// How long it thinks before it gives the next order.
    pub delay: u64,
    ready_at: u64,
    pub crashes: Vec<Crash>,
    /// What it says instead of the truth.
    pub lies: Vec<Lie>,
    /// The numbers of the orders that it has made up.
    lied: BTreeSet<u64>,
    /// With which error it, or the root program, refuses a new client.
    pub refuses: Option<Error>,
    /// Everything that has happened, with the times.
    pub news: Vec<(u64, News)>,
    /// Whether it has signalled, or has ended while the driver watched it.
    pub has_signalled: bool,
    pub has_ended: bool,
    /// Whether it is `usb-disks`. Only that one takes `looked`, and only once from each driver.
    is_disks: bool,
    has_looked: bool,
}

impl Server {
    /// `usb-devices`, which runs.
    pub fn new() -> Self {
        Self {
            is_there: true,
            ..Self::default()
        }
    }

    /// `usb-disks`, which does not run yet.
    pub fn disks() -> Self {
        Self {
            is_disks: true,
            ..Self::default()
        }
    }

    /// Whether the driver has ever used this number for a device here.
    pub fn has_used(&self, device: u64) -> bool {
        self.used.contains(&device)
    }

    /// Whether it has the device at this place, as far as the numbers of the maker and the model say.
    pub fn may_have(&self, place: &Place, bus: &Bus) -> bool {
        let model = |known: &Known| known.model.to_le_bytes();
        self.devices.values().any(|known| match &known.place {
            Some(known) => known == place,
            None => bus.devices[place].description[10..12] == model(known),
        })
    }

    /// Gives an order as soon as it can.
    pub fn order(&mut self, model: u16, task: Task, data: &[u8], milliseconds: u32) {
        self.play(model, task, data, milliseconds, None);
    }

    /// The same for a stick that follows a script.
    pub fn play(
        &mut self,
        model: u16,
        task: Task,
        data: &[u8],
        milliseconds: u32,
        script: Option<Script>,
    ) {
        if let Task::Send { bytes } = task {
            assert_eq!(bytes, data.len() as u64);
        }
        self.plans.push_back(Plan {
            model,
            task,
            data: data.to_vec(),
            milliseconds,
            script,
        });
    }

    /// Forgets everything that the test still wants from it.
    pub fn drop_plans(&mut self) {
        self.plans.clear();
        self.crashes.clear();
    }

    /// Whether there is nothing more to do.
    pub fn is_idle(&self) -> bool {
        self.plans.is_empty() && self.current.is_none()
    }

    /// The order that is not over yet, if the driver has fetched it.
    pub fn working(&self) -> Option<Order> {
        let current = self.current.as_ref()?;
        current.fetched.map(|_| current.order)
    }

    /// Whether it has the device at this place, and the driver has no order for it.
    pub fn is_idle_at(&self, place: &Place) -> bool {
        let mut devices = self.devices.iter();
        let found = devices.find(|(_, known)| known.place.as_ref() == Some(place));
        found.is_some_and(|(number, _)| self.working().is_none_or(|order| order.device != *number))
    }

    /// The models of the devices that it has.
    pub fn models(&self) -> Vec<u16> {
        let mut models: Vec<u16> = self.devices.values().map(|known| known.model).collect();
        models.sort_unstable();
        models
    }

    pub fn number(&self, model: u16) -> Option<u64> {
        let mut devices = self.devices.iter();
        devices
            .find(|(_, known)| known.model == model)
            .map(|(number, _)| *number)
    }

    /// The server ends, and forgets everything. The orders that the test wants stay.
    pub fn end(&mut self) {
        self.ends += usize::from(self.is_there);
        self.has_ended |= self.is_connected;
        self.is_there = false;
        self.is_connected = false;
        self.has_signalled = false;
        self.devices.clear();
        self.current = None;
    }

    /// A new one starts.
    pub fn start(&mut self) {
        assert!(!self.is_there);
        self.is_there = true;
        self.has_looked = false;
        self.last_order = 0;
    }

    pub fn connect(&mut self, now: u64) -> Result<(), Failure> {
        self.attempts.push(now);
        assert!(
            !self.is_disks || self.attempts.len() == 1,
            "\"If `usb-disks` is not there or ends, `usb` does not ask for it again\""
        );
        self.is_connected = false;
        if let Some(error) = self.refuses {
            return Err(error.into());
        }
        if !self.is_there {
            return Err(Error::NotFound.into());
        }
        assert!(
            self.devices.is_empty(),
            "the driver connects again to a server that has not ended"
        );
        self.is_connected = true;
        self.buffer = vec![0xee; usize::try_from(MAX_BYTES).unwrap()];
        // "The server signals once at the start."
        self.has_signalled = true;
        Ok(())
    }

    /// After the end of the server, the client finds other Pages in the place of the buffer, full of
    /// zeros (see "`map_shared`" in `docs/spec/memory-server.md`).
    pub fn read(&self, place: usize, copy: &mut [u8]) {
        assert!(!self.buffer.is_empty(), "there is no buffer");
        if !self.is_connected {
            copy.fill(0);
            return;
        }
        copy.copy_from_slice(&self.buffer[place..place + copy.len()]);
    }

    pub fn write(&mut self, place: usize, bytes: &[u8]) {
        assert!(!self.buffer.is_empty(), "there is no buffer");
        if !self.is_connected {
            return;
        }
        let current = self.current.as_ref();
        let task = current.map(|current| current.order.task);
        assert!(
            matches!(task, Some(Task::Receive { bytes: limit })
                if (place + bytes.len()) as u64 <= limit),
            "{} bytes at {place} were written for {task:?}",
            bytes.len()
        );
        self.buffer[place..place + bytes.len()].copy_from_slice(bytes);
    }

    /// When it gives the next order.
    pub fn due(&self) -> Option<u64> {
        (self.is_connected && self.current.is_none() && self.next_plan().is_some())
            .then_some(self.ready_at)
    }

    fn next_plan(&self) -> Option<usize> {
        self.plans
            .iter()
            .position(|plan| self.number(plan.model).is_some())
    }

    /// Gives the next order, if it is time for that.
    pub fn run(&mut self, now: u64) {
        if self.due().is_none_or(|due| due > now) {
            return;
        }
        let plan = self.plans.remove(self.next_plan().unwrap()).unwrap();
        self.last_order += 1;
        self.current = Some(Current {
            order: Order {
                number: self.last_order.try_into().unwrap(),
                device: self.number(plan.model).unwrap(),
                task: plan.task,
                milliseconds: plan.milliseconds,
            },
            fetched: None,
            data: plan.data,
            script: plan.script,
        });
        self.buffer.fill(0xee);
        self.has_signalled = true;
    }

    /// The script of the order in progress, what the driver sends for it, whether it has been
    /// fetched, and the place and the model of its device.
    pub fn script(&self) -> Option<(Script, Vec<u8>, bool, Place, u16)> {
        let current = self.current.as_ref()?;
        let script = current.script.clone()?;
        let known = self.devices.get(&current.order.device)?;
        let is_fetched = current.fetched.is_some();
        let place = known.place.clone()?;
        Some((script, current.data.clone(), is_fetched, place, known.model))
    }

    /// Whether it wants nothing more from the devices that it has.
    pub fn is_done(&self) -> bool {
        self.current.is_none() && self.next_plan().is_none()
    }

    /// Takes away the first crash that belongs to this operation, if it is its turn.
    fn crash(&mut self, operation: u16) -> Option<Crash> {
        let mut crashes = self.crashes.iter_mut();
        let index = crashes.position(|crash| crash.operation == operation)?;
        if self.crashes[index].skip > 0 {
            self.crashes[index].skip -= 1;
            return None;
        }
        Some(self.crashes.remove(index))
    }

    /// Answers a request. `is_used` tells whether the controller still uses RAM for a transfer of
    /// the device at a place, or of any device.
    pub fn ask(
        &mut self,
        request: Request,
        now: u64,
        bus: &Bus,
        is_used: impl Fn(Option<&Place>) -> bool,
    ) -> Result<Answer, Failure> {
        if !self.is_connected {
            return Err(Error::Gone.into());
        }
        let operation = match request {
            Request::Arrived { .. } => protocol::usb_devices::ARRIVED,
            Request::Gone { .. } => protocol::usb_devices::GONE,
            Request::Next => protocol::usb_devices::NEXT,
            Request::Done { .. } => protocol::usb_devices::DONE,
            Request::Looked if self.is_disks => protocol::usb_devices::LOOKED,
            other => panic!("the driver has no reason for {other:?}"),
        };
        if let Some(answer) = self.lie(operation, &request) {
            return answer;
        }
        let crash = self.crash(operation);
        if crash.is_some_and(|crash| !crash.has_answered) {
            if let Request::Arrived { device, .. } = request {
                self.note_number(device);
            }
            self.news.push((now, News::Crashed(operation)));
            self.end();
            return Err(Error::Gone.into());
        }
        let answer = self.answer(request, now, bus, is_used);
        if crash.is_some() {
            self.news.push((now, News::Crashed(operation)));
            self.end();
        }
        answer
    }

    /// Breaks a rule, if it is time for that.
    fn lie(&mut self, operation: u16, request: &Request) -> Option<Result<Answer, Failure>> {
        if let Request::Done { order, .. } = request
            && self.lied.remove(order)
        {
            return Some(Ok(Answer::Done));
        }
        let is_now = |lie: &Lie| match lie {
            // It keeps the order in progress, and lies before or after that.
            Lie::Order(_) => operation == NEXT && self.current.is_none(),
            Lie::Error(other, _) => *other == operation,
        };
        let index = self.lies.iter().position(is_now)?;
        Some(match self.lies.remove(index) {
            Lie::Order(order) => {
                self.lied.insert(order.number.get());
                Ok(Answer::Next(Some(order)))
            }
            Lie::Error(_, error) => {
                if let Request::Arrived { device, .. } = request {
                    self.note_number(*device);
                }
                Err(error.into())
            }
        })
    }

    /// "The driver chooses the number, from 1 on, and never uses one twice."
    fn note_number(&mut self, device: u64) {
        assert!((1..1 << 48).contains(&device), "the number {device}");
        assert!(self.used.insert(device), "the number {device} came twice");
    }

    fn answer(
        &mut self,
        request: Request,
        now: u64,
        bus: &Bus,
        is_used: impl Fn(Option<&Place>) -> bool,
    ) -> Result<Answer, Failure> {
        match request {
            Request::Arrived {
                device,
                maker,
                model,
            } => {
                self.note_number(device);
                let bytes = [maker.to_le_bytes(), model.to_le_bytes()].concat();
                let has_these = |place: &&Place| bus.devices[*place].description[8..12] == bytes;
                let places: Vec<&Place> = bus.devices.keys().filter(has_these).collect();
                let place = match places.as_slice() {
                    [place] => Some((*place).clone()),
                    _ => None,
                };
                if let Some(place) = &place {
                    let device = &bus.devices[place];
                    assert!(
                        device.configured != 0 || !device.is_honest,
                        "{place:?} was offered before it was ready"
                    );
                    assert!(!is_used(Some(place)), "nobody has ordered this transfer");
                }
                let is_wanted = !self.refused.contains(&model);
                if is_wanted {
                    self.devices.insert(device, Known { model, place });
                }
                self.news.push((
                    now,
                    News::Arrived {
                        device,
                        ids: (maker, model),
                        is_wanted,
                    },
                ));
                Ok(Answer::Arrived { is_wanted })
            }
            Request::Gone { device } => {
                assert!(
                    self.devices.remove(&device).is_some(),
                    "\"`usb` does not call it for a device that the server did not want, has ordered \
                     to forget, or has passed on\": {device}"
                );
                let current = self.current.as_ref();
                if current.is_some_and(|current| current.order.device == device) {
                    self.current = None;
                    self.ready_at = now + self.delay;
                }
                self.news.push((now, News::Gone(device)));
                Ok(Answer::Gone)
            }
            Request::Next => Ok(Answer::Next(self.next(now))),
            Request::Done {
                order,
                ending,
                bytes,
            } => {
                let current = self.current.take();
                let current = current.unwrap_or_else(|| panic!("the order {order} is over"));
                assert_eq!(order, current.order.number.get(), "another order");
                let fetched = current.fetched.expect("the driver has not fetched it");
                assert!(bytes <= current.order.task.bytes(), "{bytes} are too many");
                let place = self.devices[&current.order.device].place.as_ref();
                assert!(
                    !is_used(place),
                    "after `done`, the controller uses no RAM for this order"
                );
                let length = usize::try_from(bytes).unwrap();
                let data = if let Task::Receive { .. } = current.order.task {
                    self.buffer[..length].to_vec()
                } else {
                    assert!(
                        self.buffer.starts_with(&current.data),
                        "the driver has written to the buffer"
                    );
                    Vec::new()
                };
                self.news.push((
                    now,
                    News::Done(Done {
                        order: current.order,
                        ending,
                        bytes,
                        data,
                        time: now - fetched,
                    }),
                ));
                self.ready_at = now + self.delay;
                Ok(Answer::Done)
            }
            Request::Looked => {
                assert!(!self.has_looked, "a driver calls it once");
                self.has_looked = true;
                self.news.push((now, News::Looked));
                Ok(Answer::Looked)
            }
            other => panic!("the driver has no reason for {other:?}"),
        }
    }

    fn next(&mut self, now: u64) -> Option<Order> {
        let current = self.current.as_mut()?;
        let order = current.order;
        if current.fetched.is_none() {
            current.fetched = Some(now);
            self.buffer[..current.data.len()].copy_from_slice(&current.data);
            self.news.push((now, News::Fetched(order)));
        }
        if matches!(order.task, Task::Forget | Task::PassOn) {
            // "The order is over as soon as it is fetched, and needs no `done`."
            self.current = None;
            self.devices.remove(&order.device);
            self.ready_at = now + self.delay;
        }
        Some(order)
    }
}
