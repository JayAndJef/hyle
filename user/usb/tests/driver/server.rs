//! A server for sticks, on paper: `usb-devices` or `usb-disks`. It is as strict as
//! `docs/spec/usb-devices.md` allows: whatever the page does not name fails the test.

use std::collections::{BTreeMap, VecDeque};
use std::num::NonZeroU64;

use protocol::usb_devices::{Answer, Ending, MAX_BYTES, Order, Request, Task};
use protocol::{Error, Failure};

/// How an order has ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Done {
    /// The number of the device, and that of the order.
    pub device: u64,
    pub order: u64,
    pub time: u64,
    pub ending: Ending,
    /// How many bytes have moved, and what has come.
    pub bytes: u64,
    pub data: Vec<u8>,
}

/// The server, and all that it has heard.
#[derive(Default)]
pub struct Server {
    /// The number of the server that runs.
    running: Option<u64>,
    count: u64,
    /// The one to which the driver is connected.
    connected: Option<u64>,
    /// Signals for the driver.
    pub has_signalled: bool,
    pub has_ended: bool,
    /// Whether it refuses all devices, and what it answers then instead of 0.
    pub refuses: Option<Option<Failure>>,
    /// How often it still ends at the next `arrived`, and then starts again.
    pub crashes: usize,
    /// How often it still ends right after its answer to `arrived`.
    pub ends_after: usize,
    /// All devices that it has, with their names. The last number of all.
    pub known: Vec<(u64, u16, u16)>,
    pub last: u64,
    /// The orders that wait, with what the driver has to send.
    waiting: VecDeque<(Order, Vec<u8>)>,
    /// Every new device gets these at once.
    pub first_orders: Vec<(Task, Vec<u8>)>,
    current: Option<Order>,
    orders: u64,
    buffer: Vec<u8>,
    /// If it is there, the server works by itself: from time to time, it moves data at each device.
    /// The number chooses how much.
    pub script: Option<u64>,
    /// Whether the script passes sticks on that work.
    pub passes_on: bool,
    /// When it gives out its next order, and the devices with an error, with how often in a row.
    pub due: Option<u64>,
    failed: BTreeMap<u64, usize>,
    /// It gives out this order again and again, whatever the driver says.
    pub nonsense: Option<Order>,
    /// When the driver has tried to connect.
    pub attempts: Vec<u64>,
    /// How often it was asked for an order.
    pub fetches: usize,
    pub done: Vec<Done>,
    /// Every `gone`, with its time.
    pub gone: Vec<(u64, u64)>,
    /// Whether it is `usb-disks`, and each `looked`, with its time. The current one can have it once.
    pub is_disks: bool,
    pub looked: Vec<u64>,
    has_looked: bool,
    /// Every `arrived`, with its time, the number and the model.
    pub offers: Vec<(u64, u64, u16)>,
}

impl Server {
    /// `usb-disks`, which does not run yet.
    pub fn disks() -> Self {
        Self {
            is_disks: true,
            ..Self::default()
        }
    }

    pub fn start(&mut self) {
        if self.running.is_some() {
            // Whoever is connected to the old one hears that it has ended.
            self.end();
        }
        self.count += 1;
        self.running = Some(self.count);
        self.known.clear();
        self.waiting.clear();
        self.current = None;
        self.has_looked = false;
        self.buffer = vec![0xee; MAX_BYTES as usize];
    }

    /// Gives out an order of the script. After an error, it resets the device, and forgets it if
    /// that does not help.
    pub fn work(&mut self, now: u64) {
        // Later there is less to find, and the test should end some time.
        let is_busy = self.orders < 60;
        self.due = Some(now + if is_busy { 25_000 } else { 900_000 });
        let Some(script) = &mut self.script else {
            return;
        };
        if self.current.is_some() || !self.waiting.is_empty() || self.known.is_empty() {
            return;
        }
        *script = script.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        let number = *script >> 33;
        let (device, ..) = self.known[number as usize % self.known.len()];
        let bytes = [31, 512, 4_096, 20_480, 700, 31, 512, 65_536][number as usize / 8 % 8];
        let failures = self.failed.get(&device).copied().unwrap_or_default();
        let task = match (failures, number / 64 % 5) {
            (0, 0 | 1) => Task::Send { bytes },
            (0, 2 | 3) => Task::Receive { bytes },
            // After the decision, all sticks but one go to the other server.
            (0, _) if self.passes_on && self.has_looked && number / 512 % 4 == 0 => Task::PassOn,
            (0..3, _) => Task::Reset,
            _ if self.is_disks => Task::PassOn,
            _ => Task::Forget,
        };
        let data = vec![number as u8; bytes as usize];
        self.give(device, task, 300, &data);
    }

    /// Whether the driver is connected to a server that still runs.
    pub fn is_running(&self) -> bool {
        self.is_connected()
    }

    pub fn end(&mut self) {
        if self.connected == self.running.take() {
            self.has_ended |= self.connected.is_some();
        }
        self.has_signalled = false;
    }

    fn is_connected(&self) -> bool {
        self.connected.is_some() && self.connected == self.running
    }

    pub fn connect(&mut self, now: u64) -> Result<(), Failure> {
        assert!(!self.is_connected(), "it is connected already");
        self.attempts.push(now);
        self.connected = self.running;
        self.has_ended = false;
        self.running.map(drop).ok_or(Error::NotFound.into())
    }

    /// Gives out an order.
    pub fn give(&mut self, device: u64, task: Task, milliseconds: u32, data: &[u8]) -> u64 {
        self.orders += 1;
        let order = Order {
            number: NonZeroU64::new(self.orders).unwrap(),
            device,
            task,
            milliseconds,
        };
        self.waiting.push_back((order, data.to_vec()));
        self.has_signalled = true;
        self.orders
    }

    /// Answers a request. `uses_data` says whether the controller can still use the RAM for data.
    pub fn ask(&mut self, request: Request, now: u64, uses_data: bool) -> Result<Answer, Failure> {
        if !self.is_connected() {
            return Err(Error::Gone.into());
        }
        match request {
            Request::Arrived {
                device,
                maker,
                model,
            } => {
                assert!(device > self.last, "the number {device} was used already");
                self.last = device;
                self.offers.push((now, device, model));
                if self.crashes > 0 {
                    self.crashes -= 1;
                    self.end();
                    self.start();
                    return Err(Error::Gone.into());
                }
                if let Some(refusal) = self.refuses {
                    return refusal.map_or(Ok(Answer::Arrived { is_wanted: false }), Err);
                }
                if self.ends_after > 0 {
                    self.ends_after -= 1;
                    self.end();
                    return Ok(Answer::Arrived { is_wanted: true });
                }
                self.known.push((device, maker, model));
                for (task, data) in self.first_orders.clone() {
                    self.give(device, task, 2_000, &data);
                }
                Ok(Answer::Arrived { is_wanted: true })
            }
            Request::Gone { device } => {
                let count = self.known.len();
                self.known.retain(|known| known.0 != device);
                assert_ne!(self.known.len(), count, "it does not have {device}");
                self.waiting.retain(|(order, _)| order.device != device);
                if self.current.is_some_and(|order| order.device == device) {
                    self.current = None;
                }
                self.gone.push((now, device));
                Ok(Answer::Gone)
            }
            Request::Next => {
                self.fetches += 1;
                if self.nonsense.is_some() {
                    return Ok(Answer::Next(self.nonsense));
                }
                assert_eq!(self.current, None, "one after the other");
                if let Some((order, data)) = self.waiting.pop_front() {
                    self.buffer[..data.len()].copy_from_slice(&data);
                    if matches!(order.task, Task::Forget | Task::PassOn) {
                        self.known.retain(|known| known.0 != order.device);
                    } else {
                        self.current = Some(order);
                    }
                    return Ok(Answer::Next(Some(order)));
                }
                Ok(Answer::Next(None))
            }
            Request::Done {
                order,
                ending,
                bytes,
            } => {
                assert!(!uses_data, "the controller still uses the RAM");
                if self.nonsense.is_some() {
                    return Ok(Answer::Done);
                }
                let current = self.current.take().expect("there is no order");
                assert_eq!(order, current.number.get());
                assert!(bytes <= current.task.bytes());
                let data = match current.task {
                    Task::Receive { .. } => self.buffer[..bytes as usize].to_vec(),
                    _ => Vec::new(),
                };
                if ending != Ending::Worked {
                    *self.failed.entry(current.device).or_default() += 1;
                } else if current.task == Task::Reset {
                    self.failed.remove(&current.device);
                }
                self.done.push(Done {
                    device: current.device,
                    order,
                    time: now,
                    ending,
                    bytes,
                    data,
                });
                Ok(Answer::Done)
            }
            Request::Looked if self.is_disks => {
                assert!(!self.has_looked, "a driver calls it once");
                self.has_looked = true;
                self.looked.push(now);
                Ok(Answer::Looked)
            }
            _ => panic!("nobody needs {request:?} here"),
        }
    }

    /// Lets the driver read the buffer, for the order in progress.
    pub fn read(&self, place: usize, copy: &mut [u8]) {
        let Some(Order {
            task: Task::Send { bytes },
            ..
        }) = self.current
        else {
            panic!("the buffer belongs to the server");
        };
        assert!(place + copy.len() <= bytes as usize);
        copy.copy_from_slice(&self.buffer[place..place + copy.len()]);
    }

    /// Lets it write there.
    pub fn write(&mut self, place: usize, bytes: &[u8]) {
        if !self.is_connected() {
            return;
        }
        let Some(Order {
            task: Task::Receive { bytes: most },
            ..
        }) = self.current
        else {
            panic!("the buffer belongs to the server");
        };
        assert!(place + bytes.len() <= most as usize);
        self.buffer[place..place + bytes.len()].copy_from_slice(bytes);
    }
}
