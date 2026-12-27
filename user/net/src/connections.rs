//! All connections and listeners: their limits, their time limits, and why each one has ended.
//!
//! The library carries out TCP. But once a connection has ended, it says neither why nor between
//! which addresses it was, and it knows only one time limit. So this module keeps all of that, and
//! looks at each connection before and after every packet.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::net::Ipv4Addr;
use core::num::NonZeroU16;

use protocol::network::{
    End, MAX_BYTES, MAX_CONNECTIONS, MAX_FROM_OUTSIDE, MAX_LISTENERS, MAX_OWN_CONNECTIONS,
    MAX_OWN_LISTENERS, MAX_PENDING, NO_NETWORK, REFUSED, RESET, TIMED_OUT,
};
use protocol::{Error, ProgramNumber};
use runtime::reserve::has_memory;
use smoltcp::iface::SocketHandle;
use smoltcp::socket::Socket;
use smoltcp::socket::tcp::{self, CongestionControl, SocketBuffer, State};

use crate::clock::SECOND;
use crate::sort::{Sent, Wish, only_end, renumber, shorten, with_room};
use crate::stack::{Stack, choose_port, listen_end_of};

/// How long `connect` waits.
const CONNECT_TIME: u64 = 30 * SECOND;

/// How long a connection from outside can be half open.
const HALF_OPEN_TIME: u64 = 5 * SECOND;

/// How long bytes or the end can wait for the other computer, if nothing comes from it.
const SILENCE_TIME: u64 = 60 * SECOND;

/// How long nothing can come from a computer that takes no more bytes before the library shall ask
/// it more often again. The library waits twice as long after each question, up to 60 seconds. The
/// answer would then come too late.
const ASK_MORE_TIME: u64 = 15 * SECOND;

/// How long a connection that nobody uses any more can go on.
const UNUSED_TIME: u64 = 60 * SECOND;

/// How long a connection counts as busy after its last packet.
const BUSY_TIME: u64 = 10 * SECOND;

/// How long the library keeps a connection that has ended, in case of late packets.
const LATE_TIME: u64 = 10 * SECOND;

/// How many bytes that nobody has read a program can have in connections that have ended, before
/// it gets no new ones. The page of the network does not name this limit. Without it, a program
/// could collect them without end.
const MAX_OWN_UNREAD: usize = MAX_OWN_CONNECTIONS * MAX_BYTES;

/// The same for all programs together.
const MAX_UNREAD: usize = MAX_CONNECTIONS * MAX_BYTES;

/// How far a connection is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// A program here has begun it, and the other computer has not answered yet.
    Opening,
    /// Somebody outside has begun it, and has not answered yet.
    HalfOpen,
    /// It works, at least in one direction.
    Open,
    /// Both sides have ended it, or something else has.
    Over {
        /// Since when.
        since: u64,
        /// Why, if it was not in the proper way.
        error: Option<Error>,
    },
}

/// A connection.
struct Connection {
    /// The program for which it counts.
    owner: ProgramNumber,
    /// Whether somebody outside has begun it.
    is_from_outside: bool,
    /// The listener, until somebody has accepted it.
    listener: Option<u64>,
    /// The own end.
    own: End,
    /// The other one.
    other: End,
    /// What the library knows about it, as long as it does.
    socket: Option<SocketHandle>,
    /// How far it is.
    stage: Stage,
    /// Whether it has ever been open.
    was_open: bool,
    /// Whether the other computer has said that nothing more comes.
    others_end: bool,
    /// Whether this side has said so.
    own_end: bool,
    /// Since when nobody uses it any more.
    unused_since: Option<u64>,
    /// What has arrived, but was not read before the connection ended.
    unread: VecDeque<u8>,
    /// When it has begun.
    begun: u64,
    /// When the last packet of the other computer has come.
    heard: u64,
    /// Since when something waits for the other computer to confirm it.
    waits_since: Option<u64>,
    /// The number after the last one that was sent.
    sent: Option<i32>,
    /// The number that the other computer expects, as far as it has said so.
    expected: Option<i32>,
    /// Whether it takes no more bytes at the moment.
    is_full: bool,
    /// The number up to which this side has confirmed everything, as far as it has said so.
    confirmed: Option<i32>,
    /// The number after the last byte that has come, also if others are missing before it.
    farthest: Option<i32>,
    /// The number after the last byte that the other computer has, as soon as it has named its end.
    last: Option<i32>,
}

/// What of a packet the library gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// Everything.
    All,
    /// Only the first bytes, and not the end.
    First(usize),
    /// Only the end, because all bytes before it are there already. Otherwise the library would drop
    /// the packet as an old one, and the end with it.
    End,
    /// Nothing.
    Nothing,
}

/// Returns whether one number of TCP comes after another. They begin again after the last one, so
/// the shorter way counts.
const fn is_after(one: i32, other: i32) -> bool {
    one.wrapping_sub(other) > 0
}

impl Connection {
    /// Returns whether it counts towards the limits.
    const fn counts(&self) -> bool {
        !matches!(self.stage, Stage::Over { .. })
    }

    /// Returns whether the numbers of a packet can be those of the other computer. Everybody can
    /// forge a packet, but does not know them. An old number is no lie.
    fn is_near(&self, wish: &Wish) -> bool {
        let is_near = |confirmed| {
            let distance = wish.number.wrapping_sub(confirmed).unsigned_abs();
            usize::try_from(distance).is_ok_and(|distance| distance <= MAX_BYTES)
        };
        self.confirmed.is_some_and(is_near)
    }

    /// Finds out how much of a packet lies before the end that the other computer has named, and
    /// notes this end when it comes. The library also takes bytes behind the end, and confirms them.
    fn check_end(&mut self, wish: &Wish) -> Part {
        if wish.begins || wish.resets {
            return Part::All;
        }
        let end = wish.end();
        if let Some(last) = self.last {
            if wish.ends && end == last && wish.count > 0 && self.confirmed == Some(last) {
                return Part::End;
            }
            let is_empty = wish.count == 0 && !wish.ends;
            if is_empty || end == last || (is_after(last, end) && !wish.ends) {
                return Part::All;
            }
            let before = last.wrapping_sub(wish.number).clamp(0, wish.count);
            return Part::First(usize::try_from(before).unwrap_or(0));
        }
        if wish.ends
            && self
                .farthest
                .is_some_and(|farthest| is_after(farthest, end))
        {
            // Bytes have come already from behind this end, so one of both is a lie.
            return Part::Nothing;
        }
        let is_new = self
            .confirmed
            .is_some_and(|confirmed| !is_after(confirmed, end));
        if is_new && self.is_near(wish) && wish.expects.is_some() && wish.expects == self.expected {
            // A packet without bytes says nothing: its number can lie behind an end that got lost.
            if wish.count > 0 && self.farthest.is_none_or(|old| is_after(end, old)) {
                self.farthest = Some(end);
            }
            if wish.ends {
                self.last = Some(end);
            }
        }
        Part::All
    }
}

/// A port at which a program listens.
struct Listener {
    /// Its number.
    number: u64,
    /// The program.
    owner: ProgramNumber,
    /// The port.
    port: NonZeroU16,
    /// The connections that nobody has accepted yet, the oldest one first. Those that are only half
    /// open are not here.
    pending: VecDeque<u64>,
}

/// A limit for connections.
#[derive(Clone, Copy, Debug)]
enum Limit {
    /// Those that wait for this listener.
    Listener(u64),
    /// Those of this program.
    Owner(ProgramNumber),
    /// Those from outside.
    Outside,
    /// All.
    All,
}

impl Limit {
    /// Returns whether a connection counts towards it.
    fn concerns(self, connection: &Connection) -> bool {
        match self {
            // Also one that has ended, because it takes a place there until somebody accepts it.
            Self::Listener(number) => connection.listener == Some(number),
            Self::Owner(owner) => connection.counts() && connection.owner == owner,
            Self::Outside => connection.counts() && connection.is_from_outside,
            Self::All => connection.counts(),
        }
    }

    /// Returns how many there can be.
    const fn most(self) -> usize {
        match self {
            Self::Listener(_) => MAX_PENDING,
            Self::Owner(_) => MAX_OWN_CONNECTIONS,
            Self::Outside => MAX_FROM_OUTSIDE,
            Self::All => MAX_CONNECTIONS,
        }
    }
}

/// How the library shall end a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leave {
    /// It keeps what it knows for a while, in case of late packets.
    Keep,
    /// It tells the other computer.
    Tell,
    /// It forgets everything at once.
    Forget,
}

/// The half-open connections that must go before there is room for a new one: at most one for each
/// [`Limit`].
type Victims = [Option<u64>; 4];

/// All connections and listeners. They get their numbers from one counter, so no two are equal.
pub(crate) struct Connections {
    /// The connections by their numbers, so the oldest one is first.
    all: BTreeMap<u64, Connection>,
    /// The listeners. It has its memory from the start.
    listeners: Vec<Listener>,
    /// Sockets whose unread bytes had no room elsewhere. It has its memory from the start.
    full: Vec<(u64, Socket<'static>)>,
    /// The last number that was given out.
    last: u64,
}

impl Connections {
    /// Has none.
    ///
    /// # Errors
    /// [`Error::OutOfMemory`].
    pub(crate) fn new() -> Result<Self, Error> {
        let mut listeners = Vec::new();
        let mut full = Vec::new();
        listeners
            .try_reserve_exact(MAX_LISTENERS)
            .and_then(|()| full.try_reserve_exact(MAX_CONNECTIONS))
            .map_err(|_| Error::OutOfMemory)?;
        Ok(Self {
            all: BTreeMap::new(),
            listeners,
            full,
            last: 0,
        })
    }

    /// Returns a number that nobody has had.
    const fn next_number(&mut self) -> u64 {
        self.last = self.last.saturating_add(1);
        self.last
    }

    // Making room.

    /// Returns how many bytes of a connection that has ended nobody has read yet.
    fn count_unread(&self, number: u64, connection: &Connection) -> usize {
        let mut full = self.full.iter();
        match full.find(|(other, _)| *other == number) {
            Some((_, Socket::Tcp(socket))) => socket.recv_queue(),
            _ => connection.unread.len(),
        }
    }

    /// Finds out whether there is room for one more connection, and which half-open ones have to go
    /// for it. Nothing changes yet.
    fn plan(&self, limits: &[Limit], owner: ProgramNumber) -> Option<Victims> {
        let mut own = 0_usize;
        let mut together = 0_usize;
        for (number, connection) in &self.all {
            let count = self.count_unread(*number, connection);
            together = together.saturating_add(count);
            if connection.owner == owner {
                own = own.saturating_add(count);
            }
        }
        if own >= MAX_OWN_UNREAD || together >= MAX_UNREAD {
            return None;
        }
        let mut victims = Victims::default();
        for (index, limit) in limits.iter().enumerate() {
            let mut count = 0_usize;
            let mut oldest = None;
            for (number, connection) in &self.all {
                if !limit.concerns(connection) || victims.contains(&Some(*number)) {
                    continue;
                }
                count = count.saturating_add(1);
                if connection.stage == Stage::HalfOpen {
                    oldest = oldest.or(Some(*number));
                }
            }
            if count >= limit.most() {
                *victims.get_mut(index)? = Some(oldest?);
            }
        }
        Some(victims)
    }

    /// Makes a socket with its buffers, and room for it. Returns its handle.
    fn make_socket(&mut self, victims: Victims, stack: &mut Stack) -> Option<SocketHandle> {
        for victim in victims.into_iter().flatten() {
            self.forget(victim, stack);
        }
        let with_socket = self.all.values().filter(|one| one.socket.is_some());
        if with_socket.count() >= MAX_CONNECTIONS {
            let mut over = self.all.iter().filter_map(|(number, connection)| {
                connection.socket?;
                match connection.stage {
                    Stage::Over { since, .. } => Some((since, *number)),
                    _ => None,
                }
            });
            let first = over.next()?;
            let (_, oldest) = over.fold(first, Ord::min);
            self.drop_socket(oldest, stack);
        }
        let mut socket = tcp::Socket::new(make_buffer()?, make_buffer()?);
        socket.set_congestion_control(CongestionControl::Reno);
        // `net` handles many packets at once and then sends one confirmation for all, so waiting
        // for more would only need alarms.
        socket.set_ack_delay(None);
        Some(stack.add(socket))
    }

    // Beginning.

    /// Begins to connect to another computer, with these random numbers. Returns the number of the
    /// connection.
    ///
    /// # Errors
    /// - [`Error::LimitReached`] if there are too many, or if there is no memory.
    /// - [`Error::Gone`] if `draw` returns nothing.
    pub(crate) fn connect(
        &mut self,
        owner: ProgramNumber,
        other: End,
        stack: &mut Stack,
        now: u64,
        draw: impl FnOnce() -> Option<[u64; 4]>,
    ) -> Result<u64, Error> {
        let victims = self.plan(&[Limit::Owner(owner), Limit::All], owner);
        let victims = victims.ok_or(Error::LimitReached)?;
        let place = stack.place().ok_or(NO_NETWORK)?;
        let [seed, random @ ..] = draw().ok_or(Error::Gone)?;
        let port = choose_port(&random, |port| {
            let is_listener = self.listeners.iter().any(|one| one.port == port);
            is_listener || self.all.values().any(|one| one.own.port == port)
        });
        let own = End {
            address: place.own.get(),
            port: port.ok_or(Error::LimitReached)?,
        };
        let socket = self.make_socket(victims, stack);
        let socket = socket.ok_or(Error::LimitReached)?;
        if !stack.connect(socket, (own, other), seed, now) {
            stack.remove(socket);
            return Err(Error::LimitReached);
        }
        let number = self.next_number();
        let connection = begin(owner, (own, other), socket, now);
        self.all.insert(number, connection);
        Ok(number)
    }

    /// Returns whether the limits allow one more connection from here.
    pub(crate) fn has_room(&self, owner: ProgramNumber) -> bool {
        self.plan(&[Limit::Owner(owner), Limit::All], owner)
            .is_some()
    }

    /// Handles a packet of TCP that is for this computer.
    pub(crate) fn receive(
        &mut self,
        packet: &[u8],
        (own, other): (End, End),
        wish: Wish,
        stack: &mut Stack,
        now: u64,
        draw: impl FnOnce() -> Option<[u64; 4]>,
    ) {
        let mut all = self.all.iter();
        let is_it = |connection: &Connection| {
            connection.socket.is_some() && connection.own == own && connection.other == other
        };
        let known = all.find(|(_, connection)| is_it(connection));
        if let Some((number, connection)) = known {
            let number = *number;
            // The other computer can use its port again as soon as both sides have ended the old
            // connection.
            if !(wish.opens && !connection.counts()) {
                let silent = now.saturating_sub(connection.heard);
                let part = self.note(number, wish);
                let copy = match part {
                    Part::All => None,
                    Part::First(count) => shorten(packet, count),
                    Part::End => only_end(packet, wish.end()),
                    Part::Nothing => return,
                };
                let packet = match &copy {
                    None if part == Part::All => packet,
                    None => return,
                    Some((copy, length)) => copy.get(..*length).unwrap_or_default(),
                };
                // Room that comes and goes makes the library begin again with short times.
                if wish.is_full
                    && silent >= ASK_MORE_TIME
                    && let Some((copy, length)) = with_room(packet)
                    && let Some(copy) = copy.get(..length)
                {
                    stack.receive(copy, now);
                }
                stack.receive(packet, now);
                self.look_after(number, wish, stack, now);
                return;
            }
            if self.listeners.iter().any(|one| one.port == own.port) {
                self.drop_socket(number, stack);
            }
        }
        if !wish.opens || !self.open_from_outside(packet, (own, other), stack, now, draw) {
            // The library refuses it.
            stack.receive(packet, now);
        }
    }

    /// Notes what the other computer expects, and where its bytes end. A number that was never sent
    /// is a mistake, or a stranger has guessed it. Returns what of the packet the library gets.
    fn note(&mut self, number: u64, wish: Wish) -> Part {
        let Some(connection) = self.all.get_mut(&number) else {
            return Part::Nothing;
        };
        // Before the first confirmation, only the answer that opens the connection counts.
        let is_answer = wish.begins && wish.expects == connection.sent;
        let is_real = is_answer || connection.is_near(&wish);
        if is_real {
            connection.is_full = wish.is_full;
        }
        if is_real
            && let (Some(expects), Some(sent)) = (wish.expects, connection.sent)
            && !is_after(expects, sent)
            && connection.expected.is_none_or(|old| is_after(expects, old))
        {
            connection.expected = Some(expects);
        }
        connection.check_end(&wish)
    }

    /// Corrects a packet right before the driver gets it.
    ///
    /// After a loss, the library goes back to the first byte that nobody has confirmed, and gives
    /// all packets the number from there. A packet without bytes then has a number that the other
    /// computer can have confirmed long ago. It drops such a packet, and what that one confirms
    /// with it. If both computers do this at once, their connection stands still for ever. So a
    /// packet without bytes gets the number that the other one expects.
    pub(crate) fn correct(&mut self, packet: &mut [u8]) {
        let Some(sent) = Sent::read(packet).filter(|sent| !sent.refuses) else {
            return;
        };
        let connection = self.all.values_mut().find(|connection| {
            let other = (connection.other.address, connection.other.port.get());
            connection.socket.is_some()
                && connection.own.port.get() == sent.port
                && other == sent.other
        });
        let Some(connection) = connection else {
            return;
        };
        if let Some(confirms) = sent.confirms
            && connection
                .confirmed
                .is_none_or(|old| is_after(confirms, old))
        {
            connection.confirmed = Some(confirms);
        }
        let end = sent.number.wrapping_add(sent.count);
        // A byte that only asks whether there is room does not count as sent.
        let is_question = connection.is_full && sent.bytes == 1;
        if !is_question && connection.sent.is_none_or(|old| is_after(end, old)) {
            connection.sent = Some(end);
        }
        if let Some(expected) = connection.expected.filter(|_| sent.count == 0)
            && is_after(expected, sent.number)
        {
            renumber(packet, expected);
        }
    }

    /// Begins a connection that somebody outside wants, if a program listens there and all limits
    /// allow it. Returns whether that is so.
    fn open_from_outside(
        &mut self,
        packet: &[u8],
        (own, other): (End, End),
        stack: &mut Stack,
        now: u64,
        draw: impl FnOnce() -> Option<[u64; 4]>,
    ) -> bool {
        let Some(listener) = self.listeners.iter().find(|one| one.port == own.port) else {
            return false;
        };
        let (listener, owner) = (listener.number, listener.owner);
        let limits = [
            Limit::Listener(listener),
            Limit::Owner(owner),
            Limit::Outside,
            Limit::All,
        ];
        let Some(victims) = self.plan(&limits, owner) else {
            return false;
        };
        let Some([seed, ..]) = draw() else {
            return false;
        };
        let Some(handle) = self.make_socket(victims, stack) else {
            return false;
        };
        let socket = stack.get::<tcp::Socket<'_>>(handle);
        let listens = socket.is_some_and(|socket| socket.listen(listen_end_of(own)).is_ok());
        if listens {
            stack.receive_fresh(packet, seed, now);
        }
        let socket = stack.get::<tcp::Socket<'_>>(handle);
        if socket.is_none_or(|socket| socket.state() != State::SynReceived) {
            // The library did not like the packet after all.
            stack.remove(handle);
            return listens;
        }
        let number = self.next_number();
        let connection = Connection {
            is_from_outside: true,
            listener: Some(listener),
            stage: Stage::HalfOpen,
            ..begin(owner, (own, other), handle, now)
        };
        self.all.insert(number, connection);
        true
    }

    // What packets and time change.

    /// Finds out what a packet has changed.
    fn look_after(&mut self, number: u64, wish: Wish, stack: &mut Stack, now: u64) {
        let Some(connection) = self.all.get_mut(&number) else {
            return;
        };
        connection.heard = now;
        let handle = connection.socket;
        let Some(socket) = handle.and_then(|handle| stack.get::<tcp::Socket<'_>>(handle)) else {
            return;
        };
        let state = socket.state();
        let unread = socket.recv_queue();
        match (connection.stage, state) {
            (Stage::Over { .. }, _)
            | (Stage::Opening, State::SynSent | State::SynReceived)
            | (Stage::HalfOpen, State::SynReceived) => return,
            // After a reset, the library goes back to listening if both sides have begun at once.
            (Stage::Opening, State::Closed | State::Listen) => {
                self.end(number, Some(REFUSED), Leave::Forget, stack, now);
                return;
            }
            (Stage::HalfOpen, State::Closed | State::Listen) => {
                self.forget(number, stack);
                return;
            }
            (Stage::Opening | Stage::HalfOpen | Stage::Open, _) => {}
        }
        if connection.stage == Stage::HalfOpen {
            let mut listeners = self.listeners.iter_mut();
            let listener = listeners.find(|one| Some(one.number) == connection.listener);
            if let Some(listener) = listener {
                // It has room for all that the limit allows.
                listener.pending.push_back(number);
            }
        }
        connection.stage = Stage::Open;
        connection.was_open = true;
        connection.others_end |= matches!(
            state,
            State::CloseWait | State::Closing | State::LastAck | State::TimeWait
        );
        if connection.others_end {
            connection.last = connection.last.or(Some(wish.end()));
        }
        match state {
            State::Closed => {
                let error = wish.resets.then_some(RESET);
                self.end(number, error, Leave::Forget, stack, now);
            }
            // Nobody will read this.
            _ if connection.unused_since.is_some() && unread > 0 => {
                self.end(number, None, Leave::Tell, stack, now);
            }
            State::TimeWait => self.end(number, None, Leave::Keep, stack, now),
            _ => {}
        }
    }

    /// Ends what has taken too long. Returns when something is due next.
    pub(crate) fn act(&mut self, stack: &mut Stack, now: u64) -> Option<u64> {
        let mut due: Option<u64> = None;
        let mut next = self.all.keys().next().copied();
        while let Some(number) = next {
            if let Some(time) = self.look_at_time(number, stack, now) {
                due = Some(due.map_or(time, |due| due.min(time)));
            }
            let mut rest = self.all.range(number.saturating_add(1)..);
            next = rest.next().map(|(number, _)| *number);
        }
        due
    }

    /// Lets all limits begin again.
    pub(crate) fn begin_again(&mut self, now: u64) {
        for connection in self.all.values_mut() {
            connection.begun = now;
            connection.heard = now;
            for since in [&mut connection.waits_since, &mut connection.unused_since] {
                *since = since.and(Some(now));
            }
            if let Stage::Over { since, .. } = &mut connection.stage {
                *since = now;
            }
        }
    }

    /// Returns the other computers to which something goes at the moment, or soon.
    pub(crate) fn wanted(&self, now: u64) -> impl Iterator<Item = Ipv4Addr> {
        let is_busy = move |connection: &&Connection| {
            let is_opening = connection.stage != Stage::Open;
            let was_heard = now.saturating_sub(connection.heard) < BUSY_TIME;
            connection.counts() && (is_opening || was_heard || connection.waits_since.is_some())
        };
        let busy = self.all.values().filter(is_busy);
        busy.map(|connection| connection.other.address)
    }

    /// Does the same with one connection.
    fn look_at_time(&mut self, number: u64, stack: &mut Stack, now: u64) -> Option<u64> {
        let connection = self.all.get_mut(&number)?;
        let handle = connection.socket;
        let socket = handle.and_then(|handle| stack.get::<tcp::Socket<'_>>(handle));
        match connection.stage {
            Stage::Opening => {
                let due = connection.begun.saturating_add(CONNECT_TIME);
                if now < due {
                    return Some(due);
                }
                self.end(number, Some(TIMED_OUT), Leave::Forget, stack, now);
                None
            }
            Stage::HalfOpen => {
                let due = connection.begun.saturating_add(HALF_OPEN_TIME);
                if now < due {
                    return Some(due);
                }
                self.forget(number, stack);
                None
            }
            Stage::Open => {
                let waits = socket.is_some_and(|socket| {
                    let state = socket.state();
                    let ends = matches!(state, State::FinWait1 | State::Closing | State::LastAck);
                    ends || socket.send_queue() > 0
                });
                let since = connection.waits_since.filter(|_| waits);
                connection.waits_since = waits.then(|| since.unwrap_or(now));
                let silent = connection.waits_since.map(|since| {
                    let since = since.max(connection.heard);
                    (since.saturating_add(SILENCE_TIME), Some(TIMED_OUT))
                });
                let unused = connection
                    .unused_since
                    .map(|since| (since.saturating_add(UNUSED_TIME), None));
                let (due, error) = [silent, unused]
                    .into_iter()
                    .flatten()
                    .min_by_key(|one| one.0)?;
                if now < due {
                    return Some(due);
                }
                self.end(number, error, Leave::Tell, stack, now);
                self.look_at_time(number, stack, now)
            }
            Stage::Over { since, .. } => {
                // After the last word, the library forgets both addresses.
                let is_done = socket.is_none_or(|socket| socket.remote_endpoint().is_none());
                let due = since.saturating_add(LATE_TIME);
                if !is_done && now < due {
                    return Some(due);
                }
                self.drop_socket(number, stack);
                None
            }
        }
    }

    /// Ends a connection, and keeps what has arrived if somebody can still read it.
    fn end(
        &mut self,
        number: u64,
        error: Option<Error>,
        leave: Leave,
        stack: &mut Stack,
        now: u64,
    ) {
        let Some(connection) = self.all.get_mut(&number) else {
            return;
        };
        connection.stage = Stage::Over { since: now, error };
        connection.waits_since = None;
        let is_unused = connection.unused_since.is_some();
        let Some(handle) = connection.socket else {
            return;
        };
        let mut leave = leave;
        if let Some(socket) = stack.get::<tcp::Socket<'_>>(handle) {
            if leave == Leave::Tell {
                socket.abort();
            }
            let count = socket.recv_queue();
            if !is_unused && count > 0 {
                let unread = &mut connection.unread;
                if unread.try_reserve_exact(count).is_ok() {
                    // What has arrived can be in two parts.
                    for _ in 0..2 {
                        let _ = socket.recv(|bytes| {
                            unread.extend(&*bytes);
                            (bytes.len(), ())
                        });
                    }
                } else if self.full.len() < self.full.capacity() {
                    // Without memory for a copy, the socket itself stays, but not in the library.
                    connection.socket = None;
                    if let Some(socket) = stack.remove(handle) {
                        self.full.push((number, socket));
                    }
                    return;
                } else {
                    leave = Leave::Forget;
                }
            }
        }
        if leave == Leave::Forget {
            self.drop_socket(number, stack);
        }
    }

    /// Takes the socket of a connection away. If nobody uses the connection either, it is gone.
    fn drop_socket(&mut self, number: u64, stack: &mut Stack) {
        let Some(connection) = self.all.get_mut(&number) else {
            return;
        };
        if let Some(handle) = connection.socket.take() {
            stack.remove(handle);
        }
        if connection.unused_since.is_some() {
            self.remove(number);
        }
    }

    /// Forgets a connection without telling anybody.
    pub(crate) fn forget(&mut self, number: u64, stack: &mut Stack) {
        if let Some(handle) = self.all.get(&number).and_then(|one| one.socket) {
            stack.remove(handle);
        }
        self.remove(number);
    }

    /// Takes a connection out of all lists.
    fn remove(&mut self, number: u64) {
        self.all.remove(&number);
        self.full.retain(|(other, _)| *other != number);
        for listener in &mut self.listeners {
            listener.pending.retain(|other| *other != number);
        }
    }

    /// Ends all connections, because there is no network any more.
    pub(crate) fn lose_network(&mut self, stack: &mut Stack, now: u64) {
        let mut next = self.all.keys().next().copied();
        while let Some(number) = next {
            match self.all.get(&number).map(|one| one.stage) {
                Some(Stage::HalfOpen) => self.forget(number, stack),
                Some(Stage::Over { .. }) => self.drop_socket(number, stack),
                _ => {
                    self.end(number, Some(NO_NETWORK), Leave::Forget, stack, now);
                }
            }
            let mut rest = self.all.range(number.saturating_add(1)..);
            next = rest.next().map(|(number, _)| *number);
        }
    }

    // What programs ask.

    /// Returns how `connect` has gone, or `None` if that is not known yet.
    pub(crate) fn opened(&self, number: u64) -> Option<Result<(), Error>> {
        let Some(connection) = self.all.get(&number) else {
            return Some(Err(Error::Gone));
        };
        match connection.stage {
            _ if connection.was_open => Some(Ok(())),
            Stage::Over { error, .. } => Some(Err(error.unwrap_or(REFUSED))),
            _ => None,
        }
    }

    /// Returns both ends of a connection: the own one, and the other.
    pub(crate) fn ends(&self, number: u64) -> Option<(End, End)> {
        let connection = self.all.get(&number)?;
        Some((connection.own, connection.other))
    }

    /// Says that nothing more will be sent.
    pub(crate) fn finish(&mut self, number: u64, stack: &mut Stack) {
        let Some(connection) = self.all.get_mut(&number) else {
            return;
        };
        connection.own_end = true;
        if connection.stage == Stage::Open
            && let Some(handle) = connection.socket
            && let Some(socket) = stack.get::<tcp::Socket<'_>>(handle)
        {
            socket.close();
        }
    }

    /// Nobody uses this connection any more. It still sends what it has taken, and then ends. But if
    /// somebody has not read all, it breaks off.
    pub(crate) fn release(&mut self, number: u64, stack: &mut Stack, now: u64) {
        let Some(connection) = self.all.get_mut(&number) else {
            return;
        };
        connection.unused_since = Some(now);
        connection.unread = VecDeque::new();
        let handle = connection.socket;
        let Some(socket) = handle.and_then(|handle| stack.get::<tcp::Socket<'_>>(handle)) else {
            self.remove(number);
            return;
        };
        if connection.stage != Stage::Open {
            return;
        }
        if socket.recv_queue() > 0 {
            self.end(number, None, Leave::Tell, stack, now);
        } else {
            self.finish(number, stack);
        }
    }

    /// Returns whether a `read` has something to answer.
    pub(crate) fn can_read(&self, number: u64, stack: &mut Stack) -> bool {
        let Some(connection) = self.all.get(&number) else {
            return true;
        };
        let handle = connection.socket;
        let socket = handle.and_then(|handle| stack.get::<tcp::Socket<'_>>(handle));
        connection.others_end
            || !connection.counts()
            || socket.is_none_or(|socket| socket.recv_queue() > 0)
    }

    /// Copies the next bytes to the start of `bytes`, and returns how many there are. They stay
    /// until [`take`](Self::take). 0 means the end.
    ///
    /// # Errors
    /// Why the connection has ended, if all that had arrived before was read.
    pub(crate) fn peek(
        &mut self,
        number: u64,
        bytes: &mut [u8],
        stack: &mut Stack,
    ) -> Result<usize, Error> {
        let connection = self.all.get(&number).ok_or(Error::NotFound)?;
        let mut count = 0_usize;
        for (place, byte) in bytes.iter_mut().zip(&connection.unread) {
            *place = *byte;
            count = count.saturating_add(1);
        }
        if count == 0
            && let Some(socket) = self.socket(number, stack)
        {
            count = socket.peek_slice(bytes).unwrap_or(0);
        }
        let connection = self.all.get(&number).ok_or(Error::NotFound)?;
        match connection.stage {
            Stage::Over {
                error: Some(error), ..
            } if count == 0 && !connection.others_end => Err(error),
            _ => Ok(count),
        }
    }

    /// Takes the bytes away that a program has read.
    pub(crate) fn take(&mut self, number: u64, count: usize, stack: &mut Stack) {
        let Some(connection) = self.all.get_mut(&number) else {
            return;
        };
        if !connection.unread.is_empty() {
            let count = count.min(connection.unread.len());
            connection.unread.drain(..count);
            let left = connection.unread.len();
            if left == 0 {
                connection.unread = VecDeque::new();
            } else if connection.unread.capacity() / 4 >= left && has_memory(left) {
                // Only what is still there counts towards the limit, so only that takes memory.
                connection.unread.shrink_to_fit();
            }
            return;
        }
        let Some(socket) = self.socket(number, stack) else {
            return;
        };
        let mut rest = count;
        // They can be in two parts.
        for _ in 0..2 {
            let _ = socket.recv(|bytes| {
                let part = bytes.len().min(rest);
                rest = rest.saturating_sub(part);
                (part, ())
            });
        }
        let is_empty = socket.recv_queue() == 0;
        if is_empty {
            self.full.retain(|(other, _)| *other != number);
        }
    }

    /// Returns the socket in which bytes can be that nobody has read.
    fn socket<'a>(
        &'a mut self,
        number: u64,
        stack: &'a mut Stack,
    ) -> Option<&'a mut tcp::Socket<'static>> {
        let mut full = self.full.iter_mut();
        if let Some((_, Socket::Tcp(socket))) = full.find(|(other, _)| *other == number) {
            return Some(socket);
        }
        let handle = self.all.get(&number)?.socket?;
        stack.get(handle)
    }

    /// Returns how many bytes a `write` can hand over now, or `None` if it must wait.
    ///
    /// # Errors
    /// - [`Error::NotAllowed`] after [`finish`](Self::finish).
    /// - Why the connection has ended.
    pub(crate) fn room(&self, number: u64, stack: &mut Stack) -> Option<Result<usize, Error>> {
        let Some(connection) = self.all.get(&number) else {
            return Some(Err(Error::NotFound));
        };
        if connection.own_end {
            return Some(Err(Error::NotAllowed));
        }
        if let Stage::Over { error, .. } = connection.stage {
            return Some(Err(error.unwrap_or(RESET)));
        }
        let handle = connection.socket;
        let socket = handle.and_then(|handle| stack.get::<tcp::Socket<'_>>(handle))?;
        let room = socket.send_capacity().saturating_sub(socket.send_queue());
        (socket.may_send() && room > 0).then_some(Ok(room))
    }

    /// Takes bytes to send. There are at most as many as [`room`](Self::room) has said.
    pub(crate) fn send(&mut self, number: u64, bytes: &[u8], stack: &mut Stack) {
        let handle = self.all.get(&number).and_then(|one| one.socket);
        if let Some(socket) = handle.and_then(|handle| stack.get::<tcp::Socket<'_>>(handle)) {
            let _ = socket.send_slice(bytes);
        }
    }

    // Listeners.

    /// Lets others connect to a port. Returns the number of the listener.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::AlreadyExists`] if somebody listens there.
    /// - [`Error::LimitReached`].
    pub(crate) fn listen(&mut self, owner: ProgramNumber, port: NonZeroU16) -> Result<u64, Error> {
        if self.listeners.iter().any(|one| one.port == port) {
            return Err(Error::AlreadyExists);
        }
        let own = self.listeners.iter().filter(|one| one.owner == owner);
        if own.count() >= MAX_OWN_LISTENERS || self.listeners.len() >= MAX_LISTENERS {
            return Err(Error::LimitReached);
        }
        let mut pending = VecDeque::new();
        pending
            .try_reserve_exact(MAX_PENDING)
            .map_err(|_| Error::LimitReached)?;
        let number = self.next_number();
        self.listeners.push(Listener {
            number,
            owner,
            port,
            pending,
        });
        Ok(number)
    }

    /// Returns whether a program has this listener.
    pub(crate) fn has_listener(&self, owner: ProgramNumber, number: u64) -> bool {
        let mut listeners = self.listeners.iter();
        listeners.any(|one| one.number == number && one.owner == owner)
    }

    /// Returns the oldest connection that nobody has accepted, and the other end of it.
    pub(crate) fn first_pending(&self, listener: u64) -> Option<(u64, End)> {
        let mut listeners = self.listeners.iter();
        let listener = listeners.find(|one| one.number == listener)?;
        let number = *listener.pending.front()?;
        Some((number, self.all.get(&number)?.other))
    }

    /// Notes that somebody has accepted a connection.
    pub(crate) fn accept(&mut self, number: u64) {
        for listener in &mut self.listeners {
            listener.pending.retain(|other| *other != number);
        }
        if let Some(connection) = self.all.get_mut(&number) {
            connection.listener = None;
        }
    }

    /// Ends a listener, and breaks off all that nobody has accepted.
    ///
    /// # Errors
    /// [`Error::NotFound`] if the program has no such listener.
    pub(crate) fn stop_listening(
        &mut self,
        owner: ProgramNumber,
        number: u64,
        stack: &mut Stack,
        now: u64,
    ) -> Result<(), Error> {
        if !self.has_listener(owner, number) {
            return Err(Error::NotFound);
        }
        self.listeners.retain(|one| one.number != number);
        let mut next = self.all.keys().next().copied();
        while let Some(connection) = next {
            self.break_off_if_waiting(connection, number, stack, now);
            let mut rest = self.all.range(connection.saturating_add(1)..);
            next = rest.next().map(|(number, _)| *number);
        }
        Ok(())
    }

    /// Breaks a connection off if it waits for this listener.
    fn break_off_if_waiting(&mut self, number: u64, listener: u64, stack: &mut Stack, now: u64) {
        let Some(connection) = self.all.get_mut(&number) else {
            return;
        };
        if connection.listener != Some(listener) {
            return;
        }
        connection.unused_since = Some(now);
        connection.unread = VecDeque::new();
        if connection.counts() {
            self.end(number, None, Leave::Tell, stack, now);
        } else if connection.socket.is_none() {
            self.remove(number);
        }
    }

    /// Ends all listeners of a program that has ended.
    pub(crate) fn forget_program(&mut self, owner: ProgramNumber, stack: &mut Stack, now: u64) {
        while let Some(listener) = self.listeners.iter().find(|one| one.owner == owner) {
            let number = listener.number;
            // It is there, so this works.
            let _ = self.stop_listening(owner, number, stack, now);
        }
    }
}

/// Returns a connection that this computer begins.
fn begin(
    owner: ProgramNumber,
    (own, other): (End, End),
    socket: SocketHandle,
    now: u64,
) -> Connection {
    Connection {
        owner,
        is_from_outside: false,
        listener: None,
        own,
        other,
        socket: Some(socket),
        stage: Stage::Opening,
        was_open: false,
        others_end: false,
        own_end: false,
        unused_since: None,
        unread: VecDeque::new(),
        begun: now,
        heard: now,
        waits_since: None,
        sent: None,
        expected: None,
        is_full: false,
        confirmed: None,
        farthest: None,
        last: None,
    }
}

/// Returns memory for one direction of a connection.
fn make_buffer() -> Option<SocketBuffer<'static>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(MAX_BYTES).ok()?;
    bytes.resize(MAX_BYTES, 0);
    Some(SocketBuffer::new(bytes))
}
