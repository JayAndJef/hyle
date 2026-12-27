//! What the clients see: programs with connections, and the driver of the card.
//!
//! After each request and each signal, [`NetServer::go_on`] looks at everything that can have
//! changed: time limits, answers that somebody waits for, packets to send, and the next alarm. So
//! no other part has to know who waits for what. At its end, [`NetServer::tell`] signals the programs
//! that do not wait, but have asked for something that is so by now.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use abi::SlotName;
use core::net::Ipv4Addr;
use protocol::common::Buffer;
use protocol::memory::Pages;
use protocol::network::{
    self, Addresses, End, Host, LISTEN_SERVICE, MAX_BYTES, MAX_CLIENTS, MAX_WAITING, NO_NETWORK,
    State, is_name, to_buffer,
};
use protocol::network_cards::{
    self as cards, CardNumber, FIRST_TO_SEND, MAX_PACKET, MIN_PACKET, PACKET_START, PLACE_SIZE,
};
use protocol::streams::{self, Direction, Kind};
use protocol::{Argument, Error, Failure, Name, ProgramNumber, random};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::links::Links;
use runtime::questions::{self, Questions, split};
use runtime::random::Random;
use runtime::reserve::has_memory;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Kept, Outcome, Server};
use runtime::slots::FreeSlots;
use runtime::users::Users;

use crate::clock::{Clock, GONE, MILLISECOND, SECOND};
use crate::connections::Connections;
use crate::dhcp::{Change, Dhcp};
use crate::names::{Found, LookUps};
use crate::number::{narrow, wide};
use crate::pings::Pings;
use crate::sort::{Sorted, sort};
use crate::stack::Stack;

/// How many Replies the server needs: one for each program that can wait, and one for the request
/// that it handles. Together with its Notification, these are all the objects that a program can
/// have.
pub const REPLIES: usize = MAX_WAITING + 1;

/// The slots in which the server keeps the Notifications of the drivers. There is one more than
/// there can be drivers, because the server has to look at the Notification of a fifth one before it
/// can refuse it.
pub type Listeners = [SlotName; cards::MAX_CLIENTS + 1];

/// How long the address stays without a cable.
const CABLE_TIME: u64 = 5 * SECOND;

/// How many packets the server prepares before the driver asks for them.
const PREPARED: usize = 64;

/// The shortest time until the server looks again whether the library has something to send. The
/// library can say "now" and then send nothing, for example while the other computer takes no more.
const SHORTEST_WAIT: u64 = 10 * MILLISECOND;

/// How many bytes in a row must be free before the server keeps something for a client. All that one
/// request adds to the lists needs far less.
const RESERVE: usize = 1 << 14;

/// The longest name, with a dot at its end.
const LONGEST_NAME: usize = 254;

/// The size of the buffer of a program.
const CLIENT_PAGES: Pages = Pages::new(network::BUFFER_PAGES).unwrap();

/// The size of the buffer of a driver.
const DRIVER_PAGES: Pages = Pages::new(cards::BUFFER_PAGES).unwrap();

/// Everything that somebody can ask.
type Request = Either<network::Request, Either<streams::Request, cards::Request>>;

/// The answers.
type Answer = Either<network::Answer, Either<streams::Answer, cards::Answer>>;

/// What a program may do. This never changes, so the server asks the root program only once.
#[derive(Clone, Copy, Debug, Default)]
struct Rights {
    /// Whether it may use `connect`, `look_up` and `ping`.
    may_connect: bool,
    /// Whether it may listen.
    may_listen: bool,
}

/// What the server keeps for a driver.
#[derive(Debug, Default)]
struct Driver {
    /// The slot of its Notification.
    listener: Option<SlotName>,
}

/// The card that there is.
#[derive(Debug)]
struct Card {
    /// The program that drives it.
    driver: ProgramNumber,
    /// Its number.
    number: CardNumber,
    /// Since when the cable is not plugged in.
    no_cable_since: Option<u64>,
    /// How many bytes have arrived.
    received: u64,
    /// How many were sent.
    sent: u64,
    /// Whether the driver knows that there is something to send: the last answer has said so, or
    /// it was signalled since then.
    is_told: bool,
}

/// What a program waits for.
#[derive(Clone, Copy, Debug)]
enum Wish {
    /// That a connection opens.
    Connect(u64),
    /// That somebody connects to this listener.
    Accept(u64),
    /// The next bytes of a stream, at most so many.
    Read(u64, usize),
    /// Room for bytes in a stream, for at most so many.
    Write(u64, usize),
    /// The addresses for a name.
    LookUp(u64),
    /// The answer to a `ping`.
    Ping(u64),
}

/// A request without an answer.
#[derive(Debug)]
struct Waiting {
    /// Who asks.
    program: ProgramNumber,
    /// What it waits for.
    wish: Wish,
    /// For the answer.
    kept: Kept,
}

/// The server. `N` reads the counter of the processor, and `C` is the kernel, or its stand-in in a
/// test.
pub struct NetServer<N, C = SystemCalls> {
    /// Says who has ended.
    root: Root<C>,
    /// The programs with connections.
    clients: Clients<Rights, MAX_CLIENTS, C>,
    /// The drivers.
    drivers: Clients<Driver, { cards::MAX_CLIENTS }, C>,
    /// Where the Notifications of the drivers go.
    listeners: Listeners,
    /// Who uses which stream, and which admissions wait.
    users: Users,
    /// The way to `random`.
    links: Links<C>,
    /// The time.
    clock: Clock<N, C>,
    /// What it was when the last message or signal came.
    now: u64,
    /// The same for measuring, which goes on without the server `clock`.
    real: u64,
    /// The card.
    card: Option<Card>,
    /// The library for TCP/IP.
    stack: Stack,
    /// Where the own address comes from.
    dhcp: Dhcp,
    /// The connections and listeners.
    connections: Connections,
    /// The searches for names.
    names: LookUps,
    /// Every `ping`.
    pings: Pings,
    /// The number of the last search or `ping`.
    last_key: u64,
    /// The requests without an answer, the oldest one first. It has its memory from the start.
    waiting: VecDeque<Waiting>,
    /// Who wants to hear that a stream is ready.
    questions: Questions,
    /// Room for the bytes of one `read` or `write`. Nobody else can change them here.
    scratch: Vec<u8>,
}

/// Asks `random` for new numbers. `None` if there is no such server.
fn draw<C: RootCalls>(links: &Links<C>) -> Option<[u64; 4]> {
    let link = links.get(Name::new(random::SERVICE)?).ok()?;
    Random::new(link).draw().ok()
}

/// Returns whether a stream is ready, as `docs/spec/streams.md` says it: `read` or `write` would
/// not wait. That is so too if they would fail.
fn is_stream_ready(
    connections: &Connections,
    stack: &Stack,
    stream: u64,
    wish: questions::Wish,
) -> bool {
    match wish {
        questions::Wish::Read => connections.can_read(stream, stack),
        questions::Wish::Write => connections.room(stream, stack).is_some(),
    }
}

/// Turns the answer to `read` or `write` into the one to `read_now` or `write_now`.
const fn at_once(answer: Answer) -> Answer {
    use streams::Answer::{Read, ReadNow, Write, WriteNow};
    match answer {
        Either::Second(Either::First(Read { count })) => {
            Either::Second(Either::First(ReadNow { count }))
        }
        Either::Second(Either::First(Write { count })) => {
            Either::Second(Either::First(WriteNow { count }))
        }
        other => other,
    }
}

/// Returns the sooner one of two times.
fn sooner(one: Option<u64>, other: Option<u64>) -> Option<u64> {
    [one, other].into_iter().flatten().min()
}

impl<N: FnMut() -> u64, C: RootCalls> NetServer<N, C> {
    /// Starts without a card.
    ///
    /// - The root program signals `notification` when a client ends. It needs the badge [`GONE`].
    /// - `listeners` are empty slots that nobody else uses.
    ///
    /// # Errors
    /// - As for [`Root::listen`].
    /// - [`Error::OutOfMemory`] if there is no memory for what the server needs from the start.
    pub fn new(
        root: Root<C>,
        clock: Clock<N, C>,
        notification: SlotName,
        listeners: Listeners,
    ) -> Result<Self, Failure> {
        let mut waiting = VecDeque::new();
        let mut scratch = Vec::new();
        waiting
            .try_reserve_exact(MAX_WAITING)
            .and_then(|()| scratch.try_reserve_exact(MAX_BYTES))
            .map_err(|_| Error::OutOfMemory)?;
        scratch.resize(MAX_BYTES, 0);
        Ok(Self {
            root,
            clients: Clients::new(root, notification)?,
            drivers: Clients::new(root, notification)?,
            listeners,
            users: Users::new(),
            links: Links::new(root),
            clock,
            now: 0,
            real: 0,
            card: None,
            stack: Stack::new()?,
            dhcp: Dhcp::new(),
            connections: Connections::new()?,
            names: LookUps::new()?,
            pings: Pings::new()?,
            last_key: 0,
            waiting,
            questions: Questions::new(FreeSlots::new()),
            scratch,
        })
    }

    /// Gives the server the slots for the Notifications of the programs that `listen` for their
    /// streams. It needs at most [`MAX_CLIENTS`] of them. The drivers have [slots](Listeners) of
    /// their own, so neither can take those of the other.
    ///
    /// Without this, it takes the first ones of [`FreeSlots::new`], and nothing else may be there.
    #[must_use]
    pub fn with_slots(self, slots: FreeSlots) -> Self {
        Self {
            questions: Questions::new(slots),
            ..self
        }
    }

    // What happens after each request and each signal.

    /// Notes the time. If there is a new clock, all limits begin again.
    fn note_time(&mut self) {
        let is_new = self.clock.look();
        self.now = self.clock.now();
        self.real = self.clock.real();
        if !is_new {
            return;
        }
        self.dhcp.begin_again(self.now);
        self.connections.begin_again(self.now);
        self.names.begin_again(self.now);
        self.pings.begin_again(self.now);
        if let Some(card) = &mut self.card {
            card.no_cable_since = card.no_cable_since.and(Some(self.now));
        }
    }

    /// Does everything that can be done now, and makes sure that somebody wakes the server when
    /// there is more.
    fn go_on(&mut self, context: &mut Context<'_, Request>) {
        let due = self.work(context);
        self.tell(context);
        if let Some(due) = due {
            self.clock.wake_at(due);
        }
    }

    /// Signals those who have asked for something that is so by now.
    fn tell(&mut self, context: &mut Context<'_, Request>) {
        let Self {
            questions,
            connections,
            stack,
            ..
        } = self;
        questions.signal(context, |stream, wish| {
            is_stream_ready(connections, stack, stream, wish)
        });
    }

    /// Does everything that can be done now. Returns when there is more.
    fn work(&mut self, context: &mut Context<'_, Request>) -> Option<u64> {
        let due = self.advance(context);
        let has_cable = self.has_cable();
        if has_cable {
            self.prepare(PREPARED);
            self.tell_driver(context);
        }
        let mut due = due;
        // With a full queue, the driver comes anyway.
        if has_cable && self.stack.queue.len() < PREPARED {
            let next = self.stack.next_round(self.now);
            let soonest = self.now.saturating_add(SHORTEST_WAIT);
            due = sooner(due, next.map(|time| time.max(soonest)));
        }
        due
    }

    /// Looks at all time limits, and answers whoever need not wait any more. Returns when the next
    /// limit is over.
    fn advance(&mut self, context: &mut Context<'_, Request>) -> Option<u64> {
        let now = self.now;
        let mut due = self.check_cable();
        let change = self.dhcp.act(&mut self.stack, now, || draw(&self.links));
        self.change_address(change);
        due = sooner(due, self.dhcp.due());
        due = sooner(due, self.connections.act(&mut self.stack, now));
        let names = self.names.act(&mut self.stack, now, || draw(&self.links));
        due = sooner(due, names);
        due = sooner(due, self.pings.act(now));
        due = sooner(due, self.look_for_neighbors());
        self.wake(context);
        due
    }

    /// Makes sure that packets can go to everybody whom somebody wants to reach. Returns when to
    /// do that again.
    fn look_for_neighbors(&mut self) -> Option<u64> {
        let Self {
            stack,
            dhcp,
            connections,
            names,
            pings,
            now,
            ..
        } = self;
        let all = dhcp.wanted().into_iter();
        let all = all.chain(connections.wanted(*now));
        let all = all.chain(names.wanted()).chain(pings.wanted());
        all.filter_map(|address| stack.look_for(address, *now))
            .min()
    }

    /// Gives up the address if the cable is gone for too long. Returns when that will be so.
    fn check_cable(&mut self) -> Option<u64> {
        let card = self.card.as_ref()?;
        let end = card.no_cable_since?.saturating_add(CABLE_TIME);
        self.stack.place()?;
        if self.now < end {
            return Some(end);
        }
        self.dhcp.stop(&mut self.stack);
        self.lose_address();
        None
    }

    /// Lets the library prepare packets, until `count` wait or there are no more.
    fn prepare(&mut self, count: usize) {
        while self.stack.queue.len() < count && self.stack.round(self.now) {
            self.pings.note_sent(&mut self.stack, self.real);
        }
    }

    /// Signals the driver if there is something to send that it does not know of.
    fn tell_driver(&mut self, context: &mut Context<'_, Request>) {
        let Some(card) = self.card.as_mut().filter(|card| !card.is_told) else {
            return;
        };
        if self.stack.queue.len() == 0 {
            return;
        }
        card.is_told = true;
        if let Some(driver) = self.drivers.find(card.driver)
            && let Some(listener) = driver.listener
            && !context.signal(listener)
        {
            driver.listener = None;
        }
    }

    /// Returns whether there is a card with a cable.
    fn has_cable(&self) -> bool {
        let card = self.card.as_ref();
        card.is_some_and(|card| card.no_cable_since.is_none())
    }

    /// Uses the address that DHCP has got, or gives it up.
    fn change_address(&mut self, change: Option<Change>) {
        match change {
            None => {}
            Some(Change::Lost) => self.lose_address(),
            Some(Change::Got(lease)) => {
                let old = self.stack.place();
                if old.is_some_and(|old| old.own != lease.place.own) {
                    self.lose_address();
                }
                if old != Some(lease.place) {
                    self.stack.set_place(Some(lease.place));
                }
            }
        }
    }

    /// There is no address any more, so everything that needs one ends.
    fn lose_address(&mut self) {
        self.connections.lose_network(&mut self.stack, self.now);
        self.names.lose_network(&mut self.stack);
        self.pings.lose_network();
        self.stack.set_place(None);
    }

    /// There is no card any more.
    fn lose_card(&mut self) {
        self.dhcp.stop(&mut self.stack);
        self.lose_address();
        self.stack.stop();
        self.card = None;
    }

    // Those who wait.

    /// Answers all requests in the list that need not wait any more, the oldest one first.
    fn wake(&mut self, context: &mut Context<'_, Request>) {
        let mut index = 0_usize;
        while let Some(waiting) = self.waiting.get(index) {
            if !self.is_ready(waiting.wish) {
                index = index.saturating_add(1);
                continue;
            }
            if let Some(Waiting {
                program,
                wish,
                kept,
            }) = self.waiting.remove(index)
            {
                self.complete(program, wish, |answer| context.answer(kept, answer));
            }
            // What one program has done can let an earlier one go on.
            index = 0;
        }
    }

    /// Returns whether a request can be answered now.
    fn is_ready(&mut self, wish: Wish) -> bool {
        let Self {
            connections, stack, ..
        } = self;
        match wish {
            Wish::Connect(number) => connections.opened(number).is_some(),
            Wish::Accept(listener) => connections.first_pending(listener).is_some(),
            Wish::Read(stream, _) => connections.can_read(stream, stack),
            Wish::Write(stream, _) => connections.room(stream, stack).is_some(),
            Wish::LookUp(key) => self.names.result(key).is_some(),
            Wish::Ping(key) => self.pings.result(key).is_some(),
        }
    }

    /// Carries out a request that need not wait any more. `send` answers, and returns whether the
    /// program has got the answer. If not, it is as if the program had never asked.
    fn complete(
        &mut self,
        program: ProgramNumber,
        wish: Wish,
        send: impl FnOnce(Result<Answer, Error>) -> bool,
    ) {
        match wish {
            Wish::Connect(number) => self.complete_connect(program, number, send),
            Wish::Accept(listener) => self.complete_accept(program, listener, send),
            Wish::Read(stream, most) => self.complete_read(program, stream, most, send),
            Wish::Write(stream, count) => self.complete_write(program, stream, count, send),
            Wish::LookUp(key) => {
                let result = self.names.result(key).unwrap_or(Err(Error::Gone));
                self.names.forget(key, &mut self.stack);
                let answer = result.and_then(|found| self.hand_over(program, found));
                send(answer.map(Either::First));
            }
            Wish::Ping(key) => {
                let result = self.pings.result(key).unwrap_or(Err(Error::Gone));
                self.pings.forget(key, &mut self.stack);
                let answer = result.map(|microseconds| network::Answer::Ping { microseconds });
                send(answer.map(Either::First));
            }
        }
    }

    /// Answers `connect`.
    fn complete_connect(
        &mut self,
        program: ProgramNumber,
        number: u64,
        send: impl FnOnce(Result<Answer, Error>) -> bool,
    ) {
        let opened = self.connections.opened(number);
        let opened = opened.unwrap_or(Err(Error::Gone));
        if let Err(error) = opened {
            self.connections.forget(number, &mut self.stack);
            send(Err(error));
            return;
        }
        if let Err(error) = self.use_stream(program, number) {
            self.connections.release(number, &mut self.stack, self.now);
            send(Err(error));
            return;
        }
        let answer = network::Answer::Connect { stream: number };
        if !send(Ok(Either::First(answer))) {
            self.give_up_stream(program, number);
        }
    }

    /// Answers `accept`. If the program has not got the answer, the connection still waits.
    fn complete_accept(
        &mut self,
        program: ProgramNumber,
        listener: u64,
        send: impl FnOnce(Result<Answer, Error>) -> bool,
    ) {
        let Some((stream, other)) = self.connections.first_pending(listener) else {
            send(Err(Error::NotFound));
            return;
        };
        if !has_memory(RESERVE) {
            send(Err(Error::LimitReached));
            return;
        }
        let answer = network::Answer::Accept { stream, other };
        if send(Ok(Either::First(answer))) {
            self.connections.accept(stream);
            if self.users.add(program, stream).is_err() {
                self.connections.release(stream, &mut self.stack, self.now);
            }
        }
    }

    /// Answers `read`.
    fn complete_read(
        &mut self,
        program: ProgramNumber,
        stream: u64,
        most: usize,
        send: impl FnOnce(Result<Answer, Error>) -> bool,
    ) {
        let Self {
            clients,
            connections,
            stack,
            scratch,
            ..
        } = self;
        let most = most.min(scratch.len());
        let bytes = scratch.get_mut(..most).unwrap_or_default();
        let result = connections.peek(stream, bytes, stack).and_then(|count| {
            let bytes = bytes.get(..count).unwrap_or_default();
            let buffer = clients.buffer(program)?;
            // It has more room than one connection has bytes.
            buffer.write(0, bytes).map_err(|_| Error::NotAllowed)?;
            Ok(count)
        });
        let answer = result.map(|count| streams::Answer::Read { count: wide(count) });
        if send(answer.map(|answer| Either::Second(Either::First(answer))))
            && let Ok(count) = result
        {
            connections.take(stream, count, stack);
        }
    }

    /// Answers `write`.
    fn complete_write(
        &mut self,
        program: ProgramNumber,
        stream: u64,
        count: usize,
        send: impl FnOnce(Result<Answer, Error>) -> bool,
    ) {
        let Self {
            clients,
            connections,
            stack,
            scratch,
            ..
        } = self;
        let room = connections.room(stream, stack).unwrap_or(Ok(0));
        let count = room.map(|room| room.min(count).min(scratch.len()));
        let bytes = scratch.get_mut(..count.unwrap_or(0)).unwrap_or_default();
        let result = count.and_then(|count| {
            let buffer = clients.buffer(program)?;
            // From here on, the program can change its buffer without any harm.
            buffer.read(0, bytes).map_err(|_| Error::NotAllowed)?;
            Ok(streams::Answer::Write { count: wide(count) })
        });
        let has_worked = result.is_ok();
        if send(result.map(|answer| Either::Second(Either::First(answer)))) && has_worked {
            connections.send(stream, bytes, stack);
        }
    }

    /// Writes addresses into the buffer of a program.
    fn hand_over(
        &mut self,
        program: ProgramNumber,
        found: Found,
    ) -> Result<network::Answer, Error> {
        let buffer = self.clients.buffer(program)?;
        let mut count = 0_u64;
        for address in found.iter() {
            let place = count.saturating_mul(4);
            let written = buffer.write(place, &to_buffer(address));
            written.map_err(|_| Error::NotAllowed)?;
            count = count.saturating_add(1);
        }
        Ok(network::Answer::LookUp { count })
    }

    /// Ends what a program has waited for, because nobody waits any more.
    fn cancel(&mut self, wish: Wish) {
        match wish {
            Wish::Connect(number) => self.connections.forget(number, &mut self.stack),
            Wish::LookUp(key) => self.names.forget(key, &mut self.stack),
            Wish::Ping(key) => self.pings.forget(key, &mut self.stack),
            Wish::Accept(_) | Wish::Read(..) | Wish::Write(..) => {}
        }
    }

    /// Answers a request now if it need not wait, and keeps it otherwise.
    fn answer_or_keep(
        &mut self,
        wish: Wish,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let program = call.client();
        if self.is_ready(wish) {
            self.complete(program, wish, |answer| call.answer_now(answer));
            return Ok(Outcome::NoAnswer);
        }
        let kept = self.check_waiting().and_then(|()| call.keep());
        match kept {
            Ok(kept) => {
                self.waiting.push_back(Waiting {
                    program,
                    wish,
                    kept,
                });
                Ok(Outcome::Kept)
            }
            Err(error) => {
                self.cancel(wish);
                Err(error)
            }
        }
    }

    /// Carries out `read_now` or `write_now`.
    ///
    /// # Errors
    /// Those of `read` and `write`, and then:
    /// - [`Error::NotYet`] if it would have to wait. The server remembers the question.
    /// - As for [`remember`](Self::remember).
    fn move_now(
        &mut self,
        (stream, question): (u64, questions::Wish),
        count: u64,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let program = call.client();
        let count = self.check_bytes(program, stream, count)?;
        let wish = match question {
            questions::Wish::Read => Wish::Read(stream, count),
            questions::Wish::Write => Wish::Write(stream, count),
        };
        if !self.is_ready(wish) {
            self.remember(program, stream, [question])?;
            return Err(Error::NotYet);
        }
        self.complete(program, wish, |answer| call.answer_now(answer.map(at_once)));
        Ok(Outcome::NoAnswer)
    }

    /// Remembers what a program has asked and what is not so yet.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if there is no memory for that.
    fn remember(
        &mut self,
        program: ProgramNumber,
        stream: u64,
        wishes: impl IntoIterator<Item = questions::Wish>,
    ) -> Result<(), Error> {
        for wish in wishes {
            if !has_memory(RESERVE) {
                return Err(Error::LimitReached);
            }
            self.questions.remember(program, stream, wish);
        }
        Ok(())
    }

    /// Makes sure that one more program can wait.
    fn check_waiting(&self) -> Result<(), Error> {
        if self.waiting.len() < MAX_WAITING {
            Ok(())
        } else {
            Err(Error::LimitReached)
        }
    }

    /// Makes a program a user of a stream.
    fn use_stream(&mut self, program: ProgramNumber, stream: u64) -> Result<(), Error> {
        if !has_memory(RESERVE) {
            return Err(Error::LimitReached);
        }
        self.users.add(program, stream)
    }

    /// Undoes [`use_stream`](Self::use_stream).
    fn give_up_stream(&mut self, program: ProgramNumber, stream: u64) {
        let Self {
            users,
            connections,
            stack,
            now,
            questions,
            ..
        } = self;
        questions.close(program, stream);
        // It is a user, so this works.
        let _ = users.close(program, stream, |stream| {
            connections.release(stream, stack, *now);
        });
    }

    // Requests of programs.

    /// Returns what a program may do. A new one becomes a client.
    ///
    /// # Errors
    /// - [`Error::LimitReached`] if there are too many clients.
    /// - [`Error::NotAllowed`] if it may use neither of the two services.
    /// - [`Error::Gone`] if it has ended.
    fn rights(&mut self, client: ProgramNumber) -> Result<Rights, Error> {
        if let Some(rights) = self.clients.find(client) {
            return Ok(*rights);
        }
        if self.clients.iter().count() >= MAX_CLIENTS {
            return Err(Error::LimitReached);
        }
        let ask = |name| {
            let name = Name::new(name).ok_or(Error::NotAllowed)?;
            self.clients.may_connect(client, name)
        };
        let rights = Rights {
            may_connect: ask(network::SERVICE)?,
            may_listen: ask(LISTEN_SERVICE)?,
        };
        if !(rights.may_connect || rights.may_listen) {
            return Err(Error::NotAllowed);
        }
        *self.clients.find_or_add(client)? = rights;
        Ok(rights)
    }

    /// Carries out the admissions that wait for a client.
    fn arrive(&mut self, client: ProgramNumber) -> Result<(), Error> {
        if !self.users.has_waiting(client) {
            return Ok(());
        }
        if !has_memory(RESERVE) {
            return Err(Error::LimitReached);
        }
        let Self {
            clients,
            users,
            connections,
            stack,
            now,
            ..
        } = self;
        let ended = |stream| connections.release(stream, stack, *now);
        users.arrive(client, clients, ended).map(drop)
    }

    /// Makes sure that there is a network, and that this can be the address of another computer in
    /// it.
    fn check_host(&self, host: Host) -> Result<(), Error> {
        let place = self.stack.place().ok_or(NO_NETWORK)?;
        let is_other = place.is_other(host.get());
        let wrong = Error::InvalidArgument(Argument::Word1);
        is_other.then_some(()).ok_or(wrong)
    }

    /// Returns a number for a search or a `ping`.
    const fn next_key(&mut self) -> u64 {
        self.last_key = self.last_key.saturating_add(1);
        self.last_key
    }

    /// Carries out a request about the network.
    fn network(
        &mut self,
        rights: Rights,
        request: network::Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        use network::{Answer, Request};
        let client = call.client();
        let allowed = |is_allowed: bool| is_allowed.then_some(()).ok_or(Error::NotAllowed);
        let answer = match request {
            Request::Describe => Answer::Describe {
                version: network::VERSION,
            },
            Request::Buffer => Answer::Buffer(self.open_buffer(client)?),
            Request::Connect { host, port } => {
                allowed(rights.may_connect)?;
                let other = End {
                    address: host.get(),
                    port,
                };
                let number = self.connect(client, host, other)?;
                return self.answer_or_keep(Wish::Connect(number), call);
            }
            Request::Finish { stream } => {
                self.check_user(client, stream)?;
                self.connections.finish(stream, &mut self.stack);
                Answer::Finish
            }
            Request::Listen { port } => {
                allowed(rights.may_listen)?;
                let listener = self.connections.listen(client, port)?;
                Answer::Listen { listener }
            }
            Request::Accept { listener } => {
                if !self.connections.has_listener(client, listener) {
                    return Err(Error::NotFound);
                }
                self.users.check_room(client)?;
                return self.answer_or_keep(Wish::Accept(listener), call);
            }
            Request::StopListening { listener } => {
                let Self {
                    connections, stack, ..
                } = self;
                connections.stop_listening(client, listener, stack, self.now)?;
                Answer::StopListening
            }
            Request::Ends { stream } => {
                self.check_user(client, stream)?;
                let ends = self.connections.ends(stream);
                let (own, other) = ends.ok_or(Error::NotFound)?;
                Answer::Ends { own, other }
            }
            Request::LookUp { length } => {
                allowed(rights.may_connect)?;
                return self.look_up(length, call);
            }
            Request::Ping {
                host,
                bytes,
                milliseconds,
            } => {
                allowed(rights.may_connect)?;
                if !self.pings.has_room() {
                    return Err(Error::LimitReached);
                }
                self.check_waiting()?;
                self.check_host(host)?;
                let key = self.next_key();
                let limit = milliseconds.saturating_mul(MILLISECOND);
                let size = narrow(bytes);
                let limit = (limit, self.now);
                self.pings.begin(key, host, size, limit, &mut self.stack)?;
                return self.answer_or_keep(Wish::Ping(key), call);
            }
            Request::State => Answer::State(self.state()),
            Request::Card => {
                let card = self.card.as_ref().ok_or(NO_NETWORK)?;
                Answer::Card {
                    card: card.number,
                    received: card.received,
                    sent: card.sent,
                }
            }
        };
        Ok(Outcome::Answer(Either::First(answer)))
    }

    /// Begins a connection for a program.
    fn connect(&mut self, client: ProgramNumber, host: Host, other: End) -> Result<u64, Error> {
        self.users.check_room(client)?;
        self.check_waiting()?;
        if !self.connections.has_room(client) || !has_memory(RESERVE) {
            return Err(Error::LimitReached);
        }
        self.check_host(host)?;
        let Self {
            connections,
            stack,
            links,
            now,
            ..
        } = self;
        connections.connect(client, other, stack, *now, || draw(links))
    }

    /// Begins to look for a name.
    fn look_up(
        &mut self,
        length: u64,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        let mut name = [0; LONGEST_NAME];
        let name = name.get_mut(..narrow(length)).unwrap_or_default();
        let buffer = self.clients.buffer(client)?;
        buffer.read(0, name).map_err(|_| Error::NotAllowed)?;
        if !is_name(name) {
            return Err(Error::InvalidArgument(Argument::Word1));
        }
        if let Some(address) = address_in(name) {
            let answer = self.hand_over(client, Found::one(address))?;
            return Ok(Outcome::Answer(Either::First(answer)));
        }
        if !self.names.has_room() {
            return Err(Error::LimitReached);
        }
        self.check_waiting()?;
        let lease = self.dhcp.lease().ok_or(NO_NETWORK)?;
        let key = self.next_key();
        let Self {
            names,
            stack,
            links,
            now,
            ..
        } = self;
        names.begin(key, name, lease.name_servers, stack, *now, || draw(links))?;
        self.answer_or_keep(Wish::LookUp(key), call)
    }

    /// Says whether there is a network.
    fn state(&self) -> State {
        let Some(card) = &self.card else {
            return State::NoCard;
        };
        if let Some(lease) = self.dhcp.lease()
            && self.stack.place().is_some()
        {
            let [name_server, ..] = lease.name_servers;
            return State::Ready(Addresses {
                own: lease.place.own.get(),
                network_bits: lease.place.bits,
                router: lease.place.router.map(Host::get),
                name_server: name_server.map(Host::get),
            });
        }
        if card.no_cable_since.is_some() {
            State::NoCable
        } else {
            State::NoAddress
        }
    }

    /// Returns the buffer of a program. It is the same one for connections and for streams.
    fn open_buffer(&mut self, client: ProgramNumber) -> Result<Buffer, Error> {
        self.clients.open_buffer(client, CLIENT_PAGES)
    }

    /// Makes sure that a program uses a stream.
    fn check_user(&self, client: ProgramNumber, stream: u64) -> Result<(), Error> {
        let uses = self.users.uses(client, stream);
        uses.then_some(()).ok_or(Error::NotFound)
    }

    /// Carries out a request about streams.
    fn streams(
        &mut self,
        request: streams::Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        use streams::{Answer, Request};
        let client = call.client();
        let answer = match request {
            Request::Describe => Answer::Describe {
                version: streams::VERSION,
            },
            Request::Buffer => Answer::Buffer(self.open_buffer(client)?),
            Request::Read { stream, most } => {
                let most = self.check_bytes(client, stream, most)?;
                return self.answer_or_keep(Wish::Read(stream, most), call);
            }
            Request::Write { stream, count } => {
                let count = self.check_bytes(client, stream, count)?;
                return self.answer_or_keep(Wish::Write(stream, count), call);
            }
            Request::ReadNow { stream, most } => {
                return self.move_now((stream, questions::Wish::Read), most, call);
            }
            Request::WriteNow { stream, count } => {
                return self.move_now((stream, questions::Wish::Write), count, call);
            }
            Request::Ready { stream, direction } => {
                self.check_user(client, stream)?;
                let is_ready = |wish| is_stream_ready(&self.connections, &self.stack, stream, wish);
                let (ready, asked) = split(direction, Direction::Both, is_ready);
                self.remember(client, stream, asked.into_iter().flatten())?;
                Answer::Ready {
                    ready,
                    is_gone: self.connections.is_over(stream),
                }
            }
            Request::Listen { .. } => {
                if !has_memory(RESERVE) {
                    return Err(Error::LimitReached);
                }
                // It is a client by now, so the server hears of its end.
                self.questions.listen(call)?;
                Answer::Listen
            }
            Request::Close { stream } => {
                self.check_user(client, stream)?;
                self.give_up_stream(client, stream);
                Answer::Close
            }
            Request::Admit { stream, program } => {
                // Other mistakes count before the missing memory. `let_in` finds them.
                let is_right = program != client && self.users.uses(client, stream);
                if is_right && !has_memory(RESERVE) {
                    return Err(Error::LimitReached);
                }
                let clients = &self.clients;
                let watch = |program| clients.expect(program);
                self.users.let_in(client, program, stream, watch)?;
                Answer::Admit
            }
            Request::TakeBack { program } => {
                let Self {
                    users,
                    connections,
                    stack,
                    now,
                    ..
                } = self;
                let idle = users.take_back(client, program, |stream| {
                    connections.release(stream, stack, *now);
                });
                self.stop_expecting(idle);
                Answer::TakeBack
            }
            Request::Kind { stream } => {
                self.check_user(client, stream)?;
                Answer::Kind {
                    kind: Kind::Connection,
                    direction: Direction::Both,
                }
            }
        };
        Ok(Outcome::Answer(Either::Second(Either::First(answer))))
    }

    /// Checks a request to read or write, and returns the number of bytes.
    fn check_bytes(
        &mut self,
        client: ProgramNumber,
        stream: u64,
        count: u64,
    ) -> Result<usize, Error> {
        let size = self.clients.buffer(client)?.size();
        let count = usize::try_from(count).ok();
        let count = count.filter(|count| (1..=size).contains(count));
        let count = count.ok_or(Error::InvalidArgument(Argument::Word2))?;
        self.check_user(client, stream)?;
        Ok(count)
    }

    // Requests of drivers.

    /// Makes sure that this program may be a driver.
    fn check_driver(&mut self, client: ProgramNumber) -> Result<(), Error> {
        if self.drivers.find(client).is_some() {
            return Ok(());
        }
        let name = Name::new(cards::SERVICE).ok_or(Error::NotAllowed)?;
        let is_allowed = self.drivers.may_connect(client, name)?;
        is_allowed.then_some(()).ok_or(Error::NotAllowed)
    }

    /// Carries out a request of a driver.
    fn cards(
        &mut self,
        request: cards::Request,
        call: &mut Call<'_, Request>,
    ) -> Result<cards::Answer, Error> {
        use cards::{Answer, Request};
        let client = call.client();
        self.check_driver(client)?;
        Ok(match request {
            Request::Describe => Answer::Describe {
                version: cards::VERSION,
            },
            Request::Buffer => Answer::Buffer(self.drivers.open_buffer(client, DRIVER_PAGES)?),
            Request::Listen { .. } => {
                self.listen(client, call)?;
                Answer::Listen
            }
            Request::Arrived {
                card,
                has_cable,
                largest,
            } => Answer::Arrived {
                is_wanted: self.arrived(client, card, has_cable, narrow(largest))?,
            },
            Request::Gone => {
                self.card_of(client)?;
                self.lose_card();
                Answer::Gone
            }
            Request::Cable { has_cable } => {
                self.card_of(client)?;
                self.change_cable(has_cable);
                Answer::Cable
            }
            Request::Exchange { arrived, room } => {
                self.card_of(client)?;
                let (count, has_more) = self.exchange(arrived, narrow(room), call)?;
                Answer::Exchange { count, has_more }
            }
        })
    }

    /// Returns the card of this driver.
    fn card_of(&mut self, client: ProgramNumber) -> Result<&mut Card, Error> {
        let card = self.card.as_mut().filter(|card| card.driver == client);
        card.ok_or(Error::NotFound)
    }

    /// Keeps the Notification of a driver.
    fn listen(&mut self, client: ProgramNumber, call: &mut Call<'_, Request>) -> Result<(), Error> {
        let used = |slot: &SlotName| {
            let mut drivers = self.drivers.iter();
            drivers.any(|driver| driver.listener == Some(*slot))
        };
        let free = self.listeners.iter().find(|slot| !used(slot)).copied();
        let old = self.drivers.find(client).and_then(|driver| driver.listener);
        let slot = old.or(free).ok_or(Error::LimitReached)?;
        call.take_notification(slot)?;
        match self.drivers.find_or_add(client) {
            Ok(driver) => driver.listener = Some(slot),
            Err(error) => {
                call.delete(slot);
                return Err(error);
            }
        }
        Ok(())
    }

    /// A driver offers a card. Returns whether the server wants it.
    fn arrived(
        &mut self,
        driver: ProgramNumber,
        number: CardNumber,
        has_cable: bool,
        largest: usize,
    ) -> Result<bool, Error> {
        let known = self.drivers.find(driver).ok_or(Error::NotAllowed)?;
        if known.listener.is_none() {
            return Err(Error::NotAllowed);
        }
        self.drivers.buffer(driver)?;
        if let Some(card) = &self.card {
            return if card.driver == driver {
                Err(Error::AlreadyExists)
            } else {
                Ok(false)
            };
        }
        let Some([seed, ..]) = draw(&self.links) else {
            return Ok(false);
        };
        self.stack.start(number, largest, seed, self.now);
        self.card = Some(Card {
            driver,
            number,
            no_cable_since: (!has_cable).then_some(self.now),
            received: 0,
            sent: 0,
            is_told: false,
        });
        if has_cable {
            self.dhcp.start(number, &mut self.stack, self.now);
        }
        Ok(true)
    }

    /// The cable was plugged in or pulled out.
    fn change_cable(&mut self, has_cable: bool) {
        let Some(card) = &mut self.card else {
            return;
        };
        if has_cable == card.no_cable_since.is_none() {
            return;
        }
        card.no_cable_since = (!has_cable).then_some(self.now);
        let number = card.number;
        if self.stack.place().is_some() {
            // It was not gone for long, or it is only gone since now.
            return;
        }
        self.stack.queue.clear();
        if has_cable {
            self.dhcp.start(number, &mut self.stack, self.now);
        } else {
            self.dhcp.stop(&mut self.stack);
        }
    }

    /// Takes the packets that have arrived, and hands over those to send. Returns how many these
    /// are, and whether there are more.
    fn exchange(
        &mut self,
        arrived: u64,
        room: usize,
        call: &mut Call<'_, Request>,
    ) -> Result<(u64, bool), Error> {
        let driver = call.client();
        for index in 0..arrived {
            self.take_in(driver, index)?;
        }
        self.advance(call);
        if !self.has_cable() {
            // Nothing would arrive. It waits until the cable is back.
            self.card_of(driver)?.is_told = false;
            return Ok((0, false));
        }
        self.prepare(room);
        let mut count = 0_u64;
        let mut bytes = 0_u64;
        let buffer = self.drivers.buffer(driver)?;
        while narrow(count) < room {
            let place = FIRST_TO_SEND.saturating_add(count);
            let place = place.saturating_mul(PLACE_SIZE);
            let connections = &mut self.connections;
            let taken = self.stack.queue.take(|packet| {
                connections.correct(packet);
                let length = u16::try_from(packet.len()).unwrap_or(0).to_le_bytes();
                // The buffer has 128 places, so both work.
                let _ = buffer.write(place, &length);
                let _ = buffer.write(place.saturating_add(PACKET_START), packet);
            });
            let Some(length) = taken else {
                break;
            };
            bytes = bytes.saturating_add(wide(length));
            count = count.saturating_add(1);
        }
        // One more round shows whether there is anything left.
        self.prepare(1);
        let has_more = self.stack.queue.len() > 0;
        let card = self.card_of(driver)?;
        card.sent = card.sent.saturating_add(bytes);
        card.is_told = has_more;
        Ok((count, has_more))
    }

    /// Copies one packet that has arrived, and handles it.
    fn take_in(&mut self, driver: ProgramNumber, index: u64) -> Result<(), Error> {
        let place = index.saturating_mul(PLACE_SIZE);
        let buffer = self.drivers.buffer(driver)?;
        let mut length = [0; 2];
        let mut bytes = [0; MAX_PACKET];
        let copied = buffer.read(place, &mut length);
        copied.map_err(|_| Error::NotAllowed)?;
        let length = usize::from(u16::from_le_bytes(length));
        let Some(packet) = bytes.get_mut(..length).filter(|_| length >= MIN_PACKET) else {
            // It costs only this packet.
            return Ok(());
        };
        // From here on, the driver can change its buffer without any harm.
        let copied = buffer.read(place.saturating_add(PACKET_START), packet);
        copied.map_err(|_| Error::NotAllowed)?;
        let card = self.card_of(driver)?;
        card.received = card.received.saturating_add(wide(length));
        let number = card.number;
        self.receive(number, packet);
        Ok(())
    }

    /// Handles one packet from outside.
    fn receive(&mut self, card: CardNumber, packet: &[u8]) {
        #[cfg(feature = "testing")]
        crash_if_asked(packet);
        let place = self.stack.place();
        let now = self.now;
        let Some(sorted) = sort(packet, card, place) else {
            return;
        };
        let Self {
            stack,
            connections,
            names,
            pings,
            links,
            ..
        } = self;
        match sorted {
            Sorted::Usual => stack.receive(packet, now),
            Sorted::Arp => stack.receive_arp(packet, now),
            Sorted::Dhcp { server, text } => {
                let change = self.dhcp.receive(server, text, now);
                self.change_address(change);
            }
            Sorted::Tcp { other, port, wish } => {
                let Some(place) = place else {
                    return;
                };
                if wish.opens && !has_memory(RESERVE) {
                    return;
                }
                let own = End {
                    address: place.own.get(),
                    port,
                };
                let ends = (own, other);
                connections.receive(packet, ends, wish, stack, now, || draw(links));
            }
            Sorted::Udp { other, port, text } => {
                if !names.receive(other, port, text, stack, now, || draw(links)) {
                    // The library says that nobody is there.
                    stack.receive(packet, now);
                }
            }
            Sorted::Echo {
                other,
                number,
                sequence,
                bytes,
            } => pings.receive(other, (number, sequence), bytes, self.real),
        }
    }

    // Programs that have ended.

    /// Forgets all programs that have ended.
    fn forget_ended(&mut self, context: &mut Context<'_, Request>) {
        while let Ok(Some(program)) = self.root.next_gone() {
            if let Some(driver) = self.drivers.forget_one(program)
                && let Some(listener) = driver.listener
            {
                context.delete(listener);
            }
            if self
                .card
                .as_ref()
                .is_some_and(|card| card.driver == program)
            {
                self.lose_card();
            }
            self.clients.forget_one(program);
            if let Some(waiting) = self.take_waiting(program) {
                // Nobody gets it, but it frees the Reply.
                context.answer(waiting.kept, Err(Error::Gone));
                self.cancel(waiting.wish);
            }
            let Self {
                users,
                connections,
                stack,
                now,
                questions,
                ..
            } = self;
            questions.forget(program, context);
            connections.forget_program(program, stack, *now);
            let idle = users.forget(program, |stream| connections.release(stream, stack, *now));
            self.stop_expecting(idle);
        }
    }

    /// Ends the watch over programs for which no admission waits any more. The clock is watched
    /// for another reason.
    fn stop_expecting(&mut self, idle: Vec<ProgramNumber>) {
        for program in idle {
            if !self.clock.is_server(program) {
                self.clients.stop_expecting(program);
            }
        }
    }

    /// Takes the request of a program out of the list.
    fn take_waiting(&mut self, program: ProgramNumber) -> Option<Waiting> {
        let mut waiting = self.waiting.iter();
        let index = waiting.position(|one| one.program == program)?;
        self.waiting.remove(index)
    }

    /// Carries out any request.
    fn carry_out(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        if let Either::Second(Either::Second(request)) = request {
            let answer = self.cards(request, call)?;
            return Ok(Outcome::Answer(Either::Second(Either::Second(answer))));
        }
        let rights = match self.rights(client) {
            Ok(rights) => self.arrive(client).map(|()| rights),
            Err(error) => Err(error),
        };
        if rights.is_err()
            && let Either::Second(Either::First(streams::Request::Listen { .. })) = request
        {
            // A wrong capability counts before the missing place for another client, and only a
            // signal shows it.
            call.try_notification()?;
        }
        let rights = rights?;
        match request {
            Either::First(request) => self.network(rights, request, call),
            Either::Second(Either::First(request)) => self.streams(request, call),
            // That was above.
            Either::Second(Either::Second(_)) => Err(Error::UnknownOperation),
        }
    }
}

/// Reads an address such as `10.0.2.2`. `None` if the name is something else.
fn address_in(name: &[u8]) -> Option<Ipv4Addr> {
    let name = name.strip_suffix(b".").unwrap_or(name);
    core::str::from_utf8(name).ok()?.parse().ok()
}

impl<N: FnMut() -> u64, C: RootCalls> Server for NetServer<N, C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        self.note_time();
        // Before the request, so that it does not find an address whose time is over.
        self.check_cable();
        let result = self.carry_out(request, call);
        self.go_on(call);
        result
    }

    fn signal(&mut self, bits: u64, context: &mut Context<'_, Request>) {
        self.clock.hear(bits);
        self.note_time();
        if bits & GONE != 0 {
            self.forget_ended(context);
        }
        self.go_on(context);
    }

    fn given_up(&mut self, client: ProgramNumber) {
        // The loop has answered already.
        if let Some(waiting) = self.take_waiting(client) {
            self.cancel(waiting.wish);
        }
    }
}

/// Panics at a packet of the protocol 0x88b5, which is kept free for experiments, with the name of
/// this program behind it. So a test of the whole system can see what `init` does then.
#[cfg(feature = "testing")]
#[expect(clippy::panic, reason = "the test asks for a crash")]
fn crash_if_asked(packet: &[u8]) {
    let is_asked = packet
        .get(12..)
        .is_some_and(|rest| rest.starts_with(b"\x88\xb5net crash"));
    if is_asked {
        panic!("a packet has asked for it");
    }
}
