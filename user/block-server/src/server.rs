//! The server: what clients ask, and when they get their answers.

use abi::SlotName;
use protocol::disk::{Answer, BUFFER_PAGES, DISK_FAILED, MAX_BLOCKS, READ_ONLY, Request, VERSION};
use protocol::memory::Pages;
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Kept, Outcome, Server};

use crate::disk::Disk;
use crate::driver::{Driver, Facts, Order, TAGS, Tag, Trouble, Until};
use crate::patience::Rest;
use crate::places::{Kind, Places, Progress, Taken};
use crate::ram::Ram;
use crate::signals::Signals;

/// The size of the buffer of a client.
const BUFFER: Pages = match Pages::new(BUFFER_PAGES) {
    Some(pages) => pages,
    None => panic!("the buffer has 128 Pages"),
};

/// The tag for a flush. Those before it belong to the places.
const FLUSH: Tag = TAGS - 1;

/// A flush on which the disk works.
#[derive(Debug)]
struct Storing {
    /// The `flush` that waits for it. `None` if its client does not wait any more.
    flush: Option<Kept>,
    /// Whether something was written before it that nothing else has stored.
    covers: bool,
}

/// What the server remembers for `flush`.
#[derive(Debug, Default)]
struct Writes {
    /// The `flush` that waits until the disk has finished all writes, or its reset.
    waiting: Option<Kept>,
    /// The flush on which the disk works.
    storing: Option<Storing>,
    /// A `flush` that has ended, and whether it has worked. It gets its answer next.
    done: Option<(Kept, bool)>,
    /// Whether a write has failed since the last answer to `flush`.
    have_failed: bool,
    /// Whether a write has worked since the last flush, and can still be in the cache only.
    are_unstored: bool,
    /// Whether a reset has come after such a write. The cache can be empty since then.
    are_lost: bool,
}

impl Writes {
    /// Starts anew, because a client has got the answer to `flush`.
    const fn forget(&mut self) {
        self.have_failed = false;
        self.are_unstored = false;
        self.are_lost = false;
    }
}

/// A server for the blocks of a disk. `D` knows the disk, `S` are the signals, and `C` is the
/// kernel, or their stand-ins in a test.
#[derive(Debug)]
pub struct BlockServer<D: Driver, S, C = SystemCalls> {
    /// Gives RAM for the device.
    root: Root<C>,
    /// The client, if there is one. One without a buffer is there only as long as it waits for
    /// that.
    clients: Clients<(), 1, C>,
    /// The `buffer` of a new client that waits for the end of what an older one has begun.
    newcomer: Option<(ProgramNumber, Kept)>,
    /// What the client has begun, and what is left of one that has ended.
    places: Places,
    /// What `flush` depends on.
    writes: Writes,
    /// The RAM for the device.
    ram: Ram,
    /// The disk.
    disk: Disk<D, S, C>,
}

impl<D: Driver, S: Signals, C: RootCalls> BlockServer<D, S, C> {
    /// Does nothing with the disk yet. If it is not ready, the first request changes that.
    ///
    /// The root program signals `notification` when a client or `clock` ends. In the program, that
    /// is a capability with the badge [`GONE`](crate::GONE) for the Notification of the server.
    ///
    /// # Errors
    /// As for [`Root::listen`].
    pub fn new(
        root: Root<C>,
        notification: SlotName,
        disk: Disk<D, S, C>,
    ) -> Result<Self, Failure> {
        Ok(Self {
            root,
            clients: Clients::new(root, notification)?,
            newcomer: None,
            places: Places::default(),
            writes: Writes::default(),
            ram: Ram::default(),
            disk,
        })
    }

    /// Forgets the client if it has ended. What it has begun goes on.
    fn forget_ended(&mut self, context: &mut Context<'_, Request>) {
        let mut has_ended = false;
        self.clients.forget_ended(|_, ()| has_ended = true);
        if !has_ended {
            return;
        }
        let storing = self.writes.storing.as_mut();
        let waited = [
            self.places.leave(),
            self.newcomer.take().map(|(_, buffer)| buffer),
            self.writes.waiting.take(),
            storing.and_then(|storing| storing.flush.take()),
        ];
        for kept in waited.into_iter().flatten() {
            // Nobody hears this, but the Reply is free again.
            context.answer(kept, Err(Error::Gone));
        }
    }

    /// Returns whether the disk works on anything.
    fn is_working(&self) -> bool {
        self.places.is_working() || self.writes.storing.is_some()
    }

    /// Gets the disk ready if it is not.
    fn ready(&mut self) -> Result<Facts, Error> {
        self.disk.ready().map_err(|_| DISK_FAILED)
    }

    /// Carries out a request, as far as that is possible now.
    fn carry_out(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        Ok(Outcome::Answer(match request {
            Request::Describe => Answer::Describe { version: VERSION },
            Request::Buffer => return self.buffer(call),
            Request::Size => {
                let facts = self.ready()?;
                Answer::Size {
                    blocks: facts.blocks,
                    is_writable: facts.is_writable,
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
                self.clients.buffer(client)?;
                // Perhaps it has ended a moment ago.
                self.look(false);
                let tag = self.places.find(place);
                let tag = tag.ok_or(Error::InvalidArgument(Argument::Word1))?;
                let place = self.places.get(tag).ok_or(Error::NotFound)?;
                let taken = place.as_mut().ok_or(Error::NotFound)?;
                if taken.progress == Progress::Working {
                    taken.finish = Some(call.keep()?);
                    return Ok(Outcome::Kept);
                }
                let taken = place.take().ok_or(Error::NotFound)?;
                self.conclude(tag, &taken)?;
                Answer::Finish
            }
            Request::Flush => {
                self.clients.buffer(client)?;
                self.writes.waiting = Some(call.keep()?);
                return Ok(Outcome::Kept);
            }
        }))
    }

    /// Gives a program its buffer, or lets it wait until the disk has finished what an older
    /// client has begun.
    fn buffer(&mut self, call: &mut Call<'_, Request>) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        if self.clients.find(client).is_none() {
            // The place of a client that has crashed is free at once.
            self.forget_ended(call);
        }
        if self.clients.buffer(client).is_err() {
            // From here on, the server hears of its end.
            self.clients.find_or_add(client)?;
            let kept = call.keep().inspect_err(|_| {
                self.clients.forget(client);
            })?;
            self.newcomer = Some((client, kept));
            return Ok(Outcome::Kept);
        }
        let buffer = self.clients.open_buffer(client, BUFFER)?;
        Ok(Outcome::Answer(Answer::Buffer(buffer)))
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
        self.clients.buffer(client)?;
        if !(1..=MAX_BLOCKS).contains(&count) {
            return Err(Error::InvalidArgument(Argument::Word2));
        }
        let tag = self.places.find(place);
        let tag = tag.ok_or(Error::InvalidArgument(Argument::Word3))?;
        if self.places.get(tag).is_some_and(|place| place.is_some()) {
            return Err(Error::AlreadyExists);
        }
        let facts = self.ready()?;
        if first
            .checked_add(count)
            .is_none_or(|end| end > facts.blocks)
        {
            return Err(Error::InvalidArgument(Argument::Word1));
        }
        if kind == Kind::Write && !facts.is_writable {
            return Err(READ_ONLY);
        }
        #[cfg(feature = "testing")]
        if kind == Kind::Write {
            self.misbehave(client, tag, count)?;
        }

        let memory = self.ram.complete(&self.root, tag).map_err(|failure| {
            let trouble = Trouble::NoMemory(failure).into();
            let _ = self.disk.note::<()>(Err(trouble));
            DISK_FAILED
        })?;
        let order = match kind {
            Kind::Read => Order::Read {
                first,
                count,
                memory,
            },
            Kind::Write => {
                let buffer = self.clients.buffer(client)?;
                // The numbers are right, so this works.
                let copied = self.ram.take_in(buffer, tag, count);
                copied.map_err(|_| DISK_FAILED)?;
                Order::Write {
                    first,
                    count,
                    memory,
                }
            }
        };
        if let Some(place) = self.places.get(tag) {
            *place = Some(Taken {
                kind,
                count,
                progress: Progress::Working,
                finish: None,
                is_left: false,
            });
        }
        // The client hears of this with `finish`, as of every later failure.
        if let Err(trouble) = self.disk.begin(tag, order) {
            self.give_up(trouble);
        }
        Ok(())
    }

    /// Does what a text in the blocks asks the server to do wrong.
    #[cfg(feature = "testing")]
    fn misbehave(&mut self, client: ProgramNumber, tag: Tag, count: u64) -> Result<(), Error> {
        use crate::mischief::{Mischief, WRONG, asked_for};

        let Some(mischief) = asked_for(self.clients.buffer(client)?, tag, count) else {
            return Ok(());
        };
        if mischief == Mischief::Crash {
            let memory = self.ram.complete(&self.root, tag);
            let memory = memory.map_err(|_| DISK_FAILED)?;
            let order = Order::Read {
                first: 0,
                count: 1,
                memory,
            };
            let _ = self.disk.begin(tag, order);
        }
        assert!(
            mischief != Mischief::Crash,
            "somebody has asked for a crash while the disk works"
        );
        // The disk may need a reset after the wrong command. So nothing else may be in progress
        // then, or only in its cache. Nobody hears of these commands.
        let order = Order::Read {
            first: 0,
            count: 1,
            memory: WRONG,
        };
        for order in [Order::Flush, order] {
            self.finish_everything();
            let facts = self.ready()?;
            if order == Order::Flush && !facts.has_cache {
                continue;
            }
            self.writes.storing = Some(Storing {
                flush: None,
                covers: order == Order::Flush && core::mem::take(&mut self.writes.are_unstored),
            });
            if let Err(trouble) = self.disk.begin(FLUSH, order) {
                self.give_up(trouble);
            }
        }
        self.finish_everything();
        self.ready().map(drop)
    }

    /// Waits until the disk works on nothing any more.
    #[cfg(feature = "testing")]
    fn finish_everything(&mut self) {
        while self.is_working() {
            self.disk.patience.pause(Until::Interrupt);
            self.look(true);
        }
    }

    /// Looks which commands the disk has finished, and whether it takes too long for the others.
    /// `is_woken` says whether something can have happened of which the driver does not know.
    fn look(&mut self, is_woken: bool) {
        if !self.is_working() {
            return;
        }
        // Before the look, so that a command that ends in the last moment still counts.
        let over = self.disk.patience.over();
        loop {
            match self.disk.next_ended() {
                Ok(Some((tag, result))) => self.end(tag, result.is_ok()),
                Ok(None) => break,
                Err(trouble) => return self.give_up(trouble),
            }
        }
        let [commands @ .., _] = &over;
        let mut times = (0..).zip(commands);
        let is_late = times.any(|(tag, is_over)| *is_over && self.disk.patience.runs(tag));
        if (is_woken || is_late)
            && self.is_working()
            && let Err(trouble) = self.disk.check()
        {
            return self.give_up(trouble);
        }
        if is_late {
            self.give_up(Trouble::TimeOut.into());
        }
    }

    /// Notes that the disk has finished a command.
    fn end(&mut self, tag: Tag, has_worked: bool) {
        if tag != FLUSH {
            if self.places.end(tag, has_worked) == Some(Kind::Write) {
                // The client does not rely on blocks for which it gets an error.
                self.writes.are_unstored |= has_worked;
                self.writes.have_failed |= !has_worked;
            }
            return;
        }
        let Some(Storing { flush, covers }) = self.writes.storing.take() else {
            return;
        };
        match flush {
            Some(flush) => {
                self.writes.forget();
                self.writes.done = Some((flush, has_worked));
            }
            // The next `flush` tells it.
            None => self.writes.have_failed |= covers && !has_worked,
        }
    }

    /// Lets all commands in progress fail, and begins a reset, after which the disk works on none
    /// of them.
    fn give_up(&mut self, trouble: D::Trouble) {
        let has_cache = self.disk.facts().is_none_or(|facts| facts.has_cache);
        for tag in 0..FLUSH {
            if self.places.end(tag, false) == Some(Kind::Write) {
                self.writes.have_failed = true;
            }
        }
        if let Some(Storing { flush, covers }) = self.writes.storing.take() {
            // It gets its error after the reset, like one that has waited for the writes.
            self.writes.have_failed |= covers || flush.is_some();
            self.writes.waiting = flush.or(self.writes.waiting.take());
        }
        self.writes.are_lost |= has_cache && self.writes.are_unstored;
        self.disk.give_up(trouble);
    }

    /// Answers whoever has waited for something that has happened. Returns whether somebody waits
    /// for the end of a reset.
    fn answer(&mut self, context: &mut Context<'_, Request>) -> bool {
        self.answer_finish(context);
        if let Some((flush, has_worked)) = self.writes.done.take() {
            let answer = has_worked.then_some(Answer::Flush).ok_or(DISK_FAILED);
            context.answer(flush, answer);
        }
        let mut waits = false;
        if self.writes.waiting.is_some() && !self.is_writing() {
            waits |= !self.go_on_with_flush(context);
        }
        if self.newcomer.is_some() && !self.is_working() {
            waits |= !self.let_in(context);
        }
        waits
    }

    /// Returns whether a write or a flush is in progress.
    fn is_writing(&self) -> bool {
        self.places.is_writing() || self.writes.storing.is_some()
    }

    /// Answers `finish` for each request that has ended, and frees its place.
    fn answer_finish(&mut self, context: &mut Context<'_, Request>) {
        for number in 0..FLUSH {
            let Some(place) = self.places.get(number) else {
                return;
            };
            let Some(mut taken) = place
                .take_if(|taken| taken.finish.is_some() && taken.progress != Progress::Working)
            else {
                continue;
            };
            let Some(finish) = taken.finish.take() else {
                continue;
            };
            let answer = self.conclude(number, &taken).map(|()| Answer::Finish);
            if !context.answer(finish, answer)
                && let Some(place) = self.places.get(number)
            {
                // Nobody has got it, so the place stays taken.
                *place = Some(taken);
            }
        }
    }

    /// Returns what `finish` answers for a request that has ended. After a read, this brings the
    /// blocks into the buffer.
    fn conclude(&mut self, tag: Tag, taken: &Taken) -> Result<(), Error> {
        if taken.progress != Progress::Done {
            return Err(DISK_FAILED);
        }
        if taken.kind == Kind::Read {
            let client = self.clients.iter_mut().next().map(|(client, ())| client);
            let buffer = self.clients.buffer(client.ok_or(Error::Gone)?)?;
            // The numbers are right, so this works.
            let copied = self.ram.hand_out(buffer, tag, taken.count);
            copied.map_err(|_| DISK_FAILED)?;
        }
        Ok(())
    }

    /// Goes on with the `flush` that waits. No write and no other flush is in progress. Returns
    /// `false` if it must wait for the end of a reset.
    fn go_on_with_flush(&mut self, context: &mut Context<'_, Request>) -> bool {
        let has_failed = self.writes.have_failed || self.writes.are_lost;
        // Until the reset is done, a write can still reach the disk.
        if has_failed && !self.disk.has_ended_reset() {
            return false;
        }
        let Some(flush) = self.writes.waiting.take() else {
            return true;
        };
        if self.writes.are_lost {
            let _ = self.disk.note::<()>(Err(Trouble::CacheLost.into()));
        }
        let facts = if has_failed {
            Err(DISK_FAILED)
        } else {
            self.ready()
        };
        let answer = match facts {
            Ok(facts) if facts.has_cache => {
                self.writes.storing = Some(Storing {
                    flush: Some(flush),
                    covers: core::mem::take(&mut self.writes.are_unstored),
                });
                if let Err(trouble) = self.disk.begin(FLUSH, Order::Flush) {
                    self.give_up(trouble);
                    return self.go_on_with_flush(context);
                }
                return true;
            }
            Ok(_) => Ok(Answer::Flush),
            Err(error) => Err(error),
        };
        self.writes.forget();
        context.answer(flush, answer);
        true
    }

    /// Gives the new client its buffer. Nothing is in progress. Returns `false` if it must wait
    /// for the end of a reset.
    fn let_in(&mut self, context: &mut Context<'_, Request>) -> bool {
        if !self.disk.has_ended_reset() {
            return false;
        }
        let Some((client, kept)) = self.newcomer.take() else {
            return true;
        };
        // Without the end of the reset, a write of the old client can still come.
        let buffer = if self.disk.is_lost() {
            Err(DISK_FAILED)
        } else {
            self.clients.open_buffer(client, BUFFER)
        };
        if buffer.is_err() {
            self.clients.forget(client);
        }
        context.answer(kept, buffer.map(Answer::Buffer));
        true
    }

    /// Does everything that is possible now, and makes sure that something wakes the server when
    /// there is more to do.
    fn go_on(&mut self, is_woken: bool, context: &mut Context<'_, Request>) -> Rest {
        self.look(is_woken);
        let waits_for_reset = self.answer(context);
        if self.disk.patience.take_ended() {
            // Getting ready has used up the signal.
            self.forget_ended(context);
        }
        let until = if waits_for_reset {
            Until::Change
        } else {
            self.disk.stop_waiting();
            Until::Interrupt
        };
        self.disk.patience.prepare(until)
    }

    /// Goes on until the server can sleep. Without a clock, that is when the disk has finished
    /// everything.
    fn go_on_without_clock(&mut self, context: &mut Context<'_, Request>) {
        loop {
            self.disk.patience.count();
            if self.go_on(true, context) == Rest::Sleep {
                return;
            }
        }
    }
}

impl<D: Driver, S: Signals, C: RootCalls> Server for BlockServer<D, S, C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let result = self.carry_out(request, call);
        if self.go_on(false, call) == Rest::Sleep {
            return result;
        }
        // The client need not wait until the disk has finished.
        match result {
            Ok(Outcome::Kept | Outcome::NoAnswer) => {}
            Ok(Outcome::Answer(answer)) => {
                call.answer_now(Ok(answer));
            }
            Err(error) => {
                call.answer_now(Err(error));
            }
        }
        self.go_on_without_clock(call);
        Ok(match result {
            Ok(Outcome::Kept) => Outcome::Kept,
            _ => Outcome::NoAnswer,
        })
    }

    fn signal(&mut self, bits: u64, context: &mut Context<'_, Request>) {
        self.disk.patience.hear(bits);
        // A signal can come without a reason, so it asks in any case.
        self.forget_ended(context);
        self.disk.patience.take_ended();
        if self.go_on(true, context) == Rest::Look {
            self.go_on_without_clock(context);
        }
    }

    fn given_up(&mut self, client: ProgramNumber) {
        // Only one program can wait: the client, or the one that wants to become it.
        self.places.stop_waiting();
        self.writes.waiting = None;
        if let Some(storing) = &mut self.writes.storing {
            storing.flush = None;
        }
        if self
            .newcomer
            .take_if(|(number, _)| *number == client)
            .is_some()
        {
            self.clients.forget(client);
        }
    }
}
