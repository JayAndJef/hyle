//! The half of a server that the drivers for USB see: protocol 15, as
//! `docs/spec/usb-devices.md` specifies it.
//!
//! [`Drivers`] only remembers. It answers every request at once, and never looks at what is on a
//! stick. The work with a stick goes on elsewhere. Whenever something has happened that the work
//! could wait for, this calls [`News::set`].

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::Cell;
use core::fmt;
use core::num::NonZeroU64;

use abi::SlotName;
use protocol::memory::Pages;
use protocol::usb_devices::{self, Answer, Ending, Request, Task};
use protocol::{Argument, Error, Failure, ProgramNumber, TypedRequest};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context};

use crate::number::narrow;

/// The time in a "forget" or "pass on", in thousandths of a second. It means nothing, because such
/// an order is over as soon as it is fetched.
const LAST_ORDER_TIME: u32 = 30_000;

/// Says whether something has happened since somebody has looked.
#[derive(Clone, Debug, Default)]
pub struct News(Rc<Cell<bool>>);

impl News {
    /// Something has happened.
    pub fn set(&self) {
        self.0.set(true);
    }

    /// Returns whether something has happened.
    #[must_use]
    pub fn is_set(&self) -> bool {
        self.0.get()
    }

    /// Everything has been looked at.
    pub fn clear(&self) {
        self.0.set(false);
    }
}

/// A device that a driver has offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    /// Who has made it, as it says.
    pub maker: u16,
    /// Which model it is, as it says.
    pub model: u16,
}

impl fmt::Display for Device {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:04x}:{:04x}", self.maker, self.model)
    }
}

/// Tells devices apart. No two have the same key, also if one is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    /// The driver.
    driver: ProgramNumber,
    /// The number that it has given to the device.
    number: u64,
}

/// What becomes of a device that the server does not want any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    /// The driver ignores it until somebody pulls it out.
    Forget,
    /// The driver offers it to the next server.
    PassOn,
}

/// What a driver has.
#[derive(Debug, Default)]
struct Driver {
    /// The slot of its Notification.
    listener: Option<SlotName>,
    /// The order in progress.
    order: Option<Current>,
    /// Whether it has said that it has looked at everything.
    has_looked: bool,
}

/// An order in progress.
#[derive(Clone, Copy, Debug)]
struct Current {
    /// The order, as the driver sees it.
    order: usb_devices::Order,
    /// Until when the driver has to say how it has ended.
    until: u64,
}

/// What the server does with a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Use {
    /// It has not looked at it yet, because it is busy with another one.
    Waiting,
    /// This is the one that gets orders.
    Chosen,
    /// It has looked at it, and has not decided yet.
    Kept,
    /// The driver shall let it go, and has not heard of that yet.
    Unwanted(Leave),
}

/// A device that a driver has offered.
#[derive(Clone, Copy, Debug)]
struct Known {
    /// Its driver, and its number there.
    key: Key,
    /// What it says it is.
    device: Device,
    /// What the server does with it.
    state: Use,
}

/// How the order of the device in use has ended.
#[derive(Clone, Copy, Debug)]
pub struct Ended {
    /// Whether it has worked.
    pub ending: Ending,
    /// How many bytes have moved. Never more than ordered.
    pub bytes: usize,
}

/// The drivers with their buffers, their devices and their orders.
#[derive(Debug)]
pub struct Drivers<C = SystemCalls> {
    /// The drivers.
    clients: Clients<Driver, { usb_devices::MAX_CLIENTS }, C>,
    /// The slots for their Notifications.
    listeners: [SlotName; usb_devices::MAX_CLIENTS],
    /// All devices that a driver could still ask about.
    devices: Vec<Known>,
    /// How many of them there can be.
    most_devices: usize,
    /// The number of the last order.
    orders: u64,
    /// How the last order of the device in use has ended.
    ended: Option<Ended>,
    /// Says that something has happened.
    news: News,
}

impl<C: RootCalls> Drivers<C> {
    /// Has no clients yet. The server hears of the end of a program at the Notification `gone`,
    /// which has the badge [`GONE`](crate::GONE). It keeps the Notifications of the drivers in the
    /// slots `listeners`, and remembers `most_devices` devices, of all drivers together.
    ///
    /// # Errors
    /// As for [`Root::listen`].
    pub fn new(
        root: Root<C>,
        gone: SlotName,
        listeners: [SlotName; usb_devices::MAX_CLIENTS],
        most_devices: usize,
    ) -> Result<Self, Failure> {
        Ok(Self {
            clients: Clients::new(root, gone)?,
            listeners,
            devices: Vec::new(),
            most_devices,
            orders: 0,
            ended: None,
            news: News::default(),
        })
    }

    /// Returns what says that something has happened.
    pub fn news(&self) -> News {
        self.news.clone()
    }

    /// Returns whether a program is a driver.
    pub fn is_driver(&mut self, program: ProgramNumber) -> bool {
        self.clients.find(program).is_some()
    }

    // What the work needs.

    /// Takes the next device that waits, if none is in use.
    pub fn use_next(&mut self) -> Option<(Key, Device)> {
        if self.in_use().is_some() {
            return None;
        }
        let mut devices = self.devices.iter_mut();
        let known = devices.find(|known| known.state == Use::Waiting)?;
        known.state = Use::Chosen;
        self.ended = None;
        Some((known.key, known.device))
    }

    /// Does not use the device in use any more, but keeps it for later.
    pub fn put_aside(&mut self) {
        let mut devices = self.devices.iter_mut();
        if let Some(known) = devices.find(|known| known.state == Use::Chosen) {
            known.state = Use::Kept;
        }
        self.ended = None;
    }

    /// Uses a device again that was [put aside](Self::put_aside). Returns whether it is still
    /// there.
    pub fn use_again(&mut self, key: Key) -> bool {
        self.put_aside();
        let mut devices = self.devices.iter_mut();
        let known = devices.find(|known| known.key == key && known.state == Use::Kept);
        known.map(|known| known.state = Use::Chosen).is_some()
    }

    /// Returns whether the driver still has this device, and the server has not let it go.
    pub fn has(&self, key: Key) -> bool {
        let mut devices = self.devices.iter();
        devices.any(|known| known.key == key && !matches!(known.state, Use::Unwanted(_)))
    }

    /// Returns the device in use.
    fn in_use(&self) -> Option<Known> {
        let mut devices = self.devices.iter();
        devices.find(|known| known.state == Use::Chosen).copied()
    }

    /// Returns whether a device is in use.
    pub fn has_device(&self) -> bool {
        self.in_use().is_some()
    }

    /// Returns until when the driver of the device in use has time for an older order, of a device
    /// that is not used any more. `None` if it can get another one.
    pub fn busy_until(&mut self) -> Option<u64> {
        let driver = self.in_use()?.key.driver;
        self.clients.find(driver)?.order.map(|order| order.until)
    }

    /// Gives an order for the device in use, which may take so many `milliseconds`. `bytes` go to
    /// the buffer before. `until` is when the driver has to say how it has ended. Returns the
    /// Notification to signal. `None` if there is no device, or its driver cannot get orders.
    pub fn give(
        &mut self,
        task: Task,
        bytes: &[u8],
        milliseconds: u32,
        until: u64,
    ) -> Option<SlotName> {
        let Key { driver, number } = self.in_use()?.key;
        self.orders = self.orders.checked_add(1)?;
        let order = usb_devices::Order {
            number: NonZeroU64::new(self.orders)?,
            device: number,
            task,
            milliseconds,
        };
        let buffer = self.clients.buffer(driver).ok()?;
        buffer.write(0, bytes).ok()?;
        let driver = self.clients.find(driver)?;
        driver.order = Some(Current { order, until });
        self.ended = None;
        driver.listener
    }

    /// Returns how the last order has ended, once.
    pub const fn take_ended(&mut self) -> Option<Ended> {
        self.ended.take()
    }

    /// Copies what the driver has received.
    ///
    /// # Errors
    /// [`Error::Gone`] and [`Error::NotAllowed`] if there is no device or no buffer any more.
    pub fn copy_received(&mut self, bytes: &mut [u8]) -> Result<(), Error> {
        let known = self.in_use().ok_or(Error::Gone)?;
        let buffer = self.clients.buffer(known.key.driver)?;
        buffer.read(0, bytes).map_err(|_| Error::Gone)
    }

    /// Ignores the driver of the device in use, because it does not answer. The device counts as
    /// gone.
    pub fn ignore_driver(&mut self) {
        let Some(known) = self.in_use() else {
            return;
        };
        if let Some(driver) = self.clients.find(known.key.driver) {
            driver.order = None;
        }
        // It would not fetch an order for another device either.
        self.devices
            .retain(|other| other.key.driver != known.key.driver);
    }

    /// Stops using the device. Returns the Notification to signal if its driver has to hear of
    /// that.
    pub fn release(&mut self, leave: Leave) -> Option<SlotName> {
        let mut devices = self.devices.iter_mut();
        let known = devices.find(|known| known.state == Use::Chosen)?;
        known.state = Use::Unwanted(leave);
        let driver = known.key.driver;
        self.ended = None;
        self.clients.find(driver)?.listener
    }

    /// Lets all devices go but the one in use. Returns them with the Notifications to signal.
    pub fn release_others(&mut self, leave: Leave) -> Vec<(Device, Option<SlotName>)> {
        let mut released = Vec::new();
        for known in &mut self.devices {
            if !matches!(known.state, Use::Waiting | Use::Kept) {
                continue;
            }
            known.state = Use::Unwanted(leave);
            let driver = self.clients.find(known.key.driver);
            released.push((known.device, driver.and_then(|driver| driver.listener)));
        }
        released
    }

    // Requests of the drivers.

    /// Answers a driver. [`Request::Arrived`] and [`Request::Looked`] are not for this:
    /// [`arrived`](Self::arrived) and [`looked`](Self::looked) need the server.
    ///
    /// # Errors
    /// Those of the protocol. [`Error::UnknownOperation`] for the two others.
    pub fn answer<R: TypedRequest>(
        &mut self,
        request: Request,
        call: &mut Call<'_, R>,
    ) -> Result<Answer, Error> {
        let client = call.client();
        match request {
            Request::Describe => Ok(Answer::Describe {
                version: usb_devices::VERSION,
            }),
            Request::Buffer => {
                let pages = Pages::new(usb_devices::BUFFER_PAGES).ok_or(Error::LimitReached)?;
                self.clients.open_buffer(client, pages).map(Answer::Buffer)
            }
            Request::Listen { .. } => {
                self.listen(client, call)?;
                Ok(Answer::Listen)
            }
            Request::Gone { device } => {
                self.gone(client, device)?;
                Ok(Answer::Gone)
            }
            Request::Next => {
                self.clients.buffer(client)?;
                Ok(Answer::Next(self.next(client)))
            }
            Request::Done {
                order,
                ending,
                bytes,
            } => {
                self.done(client, order, ending, bytes)?;
                self.signal_if_unwanted(client, call);
                Ok(Answer::Done)
            }
            Request::Arrived { .. } | Request::Looked => Err(Error::UnknownOperation),
        }
    }

    /// Keeps the Notification of a driver.
    fn listen<R: TypedRequest>(
        &mut self,
        client: ProgramNumber,
        call: &mut Call<'_, R>,
    ) -> Result<(), Error> {
        let used = |slot: &SlotName| {
            let mut drivers = self.clients.iter();
            drivers.any(|driver| driver.listener == Some(*slot))
        };
        let free = self.listeners.iter().find(|slot| !used(slot)).copied();
        let is_new = self.clients.find(client).is_none();
        let driver = self.clients.find_or_add(client)?;
        let slot = driver.listener.or(free).ok_or(Error::LimitReached)?;
        let result = call.take_notification(slot);
        if result.is_ok() {
            driver.listener = Some(slot);
        } else if is_new {
            self.clients.forget(client);
        }
        result
    }

    /// A driver offers a device. `is_wanted` says what the server thinks of it. Returns the key of
    /// the device, or `None` if the server does not want it, or has no room for it.
    ///
    /// # Errors
    /// Those of the protocol.
    pub fn arrived(
        &mut self,
        client: ProgramNumber,
        number: u64,
        device: Device,
        is_wanted: bool,
    ) -> Result<Option<Key>, Error> {
        self.clients.buffer(client)?;
        if !self.listens(client) {
            return Err(Error::NotAllowed);
        }
        let key = Key {
            driver: client,
            number,
        };
        if self.devices.iter().any(|known| known.key == key) {
            return Err(Error::AlreadyExists);
        }
        if !is_wanted || self.devices.len() >= self.most_devices {
            return Ok(None);
        }
        self.devices.push(Known {
            key,
            device,
            state: Use::Waiting,
        });
        self.news.set();
        Ok(Some(key))
    }

    /// Returns whether a driver has called `listen`.
    fn listens(&mut self, client: ProgramNumber) -> bool {
        let driver = self.clients.find(client);
        driver.is_some_and(|driver| driver.listener.is_some())
    }

    /// A driver says that it has looked at everything. `is_expected` says whether that means
    /// something to this server.
    ///
    /// # Errors
    /// Those of the protocol.
    pub fn looked(&mut self, client: ProgramNumber, is_expected: bool) -> Result<(), Error> {
        if !self.listens(client) {
            return Err(Error::NotAllowed);
        }
        let driver = self.clients.find(client).ok_or(Error::NotAllowed)?;
        if !is_expected || driver.has_looked {
            return Err(Error::AlreadyExists);
        }
        driver.has_looked = true;
        self.news.set();
        Ok(())
    }

    /// A device was pulled out.
    fn gone(&mut self, client: ProgramNumber, number: u64) -> Result<(), Error> {
        let key = Key {
            driver: client,
            number,
        };
        let mut devices = self.devices.iter();
        let index = devices.position(|known| known.key == key);
        self.devices.remove(index.ok_or(Error::NotFound)?);
        if let Some(driver) = self.clients.find(client) {
            driver.order = driver
                .order
                .filter(|current| current.order.device != number);
        }
        self.news.set();
        Ok(())
    }

    /// Returns the order for a driver.
    fn next(&mut self, client: ProgramNumber) -> Option<usb_devices::Order> {
        let driver = self.clients.find(client)?;
        if let Some(current) = driver.order {
            return Some(current.order);
        }
        let mut devices = self.devices.iter().enumerate();
        let (index, leave) = devices.find_map(|(index, known)| match known.state {
            Use::Unwanted(leave) if known.key.driver == client => Some((index, leave)),
            _ => None,
        })?;
        self.orders = self.orders.checked_add(1)?;
        let number = NonZeroU64::new(self.orders)?;
        let known = self.devices.remove(index);
        Some(usb_devices::Order {
            number,
            device: known.key.number,
            task: match leave {
                Leave::Forget => Task::Forget,
                Leave::PassOn => Task::PassOn,
            },
            milliseconds: LAST_ORDER_TIME,
        })
    }

    /// An order has ended.
    fn done(
        &mut self,
        client: ProgramNumber,
        number: u64,
        ending: Ending,
        bytes: u64,
    ) -> Result<(), Error> {
        let too_many = Error::InvalidArgument(Argument::Word3);
        if bytes > usb_devices::MAX_BYTES {
            return Err(too_many);
        }
        let driver = self.clients.find(client).ok_or(Error::NotFound)?;
        let current = driver.order.map(|current| current.order);
        let current = current.filter(|order| order.number.get() == number);
        let order = current.ok_or(Error::NotFound)?;
        if bytes > order.task.bytes() {
            return Err(too_many);
        }
        driver.order = None;
        let key = Key {
            driver: client,
            number: order.device,
        };
        if self.in_use().is_some_and(|known| known.key == key) {
            self.ended = Some(Ended {
                ending,
                bytes: narrow(bytes),
            });
        }
        // Somebody can also wait until the driver is free.
        self.news.set();
        Ok(())
    }

    /// Signals a driver that has to let a device go, but was busy until now.
    fn signal_if_unwanted<R: TypedRequest>(
        &mut self,
        client: ProgramNumber,
        call: &mut Call<'_, R>,
    ) {
        let mut devices = self.devices.iter();
        let is_unwanted = devices
            .any(|known| known.key.driver == client && matches!(known.state, Use::Unwanted(_)));
        let listener = self.clients.find(client).and_then(|driver| driver.listener);
        if let Some(slot) = listener.filter(|_| is_unwanted)
            && !call.signal(slot)
        {
            self.lose_listener(slot);
        }
    }

    // The end of others.

    /// A Notification cannot be signalled any more. Its slot is empty.
    pub fn lose_listener(&mut self, slot: SlotName) {
        for (_, driver) in self.clients.iter_mut() {
            driver.listener = driver.listener.filter(|own| *own != slot);
        }
    }

    /// Forgets a program that has ended, with all its devices. Returns whether it has said before
    /// that it has looked at everything. `None` if it was no driver.
    pub fn forget<R: TypedRequest>(
        &mut self,
        ended: ProgramNumber,
        context: &mut Context<'_, R>,
    ) -> Option<bool> {
        let driver = self.clients.forget_one(ended)?;
        if let Some(slot) = driver.listener {
            context.delete(slot);
        }
        self.devices.retain(|known| known.key.driver != ended);
        self.news.set();
        Some(driver.has_looked)
    }
}
