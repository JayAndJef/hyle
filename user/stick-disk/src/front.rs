//! What the clients see: orders for the drivers, and requests for blocks from the file server.
//!
//! [`Front`] only remembers. It never waits, and never talks to a stick. The work with that goes on
//! elsewhere, takes one [`Job`] after the other, and says how each has ended.
//!
//! **A request that waits is answered in [`Server::signal`],** because only there a server can
//! answer somebody else than its present caller. [`Desk::wants_turn`] asks for that.

use alloc::collections::vec_deque::VecDeque;
use alloc::vec::Vec;
use core::convert::Infallible;

use abi::SlotName;
use block_server::{Kind, Places, Progress, Taken};
use protocol::disk::{self, BLOCK_SIZE, BUFFER_PAGES, DISK_FAILED, MAX_BLOCKS, PLACES, READ_ONLY};
use protocol::memory::Pages;
use protocol::{Argument, Error, Failure, ProgramNumber, usb_devices};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Kept, Outcome, Server};
use stick_common::number::{narrow, wide};
use stick_common::{Desk, Device, Drivers, GONE, Key, Leave, News};

use crate::search::{Search, Verdict};
use crate::settings::Settings;

/// How many sticks the server remembers at once. With more, it uses none.
const MOST_DEVICES: usize = 32;

/// How many places there are.
const PLACES_HERE: usize = 8;

/// How long a client waits at most, in thousandths of a second.
const CLIENT_LIMIT: u64 = 20_000;

/// How long one order may take.
const ORDER_LIMIT: u32 = 10_000;

const _: () = assert!(PLACES == 8);

/// Something to do with the stick for `/home`.
#[derive(Debug)]
pub(crate) enum Job {
    /// Reading or writing blocks.
    Blocks {
        /// What to do.
        kind: Kind,
        /// The place in the buffer.
        place: usize,
        /// The first block.
        first: u64,
        /// How many blocks.
        count: u64,
        /// Room for exactly these blocks, with their contents for a write.
        bytes: Vec<u8>,
    },
    /// Storing everything.
    Flush {
        /// Tells it apart from others.
        number: u64,
    },
}

/// Whether there is a stick for `/home`.
#[derive(Debug)]
enum State {
    /// The server still looks for one.
    Searching(Search),
    /// There is one.
    Here {
        /// How many blocks the partition has.
        blocks: u64,
        /// Whether it can be written.
        is_writable: bool,
    },
    /// There was one, or there is none. Nothing leads away from here.
    Gone,
}

/// What `flush` depends on.
#[derive(Debug, Default)]
struct Flushes {
    /// The number of the last one.
    last: u64,
    /// The one that somebody waits for.
    waiting: Option<(u64, Kept)>,
    /// One that has ended, and whether it has worked.
    ended: Option<(Kept, bool)>,
    /// Whether one has failed without anybody hearing of it. Then the next one fails.
    is_unheard: bool,
}

/// Everything that the clients see.
#[derive(Debug)]
pub struct Front<C = SystemCalls> {
    /// Says who has ended.
    root: Root<C>,
    /// What `init` has said.
    settings: Settings,
    /// The drivers, with their devices and orders.
    drivers: Drivers<C>,
    /// The file server, with its buffer. Without one, it waits for that.
    files: Clients<(), 1, C>,
    /// The `buffer` of a new client that waits for the end of what an older one has begun.
    newcomer: Option<(ProgramNumber, Kept)>,
    /// The stick.
    state: State,
    /// What the client has begun, and what is left of one that has ended.
    places: Places,
    /// What was read for each place.
    blocks: [Vec<u8>; PLACES_HERE],
    /// What nobody has begun with, in the order of the requests.
    jobs: VecDeque<Job>,
    /// Whether the work is busy with a job.
    is_busy: bool,
    /// What `flush` depends on.
    flushes: Flushes,
    /// Since when the client waits. It is noted a moment later than the request itself.
    waits_since: Option<u64>,
    /// Signals that have come.
    signals: u64,
    /// Says that something has happened.
    news: News,
}

/// What a client can ask: a driver, or the file server.
type Request = Either<usb_devices::Request, disk::Request>;

/// The answers to that.
type Answer = Either<usb_devices::Answer, disk::Answer>;

impl<C: RootCalls> Front<C> {
    /// Has no clients yet. The server hears of the end of a program at the Notification `gone`,
    /// which has the badge [`GONE`]. It keeps the Notifications of the drivers in the slots
    /// `listeners`.
    ///
    /// # Errors
    /// As for [`Root::listen`].
    pub fn new(
        root: Root<C>,
        gone: SlotName,
        listeners: [SlotName; usb_devices::MAX_CLIENTS],
        settings: Settings,
    ) -> Result<Self, Failure> {
        let drivers = Drivers::new(root, gone, listeners, MOST_DEVICES)?;
        Ok(Self {
            root,
            settings,
            news: drivers.news(),
            drivers,
            files: Clients::new(root, gone)?,
            newcomer: None,
            state: State::Searching(Search::new(settings.drivers, MOST_DEVICES)),
            places: Places::default(),
            blocks: [const { Vec::new() }; PLACES_HERE],
            jobs: VecDeque::new(),
            is_busy: false,
            flushes: Flushes::default(),
            waits_since: None,
            signals: 0,
        })
    }

    /// Returns what `init` has said.
    pub(crate) const fn settings(&self) -> Settings {
        self.settings
    }

    // The search.

    /// Returns what is known about all sticks, as long as there is no decision.
    pub(crate) fn search(&mut self) -> Option<&mut Search> {
        let State::Searching(search) = &mut self.state else {
            return None;
        };
        let drivers = &self.drivers;
        search.settle(|key| drivers.has(key));
        Some(search)
    }

    /// Notes what the look at the stick in use has shown, and keeps the stick for the decision.
    pub(crate) fn judge(&mut self, key: Key, verdict: Verdict) {
        self.drivers.put_aside();
        if let Some(search) = self.search() {
            search.judge(key, verdict);
        }
        // It can have been pulled out before the result was there.
        let _ = self.search();
    }

    /// Uses a stick for `/home`, and passes all others on. Returns the Notifications to signal, or
    /// `None` if the stick is not there any more.
    pub(crate) fn open(
        &mut self,
        key: Key,
        blocks: u64,
        is_writable: bool,
    ) -> Option<Vec<SlotName>> {
        if !self.drivers.use_again(key) {
            return None;
        }
        self.state = State::Here {
            blocks,
            is_writable,
        };
        let released = self.drivers.release_others(Leave::PassOn);
        Some(released.into_iter().filter_map(|(_, slot)| slot).collect())
    }

    // The jobs.

    /// Takes the next job.
    pub(crate) fn take_job(&mut self) -> Option<Job> {
        let job = self.jobs.pop_front()?;
        self.is_busy = true;
        Some(job)
    }

    /// Notes how a job has ended.
    pub(crate) fn end_job(&mut self, job: Job, has_worked: bool) {
        self.is_busy = false;
        match job {
            Job::Blocks {
                kind, place, bytes, ..
            } => {
                self.places.end(place, has_worked);
                let is_wanted = kind == Kind::Read && has_worked;
                if let Some(blocks) = self.blocks.get_mut(place).filter(|_| is_wanted) {
                    *blocks = bytes;
                }
            }
            Job::Flush { number } => self.end_flush(number, has_worked),
        }
    }

    /// Notes how a `flush` has ended.
    fn end_flush(&mut self, number: u64, has_worked: bool) {
        let waiting = self.flushes.waiting.take_if(|(own, _)| *own == number);
        match waiting {
            Some((_, kept)) => {
                let has_worked = has_worked && !self.flushes.is_unheard;
                self.flushes.is_unheard = false;
                self.flushes.ended = Some((kept, has_worked));
            }
            None => self.flushes.is_unheard |= !has_worked,
        }
    }

    /// Notes that the stick can only be read.
    pub(crate) const fn protect(&mut self) {
        if let State::Here { is_writable, .. } = &mut self.state {
            *is_writable = false;
        }
    }

    /// The stick is gone, for ever. Everything that waits for it fails.
    pub(crate) fn close(&mut self) {
        self.state = State::Gone;
        while let Some(job) = self.jobs.pop_front() {
            self.end_job(job, false);
        }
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
            Request::Looked => {
                self.drivers.looked(client, true)?;
                if let State::Searching(search) = &mut self.state {
                    search.hear_looked();
                }
                Ok(Answer::Looked)
            }
            other => self.drivers.answer(other, call),
        }
    }

    /// A driver offers a device. Returns whether the server wants to look at it. After the decision,
    /// it never does.
    fn arrived(
        &mut self,
        client: ProgramNumber,
        number: u64,
        device: Device,
    ) -> Result<bool, Error> {
        // First, in case the number has belonged to another device before.
        let has_room = self.search().is_some_and(|search| search.has_room());
        let key = self.drivers.arrived(client, number, device, has_room)?;
        if let State::Searching(search) = &mut self.state {
            search.add(key, device);
        }
        Ok(key.is_some())
    }

    // Requests of the file server.

    /// Answers the file server.
    fn files_ask(
        &mut self,
        request: disk::Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        use disk::{Answer, Request};
        let client = call.client();
        if matches!(request, Request::Describe) {
            let version = disk::VERSION;
            return Ok(Outcome::Answer(Either::Second(Answer::Describe {
                version,
            })));
        }
        // Nobody can connect to `disk` before the decision, and a driver must not take the only
        // place.
        if matches!(self.state, State::Searching(_)) || self.drivers.is_driver(client) {
            return Err(Error::NotAllowed);
        }
        let answer = match request {
            Request::Describe => return Err(Error::UnknownOperation),
            Request::Buffer => return self.buffer(call),
            Request::Size => {
                let (blocks, is_writable) = self.stick()?;
                Answer::Size {
                    blocks,
                    is_writable,
                }
            }
            Request::BeginRead {
                first,
                count,
                place,
            } => {
                self.begin(Kind::Read, client, first, count, place)?;
                Answer::BeginRead
            }
            Request::BeginWrite {
                first,
                count,
                place,
            } => {
                self.begin(Kind::Write, client, first, count, place)?;
                Answer::BeginWrite
            }
            Request::Finish { place } => {
                self.files.buffer(client)?;
                let wrong = Error::InvalidArgument(Argument::Word1);
                let place = self.places.find(place).ok_or(wrong)?;
                let taken = self.places.get(place).and_then(Option::as_mut);
                let taken = taken.ok_or(Error::NotFound)?;
                if taken.progress == Progress::Working {
                    taken.finish = Some(call.keep()?);
                    self.begin_wait();
                    return Ok(Outcome::Kept);
                }
                self.conclude(place)?;
                Answer::Finish
            }
            Request::Flush => {
                self.files.buffer(client)?;
                self.stick()?;
                let kept = call.keep()?;
                self.flushes.last = self.flushes.last.saturating_add(1);
                let number = self.flushes.last;
                self.flushes.waiting = Some((number, kept));
                self.jobs.push_back(Job::Flush { number });
                self.begin_wait();
                return Ok(Outcome::Kept);
            }
        };
        Ok(Outcome::Answer(Either::Second(answer)))
    }

    /// Returns how many blocks the partition has, and whether it can be written.
    const fn stick(&self) -> Result<(u64, bool), Error> {
        match self.state {
            State::Here {
                blocks,
                is_writable,
            } => Ok((blocks, is_writable)),
            State::Searching(_) | State::Gone => Err(DISK_FAILED),
        }
    }

    /// Notes that a client begins to wait. Its time begins with the next [`Desk::tick`].
    fn begin_wait(&mut self) {
        self.waits_since = None;
        self.news.set();
    }

    /// Gives a program its buffer, or lets it wait for the end of what an older client has begun.
    fn buffer(&mut self, call: &mut Call<'_, Request>) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        if self.files.find(client).is_none() {
            // The place of a client that has crashed is free at once.
            self.forget_ended(call);
        }
        if self.files.buffer(client).is_err() && self.has_work() {
            // From here on, the server hears of its end.
            self.files.find_or_add(client)?;
            let kept = call.keep().inspect_err(|_| {
                self.files.forget(client);
            })?;
            self.newcomer = Some((client, kept));
            self.begin_wait();
            return Ok(Outcome::Kept);
        }
        let buffer = self.open_buffer(client)?;
        Ok(Outcome::Answer(buffer))
    }

    /// Gives a program its buffer.
    fn open_buffer(&mut self, client: ProgramNumber) -> Result<Answer, Error> {
        let pages = Pages::new(BUFFER_PAGES).ok_or(Error::LimitReached)?;
        let buffer = self.files.open_buffer(client, pages)?;
        Ok(Either::Second(disk::Answer::Buffer(buffer)))
    }

    /// Returns whether any job is not over.
    fn has_work(&self) -> bool {
        self.is_busy || !self.jobs.is_empty()
    }

    /// Begins to read or write blocks.
    fn begin(
        &mut self,
        kind: Kind,
        client: ProgramNumber,
        first: u64,
        count: u64,
        place: u64,
    ) -> Result<(), Error> {
        let buffer = self.files.buffer(client)?;
        if !(1..=MAX_BLOCKS).contains(&count) {
            return Err(Error::InvalidArgument(Argument::Word2));
        }
        let wrong = Error::InvalidArgument(Argument::Word3);
        let place = self.places.find(place).ok_or(wrong)?;
        let free = self.places.get(place).ok_or(wrong)?;
        if free.is_some() {
            return Err(Error::AlreadyExists);
        }
        let State::Here {
            blocks,
            is_writable,
        } = self.state
        else {
            return Err(DISK_FAILED);
        };
        if first.checked_add(count).is_none_or(|end| end > blocks) {
            return Err(Error::InvalidArgument(Argument::Word1));
        }
        if kind == Kind::Write && !is_writable {
            return Err(READ_ONLY);
        }

        // Each place always uses the same memory, unless a job has failed.
        let mut bytes = self
            .blocks
            .get_mut(place)
            .map_or_else(Vec::new, core::mem::take);
        let size = narrow(count.saturating_mul(BLOCK_SIZE));
        bytes.clear();
        bytes.try_reserve_exact(size).map_err(|_| DISK_FAILED)?;
        bytes.resize(size, 0);
        if kind == Kind::Write {
            // From here on, the client can change the place without any harm.
            let copied = buffer.read(start_of(place), &mut bytes);
            copied.map_err(|_| DISK_FAILED)?;
        }
        *free = Some(Taken {
            kind,
            count,
            progress: Progress::Working,
            finish: None,
            is_left: false,
        });
        self.jobs.push_back(Job::Blocks {
            kind,
            place,
            first,
            count,
            bytes,
        });
        self.news.set();
        Ok(())
    }

    /// Frees a place whose request has ended. After a read, this brings the blocks into the buffer.
    fn conclude(&mut self, place: usize) -> Result<(), Error> {
        let taken = self.places.get(place).and_then(Option::take);
        let taken = taken.ok_or(Error::NotFound)?;
        self.hand_out(place, &taken)
    }

    /// Returns what `finish` answers. After a read, this brings the blocks into the buffer.
    fn hand_out(&mut self, place: usize, taken: &Taken) -> Result<(), Error> {
        if taken.progress != Progress::Done {
            return Err(DISK_FAILED);
        }
        if taken.kind == Kind::Read {
            let client = self.files.iter_mut().next().map(|(client, ())| client);
            let buffer = self.files.buffer(client.ok_or(Error::Gone)?)?;
            let blocks = self.blocks.get(place).ok_or(DISK_FAILED)?;
            let written = buffer.write(start_of(place), blocks);
            written.map_err(|_| DISK_FAILED)?;
        }
        Ok(())
    }

    // Answers for those that wait.

    /// Answers everybody whose request has ended.
    fn answer_all(&mut self, context: &mut Context<'_, Request>) {
        while let Some(place) = self.places.next_answer() {
            let Some(mut taken) = self.places.get(place).and_then(Option::take) else {
                break;
            };
            let Some(finish) = taken.finish.take() else {
                break;
            };
            let result = self.hand_out(place, &taken);
            let answer = result.map(|()| Either::Second(disk::Answer::Finish));
            if !context.answer(finish, answer)
                && let Some(place) = self.places.get(place)
            {
                // Nobody has got it, so the place stays taken.
                *place = Some(taken);
            }
            self.waits_since = None;
        }
        if let Some((flush, has_worked)) = self.flushes.ended.take() {
            let answer = has_worked.then_some(Either::Second(disk::Answer::Flush));
            if !context.answer(flush, answer.ok_or(DISK_FAILED)) {
                self.flushes.is_unheard |= !has_worked;
            }
            self.waits_since = None;
        }
        if !self.has_work()
            && let Some((client, kept)) = self.newcomer.take()
        {
            let buffer = self.open_buffer(client);
            if buffer.is_err() {
                self.files.forget(client);
            }
            context.answer(kept, buffer);
            self.waits_since = None;
        }
    }

    /// Returns whether somebody waits for the end of a job.
    fn is_awaited(&self) -> bool {
        self.has_work()
            && (self.newcomer.is_some()
                || self.flushes.waiting.is_some()
                || self.places.is_awaited())
    }

    /// Forgets all clients that have ended. What the file server has begun goes on.
    fn forget_ended(&mut self, context: &mut Context<'_, Request>) {
        while let Ok(Some(ended)) = self.root.next_gone() {
            let has_looked = self.drivers.forget(ended, context);
            if has_looked == Some(false)
                && let State::Searching(search) = &mut self.state
            {
                search.miss_driver();
            }
            if self.files.forget_one(ended).is_none() {
                continue;
            }
            let ended = self.flushes.ended.take();
            if let Some((_, false)) = ended {
                self.flushes.is_unheard = true;
            }
            let waited = [
                self.places.leave(),
                self.newcomer.take().map(|(_, buffer)| buffer),
                self.flushes.waiting.take().map(|(_, flush)| flush),
                ended.map(|(flush, _)| flush),
            ];
            for kept in waited.into_iter().flatten() {
                // Nobody hears this, but the Reply is free again.
                context.answer(kept, Err(Error::Gone));
            }
            self.waits_since = None;
        }
    }
}

/// Returns where a place begins in the buffer.
fn start_of(place: usize) -> u64 {
    wide(place).saturating_mul(MAX_BLOCKS * BLOCK_SIZE)
}

impl<C: RootCalls> Server for Front<C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        match request {
            Either::First(request) => {
                let answer = self.driver_asks(request, call)?;
                Ok(Outcome::Answer(Either::First(answer)))
            }
            Either::Second(request) => self.files_ask(request, call),
        }
    }

    fn signal(&mut self, bits: u64, context: &mut Context<'_, Request>) {
        if bits & GONE != 0 {
            self.forget_ended(context);
        }
        self.answer_all(context);
        if bits != 0 {
            self.signals |= bits;
            self.news.set();
        }
    }

    fn given_up(&mut self, client: ProgramNumber) {
        // Only one program can wait: the client, or the one that wants to become it.
        self.places.stop_waiting();
        self.flushes.waiting = None;
        if let Some((_, false)) = self.flushes.ended.take() {
            self.flushes.is_unheard = true;
        }
        let is_newcomer = |(number, _): &mut (ProgramNumber, Kept)| *number == client;
        if self.newcomer.take_if(is_newcomer).is_some() {
            self.files.forget(client);
        }
        self.waits_since = None;
    }
}

impl<C: RootCalls> Desk for Front<C> {
    type Calls = C;
    /// It writes nothing by itself.
    type Note = Infallible;

    fn drivers(&mut self) -> &mut Drivers<C> {
        &mut self.drivers
    }

    fn take_signals(&mut self) -> u64 {
        core::mem::take(&mut self.signals)
    }

    fn take_note(&mut self) -> Option<Infallible> {
        None
    }

    fn lose_listener(&mut self, slot: SlotName) {
        self.drivers.lose_listener(slot);
    }

    fn order_time(&self, left: Option<u64>) -> u32 {
        let left = left.and_then(|left| u32::try_from(left).ok());
        left.map_or(ORDER_LIMIT, |left| left.clamp(1, ORDER_LIMIT))
    }

    fn tick(&mut self, now: u64) {
        if self.is_awaited() {
            self.waits_since.get_or_insert(now);
        } else {
            self.waits_since = None;
        }
    }

    fn deadline(&self) -> Option<u64> {
        match &self.state {
            // Whatever the work waits for, it is in vain.
            State::Searching(search) => search.is_hopeless().then_some(0),
            State::Here { .. } => self
                .waits_since
                .map(|since| since.saturating_add(CLIENT_LIMIT)),
            State::Gone => None,
        }
    }

    fn wants_turn(&self) -> bool {
        self.places.next_answer().is_some()
            || self.flushes.ended.is_some()
            || (self.newcomer.is_some() && !self.has_work())
    }
}
