//! What the clients see: orders for the drivers, and jobs from the file server.
//!
//! [`Front`] is a [`Server`] that only remembers. It answers every request at once, and never
//! looks at what is on a stick. The work with the stick goes on elsewhere. Whenever something has
//! happened that the work could wait for, the front calls [`News::set`].
//!
//! The half for the drivers is in [`Drivers`].

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use abi::SlotName;
use protocol::common::Buffer;
use protocol::files::DISK_FAILED;
use protocol::memory::Pages;
use protocol::stick::{self, Outcome};
use protocol::usb_devices;
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::root::{Root, RootCalls};
use runtime::server::{self, Call, Context, Server};
use stick_common::number::{narrow, wide};
use stick_common::{Desk, Device, Drivers, GONE, Leave, News};

use crate::host::{ORDER_LIMIT, Work};
use crate::jobs::{Finding, Job};
use crate::names::check_path;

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
pub enum Note {
    /// A device was ignored, because there is a stick.
    Ignored(Device),
}

impl fmt::Display for Note {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::Ignored(device) = self;
        write!(
            formatter,
            "stick: ignored {device}, because there is one already"
        )
    }
}

/// Everything that the clients see.
#[derive(Debug)]
pub struct Front<C = SystemCalls> {
    /// Says who has ended.
    root: Root<C>,
    /// The drivers, with their devices and orders.
    drivers: Drivers<C>,
    /// The client with jobs, with its buffer.
    files: Clients<FileServer, 1, C>,
    /// The slot for the Notification of the file server.
    files_listener: SlotName,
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
        let drivers = Drivers::new(root, gone, listeners.drivers, MOST_DEVICES)?;
        Ok(Self {
            root,
            news: drivers.news(),
            drivers,
            files: Clients::new(root, gone)?,
            files_listener: listeners.files,
            sticks: 0,
            stick: None,
            progress: Progress::None,
            data,
            notes: Vec::new(),
            signals: 0,
        })
    }

    /// Refuses all devices that wait, because there is a stick now. Returns the Notifications to
    /// signal.
    fn refuse_waiting(&mut self) -> Vec<SlotName> {
        let mut listeners = Vec::new();
        for (device, listener) in self.drivers.release_others(Leave::Forget) {
            if self.notes.len() < MOST_NOTES {
                self.notes.push(Note::Ignored(device));
            }
            listeners.extend(listener);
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
            Request::Arrived {
                device,
                maker,
                model,
            } => {
                let is_wanted = self.arrived(client, device, Device { maker, model })?;
                Ok(Answer::Arrived { is_wanted })
            }
            // That is for the server that looks for a stick with `/home`.
            Request::Looked => self.drivers.looked(client, false).map(|()| Answer::Looked),
            other => self.drivers.answer(other, call),
        }
    }

    /// A driver offers a device. Returns whether the server wants it.
    fn arrived(
        &mut self,
        client: ProgramNumber,
        number: u64,
        device: Device,
    ) -> Result<bool, Error> {
        let has_stick = self.stick.is_some();
        let key = self.drivers.arrived(client, number, device, !has_stick)?;
        if has_stick && self.notes.len() < MOST_NOTES {
            self.notes.push(Note::Ignored(device));
            self.news.set();
        }
        Ok(key.is_some())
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
        if self.drivers.is_driver(client) {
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
        let slot = self.files_listener;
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

    /// Forgets all clients that have ended.
    fn forget_ended(&mut self, context: &mut Context<'_, Request>) {
        while let Ok(Some(ended)) = self.root.next_gone() {
            self.drivers.forget(ended, context);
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

impl<C: RootCalls> Desk for Front<C> {
    type Calls = C;
    type Note = Note;

    fn drivers(&mut self) -> &mut Drivers<C> {
        &mut self.drivers
    }

    fn take_signals(&mut self) -> u64 {
        core::mem::take(&mut self.signals)
    }

    fn take_note(&mut self) -> Option<Note> {
        (!self.notes.is_empty()).then(|| self.notes.remove(0))
    }

    fn lose_listener(&mut self, slot: SlotName) {
        self.drivers.lose_listener(slot);
        for (_, files) in self.files.iter_mut() {
            files.listener = files.listener.filter(|own| *own != slot);
        }
    }

    /// Always the same, whatever a job still has.
    fn order_time(&self, _: Option<u64>) -> u32 {
        ORDER_LIMIT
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
