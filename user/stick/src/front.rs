//! What the clients see: orders for the drivers, and jobs from the file server.
//!
//! [`Front`] is a [`Server`] that only remembers. It answers every request at once, and never
//! looks at what is on a stick. The work with the stick goes on elsewhere. Whenever something has
//! happened that the work could wait for, the front calls [`News::set`].

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::Cell;
use core::num::NonZeroU64;

use abi::SlotName;
use protocol::common::Buffer;
use protocol::files::DISK_FAILED;
use protocol::memory::Pages;
use protocol::stick::{self, Outcome};
use protocol::usb_devices::{self, Ending, Task};
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::root::{Root, RootCalls};
use runtime::server::{self, Call, Context, Server};

use crate::host::{Device, Work};
use crate::jobs::{Finding, Job};
use crate::line::ORDER_LIMIT;
use crate::names::check_path;
use crate::number::{narrow, wide};

/// The bit for the end of a program that the server watches.
pub const GONE: u64 = 1 << 0;

/// The bit for the alarm at the clock.
pub const ALARM: u64 = 1 << 1;

/// How many devices the server remembers at once, of all drivers together. With more, it wants no
/// other.
const MOST_DEVICES: usize = 8;

/// How many lines wait for the log at most.
const MOST_NOTES: usize = 8;

/// The slots in which the server keeps the Notifications of its clients.
#[derive(Clone, Copy, Debug)]
pub struct Listeners {
    /// One for each driver.
    pub drivers: [SlotName; usb_devices::MAX_CLIENTS],
    /// The one of the file server.
    pub files: SlotName,
}

/// Says whether something has happened since somebody has looked.
#[derive(Clone, Debug, Default)]
pub(crate) struct News(Rc<Cell<bool>>);

impl News {
    /// Something has happened.
    pub(crate) fn set(&self) {
        self.0.set(true);
    }

    /// Returns whether something has happened.
    pub(crate) fn is_set(&self) -> bool {
        self.0.get()
    }

    /// Everything has been looked at.
    pub(crate) fn clear(&self) {
        self.0.set(false);
    }
}

/// What a driver has.
#[derive(Debug, Default)]
struct Driver {
    /// The slot of its Notification.
    listener: Option<SlotName>,
    /// The order in progress.
    order: Option<Current>,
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
    /// This is the one.
    Chosen,
    /// The driver shall forget it, and has not heard of that yet.
    Unwanted,
}

/// A device that a driver has offered.
#[derive(Clone, Copy, Debug)]
struct Known {
    /// Its driver.
    driver: ProgramNumber,
    /// Its number there.
    number: u64,
    /// What it says it is.
    device: Device,
    /// What the server does with it.
    state: Use,
}

/// The one client with jobs.
#[derive(Debug, Default)]
struct FileServer {
    /// The slot of its Notification.
    listener: Option<SlotName>,
}

/// The one job. The program is `None` if the client has ended meanwhile.
#[derive(Debug)]
enum Progress {
    /// There is none.
    None,
    /// Nobody has begun with it.
    Begun(Option<ProgramNumber>, Job),
    /// It is being carried out.
    Running(Option<ProgramNumber>),
    /// The client has not fetched the result yet.
    Finished(ProgramNumber, Result<Outcome, Error>),
}

/// Something that must be written to the log.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Note {
    /// A device was ignored, because there is a stick.
    Ignored(Device),
}

/// How the order of the device in use has ended.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ended {
    /// Whether it has worked.
    pub(crate) ending: Ending,
    /// How many bytes have moved.
    pub(crate) bytes: usize,
}

/// Everything that the clients see.
#[derive(Debug)]
pub struct Front<C = SystemCalls> {
    /// Says who has ended.
    root: Root<C>,
    /// The drivers, with their buffers.
    drivers: Clients<Driver, { usb_devices::MAX_CLIENTS }, C>,
    /// The client with jobs, with its buffer.
    files: Clients<FileServer, 1, C>,
    /// The slots for Notifications.
    listeners: Listeners,
    /// All devices that a driver could still ask about.
    devices: Vec<Known>,
    /// The number of the last order.
    orders: u64,
    /// How the last order of the device in use has ended.
    ended: Option<Ended>,
    /// The number of the last stick.
    sticks: u64,
    /// Whether there is one, and whether it can be written.
    stick: Option<bool>,
    /// The job.
    progress: Progress,
    /// The memory for the bytes of a job, while no job is running.
    data: Vec<u8>,
    /// What must be written to the log.
    notes: Vec<Note>,
    /// Signals that have come.
    signals: u64,
    /// Says that something has happened.
    news: News,
}

/// What a client can ask: a driver, or the file server.
type Request = Either<usb_devices::Request, stick::Request>;

/// The answers to that.
type Answer = Either<usb_devices::Answer, stick::Answer>;

impl<C: RootCalls> Front<C> {
    /// Has no clients yet. The server hears of the end of a program at the Notification `gone`,
    /// which has the badge [`GONE`].
    ///
    /// # Errors
    /// As for [`Root::listen`], and [`Error::OutOfMemory`].
    pub fn new(root: Root<C>, gone: SlotName, listeners: Listeners) -> Result<Self, Failure> {
        let mut data = Vec::new();
        data.try_reserve_exact(narrow(stick::MAX_BYTES))
            .map_err(|_| Error::OutOfMemory)?;
        Ok(Self {
            root,
            drivers: Clients::new(root, gone)?,
            files: Clients::new(root, gone)?,
            listeners,
            devices: Vec::new(),
            orders: 0,
            ended: None,
            sticks: 0,
            stick: None,
            progress: Progress::None,
            data,
            notes: Vec::new(),
            signals: 0,
            news: News::default(),
        })
    }

    /// Returns what says that something has happened.
    pub(crate) fn news(&self) -> News {
        self.news.clone()
    }

    /// Returns the signals that have come since the last call.
    pub(crate) const fn take_signals(&mut self) -> u64 {
        core::mem::replace(&mut self.signals, 0)
    }

    /// Returns something for the log.
    pub(crate) fn take_note(&mut self) -> Option<Note> {
        (!self.notes.is_empty()).then(|| self.notes.remove(0))
    }

    // The device.

    /// Takes the next device that waits, if none is in use.
    pub(crate) fn use_next(&mut self) -> Option<Device> {
        if self.in_use().is_some() {
            return None;
        }
        let mut devices = self.devices.iter_mut();
        let known = devices.find(|known| known.state == Use::Waiting)?;
        known.state = Use::Chosen;
        self.ended = None;
        Some(known.device)
    }

    /// Returns the device in use.
    fn in_use(&self) -> Option<Known> {
        let mut devices = self.devices.iter();
        devices.find(|known| known.state == Use::Chosen).copied()
    }

    /// Returns whether a device is in use.
    pub(crate) fn has_device(&self) -> bool {
        self.in_use().is_some()
    }

    /// Returns until when the driver of the device in use has time for an older order, of a device
    /// that is not used any more. `None` if it can get another one.
    pub(crate) fn busy_until(&mut self) -> Option<u64> {
        let driver = self.in_use()?.driver;
        self.drivers.find(driver)?.order.map(|order| order.until)
    }

    /// Gives an order for the device in use. `bytes` go to the buffer before. Returns the
    /// Notification to signal. `None` if there is no device, or its driver cannot get orders.
    pub(crate) fn give(&mut self, task: Task, bytes: &[u8], until: u64) -> Option<SlotName> {
        let known = self.in_use()?;
        self.orders = self.orders.checked_add(1)?;
        let order = usb_devices::Order {
            number: NonZeroU64::new(self.orders)?,
            device: known.number,
            task,
            milliseconds: ORDER_LIMIT,
        };
        self.drivers
            .buffer(known.driver)
            .ok()?
            .write(0, bytes)
            .ok()?;
        let driver = self.drivers.find(known.driver)?;
        driver.order = Some(Current { order, until });
        self.ended = None;
        driver.listener
    }

    /// Returns how the last order has ended, once.
    pub(crate) const fn take_ended(&mut self) -> Option<Ended> {
        self.ended.take()
    }

    /// Copies what the driver has received.
    pub(crate) fn copy_received(&mut self, bytes: &mut [u8]) -> Result<(), Error> {
        let known = self.in_use().ok_or(Error::Gone)?;
        let buffer = self.drivers.buffer(known.driver)?;
        buffer.read(0, bytes).map_err(|_| Error::Gone)
    }

    /// Ignores the driver of the device in use, because it does not answer. The device counts as
    /// gone.
    pub(crate) fn ignore_driver(&mut self) {
        let Some(known) = self.in_use() else {
            return;
        };
        if let Some(driver) = self.drivers.find(known.driver) {
            driver.order = None;
        }
        // It would not fetch an order for another device either.
        self.devices.retain(|other| other.driver != known.driver);
    }

    /// Stops using the device. Returns the Notification to signal if its driver has to hear of
    /// that.
    pub(crate) fn release(&mut self) -> Option<SlotName> {
        let mut devices = self.devices.iter_mut();
        let known = devices.find(|known| known.state == Use::Chosen)?;
        known.state = Use::Unwanted;
        let driver = known.driver;
        self.ended = None;
        self.drivers.find(driver)?.listener
    }

    /// Refuses all devices that wait, because there is a stick now. Returns the Notifications to
    /// signal.
    fn refuse_waiting(&mut self) -> Vec<SlotName> {
        let mut listeners = Vec::new();
        for known in &mut self.devices {
            if known.state != Use::Waiting {
                continue;
            }
            known.state = Use::Unwanted;
            if self.notes.len() < MOST_NOTES {
                self.notes.push(Note::Ignored(known.device));
            }
            let driver = self.drivers.find(known.driver);
            listeners.extend(driver.and_then(|driver| driver.listener));
        }
        listeners
    }

    // The stick and its jobs.

    /// Says that there is a stick, under a new number. Returns the Notifications to signal.
    pub(crate) fn open_stick(&mut self, is_writable: bool) -> Vec<SlotName> {
        self.sticks = self.sticks.saturating_add(1);
        self.stick = Some(is_writable);
        self.refuse_waiting()
    }

    /// Says that the stick can only be read.
    pub(crate) const fn protect_stick(&mut self) {
        if let Some(is_writable) = &mut self.stick {
            *is_writable = false;
        }
    }

    /// Says that there is no stick any more. Returns the Notification to signal, if a job fails
    /// with that.
    pub(crate) fn close_stick(&mut self) -> Option<SlotName> {
        self.stick = None;
        if !matches!(self.progress, Progress::Begun(..)) {
            return None;
        }
        self.finish(Err(DISK_FAILED), None)
    }

    /// Takes the job that has begun.
    pub(crate) fn take_job(&mut self) -> Option<Work> {
        match core::mem::replace(&mut self.progress, Progress::None) {
            Progress::Begun(client, job) => {
                self.progress = Progress::Running(client);
                Some(Work {
                    job,
                    data: core::mem::take(&mut self.data),
                })
            }
            other => {
                self.progress = other;
                None
            }
        }
    }

    /// Notes how the job has ended, and puts what it has found into the buffer. Returns the
    /// Notification to signal.
    pub(crate) fn finish_job(
        &mut self,
        result: Result<Finding, Error>,
        data: Vec<u8>,
    ) -> Option<SlotName> {
        let listener = self.finish(result, Some(&data));
        self.data = data;
        listener
    }

    /// Does the work of [`finish_job`](Self::finish_job).
    fn finish(
        &mut self,
        result: Result<Finding, Error>,
        data: Option<&Vec<u8>>,
    ) -> Option<SlotName> {
        let progress = core::mem::replace(&mut self.progress, Progress::None);
        let (Progress::Begun(Some(client), _) | Progress::Running(Some(client))) = progress else {
            // Nobody waits for it any more.
            return None;
        };
        let result = result.and_then(|finding| {
            let buffer = self.files.buffer(client)?;
            let outside = |_| DISK_FAILED;
            if let Some(path) = &finding.path {
                // It can have another length than the path of the request, if a letter has another
                // length in the other case. So it ends with a 0, which no path contains. It may
                // reach into the place of the second path, but not to the data.
                let end = wide(path.len());
                if end >= wide(stick::DATA) {
                    return Err(DISK_FAILED);
                }
                buffer.write(0, path.as_bytes()).map_err(outside)?;
                buffer.write(end, &[0]).map_err(outside)?;
            }
            if let Some(data) = data.filter(|_| finding.has_data) {
                buffer.write(wide(stick::DATA), data).map_err(outside)?;
            }
            Ok(finding.outcome)
        });
        self.progress = Progress::Finished(client, result);
        self.files.find(client)?.listener
    }

    // Requests of the drivers.

    /// Answers a driver.
    fn driver_asks(
        &mut self,
        request: usb_devices::Request,
        call: &mut Call<'_, Request>,
    ) -> Result<usb_devices::Answer, Error> {
        use usb_devices::{Answer, Request};
        let client = call.client();
        if !matches!(request, Request::Describe) && self.files.find(client).is_some() {
            return Err(Error::NotAllowed);
        }
        match request {
            Request::Describe => Ok(Answer::Describe {
                version: usb_devices::VERSION,
            }),
            Request::Buffer => {
                let pages = Pages::new(usb_devices::BUFFER_PAGES).ok_or(Error::LimitReached)?;
                self.drivers.open_buffer(client, pages).map(Answer::Buffer)
            }
            Request::Listen { .. } => {
                self.driver_listens(client, call)?;
                Ok(Answer::Listen)
            }
            Request::Arrived {
                device,
                maker,
                model,
            } => {
                let is_wanted = self.arrived(client, device, Device { maker, model })?;
                Ok(Answer::Arrived { is_wanted })
            }
            Request::Gone { device } => {
                self.gone(client, device)?;
                Ok(Answer::Gone)
            }
            Request::Next => {
                self.drivers.buffer(client)?;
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
            // That is for the server that looks for a stick with `/home`.
            Request::Looked => {
                let driver = self.drivers.find(client);
                let listens = driver.is_some_and(|driver| driver.listener.is_some());
                Err(if listens {
                    Error::AlreadyExists
                } else {
                    Error::NotAllowed
                })
            }
        }
    }

    /// Keeps the Notification of a driver.
    fn driver_listens(
        &mut self,
        client: ProgramNumber,
        call: &mut Call<'_, Request>,
    ) -> Result<(), Error> {
        let used = |slot: &SlotName| {
            let mut drivers = self.drivers.iter();
            drivers.any(|driver| driver.listener == Some(*slot))
        };
        let free = self.listeners.drivers.iter().find(|slot| !used(slot));
        let free = free.copied();
        let is_new = self.drivers.find(client).is_none();
        let driver = self.drivers.find_or_add(client)?;
        let slot = driver.listener.or(free).ok_or(Error::LimitReached)?;
        let result = call.take_notification(slot);
        if result.is_ok() {
            driver.listener = Some(slot);
        } else if is_new {
            self.drivers.forget(client);
        }
        result
    }

    /// A driver offers a device. Returns whether the server wants it.
    fn arrived(
        &mut self,
        client: ProgramNumber,
        number: u64,
        device: Device,
    ) -> Result<bool, Error> {
        self.drivers.buffer(client)?;
        let driver = self.drivers.find(client);
        if driver.is_none_or(|driver| driver.listener.is_none()) {
            return Err(Error::NotAllowed);
        }
        let mut devices = self.devices.iter();
        if devices.any(|known| known.driver == client && known.number == number) {
            return Err(Error::AlreadyExists);
        }
        if self.stick.is_some() {
            if self.notes.len() < MOST_NOTES {
                self.notes.push(Note::Ignored(device));
                self.news.set();
            }
            return Ok(false);
        }
        if self.devices.len() >= MOST_DEVICES {
            return Ok(false);
        }
        self.devices.push(Known {
            driver: client,
            number,
            device,
            state: Use::Waiting,
        });
        self.news.set();
        Ok(true)
    }

    /// A device was pulled out.
    fn gone(&mut self, client: ProgramNumber, number: u64) -> Result<(), Error> {
        let mut devices = self.devices.iter();
        let is_it = |known: &Known| known.driver == client && known.number == number;
        let index = devices.position(is_it).ok_or(Error::NotFound)?;
        self.devices.remove(index);
        if let Some(driver) = self.drivers.find(client) {
            driver.order = driver
                .order
                .filter(|current| current.order.device != number);
        }
        self.news.set();
        Ok(())
    }

    /// Returns the order for a driver.
    fn next(&mut self, client: ProgramNumber) -> Option<usb_devices::Order> {
        let driver = self.drivers.find(client)?;
        if let Some(current) = driver.order {
            return Some(current.order);
        }
        let mut devices = self.devices.iter();
        let is_it = |known: &Known| known.driver == client && known.state == Use::Unwanted;
        let index = devices.position(is_it)?;
        self.orders = self.orders.checked_add(1)?;
        let number = NonZeroU64::new(self.orders)?;
        let known = self.devices.remove(index);
        Some(usb_devices::Order {
            number,
            device: known.number,
            task: Task::Forget,
            milliseconds: ORDER_LIMIT,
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
        let driver = self.drivers.find(client).ok_or(Error::NotFound)?;
        let current = driver.order.map(|current| current.order);
        let current = current.filter(|order| order.number.get() == number);
        let order = current.ok_or(Error::NotFound)?;
        if bytes > order.task.bytes() {
            return Err(too_many);
        }
        driver.order = None;
        let mut devices = self.devices.iter();
        let is_used = devices.any(|known| {
            known.state == Use::Chosen && known.driver == client && known.number == order.device
        });
        if is_used {
            self.ended = Some(Ended {
                ending,
                bytes: narrow(bytes),
            });
        }
        // Somebody can also wait until the driver is free.
        self.news.set();
        Ok(())
    }

    /// Signals a driver that has to forget a device, but was busy until now.
    fn signal_if_unwanted(&mut self, client: ProgramNumber, call: &mut Call<'_, Request>) {
        let mut devices = self.devices.iter();
        let is_unwanted =
            devices.any(|known| known.driver == client && known.state == Use::Unwanted);
        let listener = self.drivers.find(client).and_then(|driver| driver.listener);
        if let Some(slot) = listener.filter(|_| is_unwanted)
            && !call.signal(slot)
        {
            self.lose_listener(slot);
        }
    }

    // Requests of the file server.

    /// Answers the file server.
    fn files_ask(
        &mut self,
        request: stick::Request,
        call: &mut Call<'_, Request>,
    ) -> Result<stick::Answer, Error> {
        use stick::{Answer, Request};
        let client = call.client();
        match request {
            Request::Describe => {
                return Ok(Answer::Describe {
                    version: stick::VERSION,
                });
            }
            Request::State => {
                return Ok(Answer::State {
                    stick: self.stick.map_or(0, |_| self.sticks),
                    is_writable: self.stick.unwrap_or(false),
                });
            }
            Request::Result => return self.result(client).map(Answer::Result),
            _ => {}
        }
        // A driver must not take the only place.
        if self.drivers.find(client).is_some() {
            return Err(Error::NotAllowed);
        }
        match request {
            Request::Buffer => self.files_buffer(client).map(Answer::Buffer),
            Request::Listen { .. } => {
                self.files_listen(client, call)?;
                Ok(Answer::Listen)
            }
            job => self.begin(client, &job).map(|()| begun(&job)),
        }
    }

    /// Checks that there is room for this client. The job of an earlier one must have ended.
    fn check_room(&mut self, client: ProgramNumber) -> Result<(), Error> {
        let is_there = self.files.find(client).is_some();
        if is_there || matches!(self.progress, Progress::None) {
            Ok(())
        } else {
            Err(Error::LimitReached)
        }
    }

    /// Returns the buffer of the file server.
    fn files_buffer(&mut self, client: ProgramNumber) -> Result<Buffer, Error> {
        self.check_room(client)?;
        let pages = Pages::new(stick::BUFFER_PAGES).ok_or(Error::LimitReached)?;
        self.files.open_buffer(client, pages)
    }

    /// Keeps the Notification of the file server.
    fn files_listen(
        &mut self,
        client: ProgramNumber,
        call: &mut Call<'_, Request>,
    ) -> Result<(), Error> {
        self.check_room(client)?;
        let slot = self.listeners.files;
        let is_new = self.files.find(client).is_none();
        let files = self.files.find_or_add(client)?;
        let result = call.take_notification(slot);
        if result.is_ok() {
            files.listener = Some(slot);
        } else if is_new {
            self.files.forget(client);
        }
        result
    }

    /// Begins a job, if there is nothing wrong with it.
    fn begin(&mut self, client: ProgramNumber, request: &stick::Request) -> Result<(), Error> {
        let files = self.files.find(client).ok_or(Error::NotAllowed)?;
        if files.listener.is_none() {
            return Err(Error::NotAllowed);
        }
        let (stick, job) = self.job(client, request)?;
        if !matches!(self.progress, Progress::None) {
            return Err(Error::AlreadyExists);
        }
        if self.stick.is_none() || stick != self.sticks {
            return Err(Error::NotFound);
        }
        if let stick::Request::Write { bytes, .. } = request {
            // From here on, the client can change the buffer without any harm.
            self.data.clear();
            self.data.resize(narrow(*bytes), 0);
            let buffer = self.files.buffer(client)?;
            let place = wide(stick::DATA);
            let copied = buffer.read(place, &mut self.data);
            copied.map_err(|_| Error::InvalidArgument(Argument::Word4))?;
        }
        self.progress = Progress::Begun(Some(client), job);
        self.news.set();
        Ok(())
    }

    /// Reads a job from the request and the buffer. Returns the number of the stick too.
    fn job(
        &mut self,
        client: ProgramNumber,
        request: &stick::Request,
    ) -> Result<(u64, Job), Error> {
        use stick::Request;
        let buffer = self.files.buffer(client)?;
        // First all lengths and numbers, in the order of the words. Then what is in the buffer.
        let length = |length: u64, word| {
            let is_right = length <= stick::MAX_PATH;
            is_right
                .then_some(length)
                .ok_or(Error::InvalidArgument(word))
        };
        let copy = |place: usize, length: u64, word| {
            let mut bytes = vec![0; narrow(length)];
            let copied = buffer.read(wide(place), &mut bytes);
            copied.map_err(|_| Error::InvalidArgument(word))?;
            let path = check_path(&bytes).ok_or(Error::InvalidArgument(word))?;
            Ok::<_, Error>(String::from(path))
        };
        let first = |length| copy(0, length, Argument::Word2);
        let second = |length| copy(stick::SECOND, length, Argument::Word3);
        let count = |bytes: u64| {
            let is_right = (1..=stick::MAX_BYTES).contains(&bytes);
            let wrong = Error::InvalidArgument(Argument::Word4);
            is_right.then_some(bytes).ok_or(wrong)
        };

        let (Request::LookUp { path, .. }
        | Request::List { path, .. }
        | Request::MakeFolder { path, .. }
        | Request::Remove { path, .. }
        | Request::Rename { path, .. }
        | Request::Read { path, .. }
        | Request::Write { path, .. }
        | Request::Open { path, .. }) = *request
        else {
            return Err(Error::UnknownOperation);
        };
        length(path, Argument::Word2)?;
        Ok(match *request {
            Request::LookUp { stick, path } => (stick, Job::LookUp { path: first(path)? }),
            Request::List { stick, path, after } => {
                length(after, Argument::Word3)?;
                let path = first(path)?;
                let after = second(after)?;
                if after.contains('/') {
                    return Err(Error::InvalidArgument(Argument::Word3));
                }
                let after = Some(after).filter(|after| !after.is_empty());
                (stick, Job::List { path, after })
            }
            Request::MakeFolder { stick, path } => (stick, Job::MakeFolder { path: first(path)? }),
            Request::Remove { stick, path, kind } => {
                let path = first(path)?;
                (stick, Job::Remove { path, kind })
            }
            Request::Rename { stick, path, new } => {
                length(new, Argument::Word3)?;
                let path = first(path)?;
                let new = second(new)?;
                (stick, Job::Rename { path, new })
            }
            Request::Read {
                stick,
                path,
                position,
                bytes,
            } => {
                let bytes = narrow(count(bytes)?);
                let path = first(path)?;
                let job = Job::Read {
                    path,
                    position,
                    bytes,
                };
                (stick, job)
            }
            Request::Write {
                stick,
                path,
                position,
                bytes,
            } => {
                count(bytes)?;
                let path = first(path)?;
                let position = Some(position).filter(|position| *position != stick::END);
                (stick, Job::Write { path, position })
            }
            Request::Open { stick, path, how } => {
                let path = first(path)?;
                (stick, Job::Open { path, how })
            }
            _ => return Err(Error::UnknownOperation),
        })
    }

    /// Returns the result of the job, once.
    fn result(&mut self, client: ProgramNumber) -> Result<Option<Outcome>, Error> {
        match self.progress {
            Progress::Begun(Some(owner), _) | Progress::Running(Some(owner)) if owner == client => {
                Ok(None)
            }
            Progress::Finished(owner, result) if owner == client => {
                self.progress = Progress::None;
                result.map(Some)
            }
            _ => Err(Error::NotFound),
        }
    }

    // The end of others.

    /// A Notification cannot be signalled any more. Its slot is empty.
    pub(crate) fn lose_listener(&mut self, slot: SlotName) {
        for (_, driver) in self.drivers.iter_mut() {
            driver.listener = driver.listener.filter(|own| *own != slot);
        }
        for (_, files) in self.files.iter_mut() {
            files.listener = files.listener.filter(|own| *own != slot);
        }
    }

    /// Forgets all clients that have ended.
    fn forget_ended(&mut self, context: &mut Context<'_, Request>) {
        while let Ok(Some(ended)) = self.root.next_gone() {
            if let Some(driver) = self.drivers.forget_one(ended) {
                if let Some(slot) = driver.listener {
                    context.delete(slot);
                }
                self.devices.retain(|known| known.driver != ended);
            }
            if let Some(files) = self.files.forget_one(ended) {
                if let Some(slot) = files.listener {
                    context.delete(slot);
                }
                // The job runs to its end. Nobody fetches its result.
                match &mut self.progress {
                    Progress::Begun(client, _) | Progress::Running(client) => *client = None,
                    Progress::Finished(..) => self.progress = Progress::None,
                    Progress::None => {}
                }
            }
        }
    }
}

impl<C: RootCalls> Server for Front<C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<server::Outcome<Answer>, Error> {
        let answer = match request {
            Either::First(request) => Either::First(self.driver_asks(request, call)?),
            Either::Second(request) => Either::Second(self.files_ask(request, call)?),
        };
        Ok(server::Outcome::Answer(answer))
    }

    fn signal(&mut self, bits: u64, context: &mut Context<'_, Request>) {
        self.signals |= bits;
        if bits & GONE != 0 {
            self.forget_ended(context);
        }
        self.news.set();
    }
}

/// Returns the answer that says "the job has begun".
const fn begun(job: &stick::Request) -> stick::Answer {
    use stick::{Answer, Request};
    match job {
        Request::List { .. } => Answer::List,
        Request::MakeFolder { .. } => Answer::MakeFolder,
        Request::Remove { .. } => Answer::Remove,
        Request::Rename { .. } => Answer::Rename,
        Request::Read { .. } => Answer::Read,
        Request::Write { .. } => Answer::Write,
        Request::Open { .. } => Answer::Open,
        _ => Answer::LookUp,
    }
}
