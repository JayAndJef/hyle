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
use protocol::network_cards::MAX_PACKET;
use protocol::{Error, ProgramNumber};
use runtime::reserve::has_memory;
use smoltcp::iface::SocketHandle;
use smoltcp::socket::Socket;
use smoltcp::socket::tcp::{self, CongestionControl, SocketBuffer, State};

use crate::clock::SECOND;
use crate::sort::{
    HEADERS, Segment, Sent, Wish, confirming, fill, only_end, question, renumber, shorten,
    with_room,
};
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

/// How long nothing can come from a computer that has no room for the end before `net` asks it.
const ASK_END_TIME: u64 = 15 * SECOND;

/// The most bytes in one packet. The library sends so many again early, also if the other computer
/// takes fewer.
const MOST_BYTES: usize = 1_460;

/// How many equal confirmations say that a packet got lost (RFC 5681, 3.2).
const REPEATS: u8 = 3;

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
    /// The same as far as the library knows. It drops a packet from before the window with all that
    /// it says, also with news in its confirmation.
    known: Option<i32>,
    /// Whether it takes no more bytes at the moment.
    is_full: bool,
    /// The number up to which it takes bytes and the end. This one is already too far.
    edge: Option<i32>,
    /// How often its window must be doubled.
    scale: u8,
    /// How often it has said the same since the last news, although something is on its way.
    repeats: u8,
    /// Whether the library knows that this side has ended. It hears that only when there is room.
    is_closed: bool,
    /// The number of the end, if `net` has asked with it whether there is room.
    asked_end: Option<i32>,
    /// When it has asked.
    asked_at: u64,
    /// The first bytes that nobody has confirmed, if the other computer takes less than a full
    /// packet.
    kept: Option<Kept>,
    /// The headers of the last packet to the other computer.
    headers: [u8; HEADERS],
    /// How many bytes the last packet has said that this side takes.
    window: u16,
    /// The number of the first byte that no program has taken.
    first_unread: Option<i32>,
    /// The number up to which this side has confirmed everything, as far as it has said so.
    confirmed: Option<i32>,
    /// The number after the last byte that has come, also if others are missing before it.
    farthest: Option<i32>,
    /// The number after the last byte that the other computer has, as soon as it has named its end.
    last: Option<i32>,
}

/// Bytes that were sent and that can get lost.
struct Kept {
    /// The number of the first one.
    number: i32,
    /// Whether nothing comes after them.
    ends: bool,
    /// The bytes.
    bytes: Vec<u8>,
}

/// What a RST means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reset {
    /// The other computer breaks off.
    Real,
    /// It can be from somebody who has guessed. So the other computer shall say it once more.
    Doubtful {
        /// The number that this side expects.
        next: i32,
    },
    /// Nothing.
    Wrong,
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

    /// Returns whether a packet confirms less than an earlier one, but nothing impossible.
    fn is_old(&self, wish: &Wish) -> bool {
        let (Some(expects), Some(expected)) = (wish.expects, self.expected) else {
            return false;
        };
        let behind = usize::try_from(expected.wrapping_sub(expects)).unwrap_or(0);
        (1..=MAX_BYTES).contains(&behind)
    }

    /// Returns the number that this side expects next. `unread` bytes wait in the library.
    fn next(&self, unread: usize) -> Option<i32> {
        let unread = i32::try_from(unread).ok()?;
        let next = self.first_unread?.wrapping_add(unread);
        Some(next.wrapping_add(i32::from(self.others_end)))
    }

    /// Finds out what a RST means. Somebody who knows the addresses and ports needs only one packet
    /// for each window to guess a number inside of it. So only exactly the next number counts (RFC
    /// 5961, 3.2).
    fn check_reset(&self, wish: &Wish, unread: usize) -> Reset {
        if !matches!(self.stage, Stage::HalfOpen | Stage::Open) {
            // The library compares what a RST confirms, or both sides have ended already.
            return Reset::Real;
        }
        let (Some(next), Some(confirmed)) = (self.next(unread), self.confirmed) else {
            return Reset::Real;
        };
        let end = confirmed.wrapping_add(i32::from(self.window));
        if wish.number == next {
            Reset::Real
        } else if is_after(wish.number, next) && is_after(end, wish.number) {
            Reset::Doubtful { next }
        } else {
            Reset::Wrong
        }
    }

    /// Returns how many bytes the other computer takes from the first one on that it has not
    /// confirmed.
    fn room(&self) -> Option<usize> {
        let room = self.edge?.wrapping_sub(self.expected?);
        Some(usize::try_from(room).unwrap_or(0))
    }

    /// Returns whether a packet says only once more what is known, although something is on its way.
    /// It must have been noted. `next` is the number that this side expects.
    ///
    /// After three of these, the library sends a full packet again, whatever the other computer
    /// takes. So it does not hear of them if that is less.
    fn is_repeated(&self, wish: &Wish, old: (Option<i32>, Option<i32>), next: Option<i32>) -> bool {
        let is_plain = wish.count == 0 && !(wish.ends || wish.begins || wish.resets);
        let is_known = wish.expects == self.expected
            && self.known == self.expected
            && old == (self.expected, self.edge);
        let is_small = self
            .room()
            .is_some_and(|room| (1..MOST_BYTES).contains(&room));
        let waits = match (self.sent, self.expected) {
            (Some(sent), Some(expected)) => is_after(sent, expected),
            _ => false,
        };
        // Otherwise it wants an answer.
        let is_right = next.is_some_and(|next| !is_after(next, wish.number));
        self.stage == Stage::Open && is_plain && is_known && is_small && waits && is_right
    }

    /// Keeps a copy of bytes that are being sent, if they are the first ones on their way and the
    /// other computer takes less than a full packet.
    fn keep(&mut self, sent: &Sent, packet: &[u8]) {
        let is_small = self.room().is_some_and(|room| room < MOST_BYTES);
        if sent.bytes == 0 || !is_small || self.expected != Some(sent.number) {
            return;
        }
        self.kept = None;
        let start = packet.len().saturating_sub(sent.bytes);
        let mut bytes = Vec::new();
        // Without memory, they come again a second later.
        if has_memory(sent.bytes) && bytes.try_reserve_exact(sent.bytes).is_ok() {
            bytes.extend_from_slice(packet.get(start..).unwrap_or_default());
            self.kept = Some(Kept {
                number: sent.number,
                ends: usize::try_from(sent.count).is_ok_and(|count| count > sent.bytes),
                bytes,
            });
        }
    }

    /// Sends the first bytes again that nobody has confirmed.
    fn send_again(&self, stack: &mut Stack) {
        if let Some(kept) = &self.kept
            && Some(kept.number) == self.expected
        {
            self.send_by_hand(kept.number, kept.ends, &kept.bytes, stack);
        }
    }

    /// Sends a packet that does not come from the library.
    fn send_by_hand(&self, number: i32, ends: bool, bytes: &[u8], stack: &mut Stack) {
        let Some(confirms) = self.confirmed else {
            return;
        };
        let text = Segment {
            number,
            confirms,
            window: self.window,
            ends,
            bytes,
        };
        let length = HEADERS.saturating_add(bytes.len());
        stack.queue.push(length, |packet| {
            // The headers are from a packet of the library, so this works.
            let _ = fill(packet, &self.headers, &text);
        });
    }

    /// Lets the library send the end if there is room for it. The library would send it in any case,
    /// but it takes a number like a byte (RFC 9293, 3.4).
    ///
    /// If the other computer takes nothing at all, and nothing but the end is left, `net` asks with
    /// the end from time to time. Its message about new room can have got lost. Returns when that is
    /// due.
    fn close(&mut self, handle: SocketHandle, stack: &mut Stack, now: u64) -> Option<u64> {
        if !self.own_end || self.is_closed || self.stage != Stage::Open {
            return None;
        }
        let socket = stack.get::<tcp::Socket<'_>>(handle)?;
        let left = socket.send_queue();
        if self.room().is_none_or(|room| room > left) {
            socket.close();
            self.is_closed = true;
            return None;
        }
        if left > 0 {
            // The library sends these, and asks by itself.
            return None;
        }
        let since = self.heard.max(self.asked_at);
        let due = since.saturating_add(ASK_END_TIME);
        if now < due {
            return Some(due);
        }
        let number = self.expected?;
        self.asked_end = Some(number);
        self.asked_at = now;
        self.send_by_hand(number, true, &[], stack);
        Some(now.saturating_add(ASK_END_TIME))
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
                if wish.resets {
                    self.receive_reset(number, packet, wish, stack, now);
                    return;
                }
                let before = (connection.expected, connection.edge);
                let part = self.note(number, wish);
                if self.hear_repeat(number, &wish, before, stack, now) {
                    return;
                }
                self.hear_end(number, stack);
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
                let raised = self.raise(number, &wish, packet);
                let packet = match &raised {
                    None => packet,
                    Some((copy, length)) => copy.get(..*length).unwrap_or_default(),
                };
                let before = self.count_waiting(number, stack);
                // Room that comes and goes makes the library begin again with short times.
                if wish.is_full
                    && silent >= ASK_MORE_TIME
                    && let Some((copy, length)) = with_room(packet)
                    && let Some(copy) = copy.get(..length)
                {
                    stack.receive(copy, now);
                }
                stack.receive(packet, now);
                let left = self.count_waiting(number, stack);
                self.look_after(number, wish, stack, now);
                self.note_known(number, before.saturating_sub(left));
                return;
            }
            if self.listeners.iter().any(|one| one.port == own.port) {
                self.drop_socket(number, stack);
            }
        }
        if !wish.opens || !self.open_from_outside(packet, (own, other), wish, stack, now, draw) {
            // The library refuses it.
            stack.receive(packet, now);
        }
    }

    /// Returns how many bytes the library keeps because nobody has confirmed them.
    fn count_waiting(&self, number: u64, stack: &mut Stack) -> usize {
        let handle = self.all.get(&number).and_then(|one| one.socket);
        let socket = handle.and_then(|handle| stack.get::<tcp::Socket<'_>>(handle));
        socket.map_or(0, |socket| socket.send_queue())
    }

    /// Notes that the library has heard of so many more bytes that they have arrived.
    fn note_known(&mut self, number: u64, count: usize) {
        if let Some(connection) = self.all.get_mut(&number)
            && connection.stage == Stage::Open
        {
            let count = i32::try_from(count).unwrap_or(0);
            let known = connection.known.map(|known| known.wrapping_add(count));
            // The packet that opens a connection confirms no bytes.
            connection.known = known.or(connection.expected);
        }
    }

    /// Handles a RST for a connection that the library knows.
    fn receive_reset(
        &mut self,
        number: u64,
        packet: &[u8],
        wish: Wish,
        stack: &mut Stack,
        now: u64,
    ) {
        let Some(connection) = self.all.get(&number) else {
            return;
        };
        let handle = connection.socket;
        let socket = handle.and_then(|handle| stack.get::<tcp::Socket<'_>>(handle));
        let unread = socket.map_or(0, |socket| socket.recv_queue());
        match connection.check_reset(&wish, unread) {
            Reset::Real => {
                stack.receive(packet, now);
                self.look_after(number, wish, stack, now);
            }
            Reset::Doubtful { next } => {
                // The library answers this with a confirmation, at most once each second. If the
                // other computer has really broken off, it answers with the right number.
                let expected = connection.expected.or(connection.sent);
                if let Some((copy, length)) =
                    expected.and_then(|expected| question(packet, next, expected))
                {
                    stack.receive(copy.get(..length).unwrap_or_default(), now);
                }
            }
            Reset::Wrong => {}
        }
    }

    /// Counts a packet that says only once more what is known, and sends the first bytes again after
    /// the third one. Returns whether it was one. The library does not get it then.
    fn hear_repeat(
        &mut self,
        number: u64,
        wish: &Wish,
        before: (Option<i32>, Option<i32>),
        stack: &mut Stack,
        now: u64,
    ) -> bool {
        let Some(connection) = self.all.get_mut(&number) else {
            return false;
        };
        let handle = connection.socket;
        let socket = handle.and_then(|handle| stack.get::<tcp::Socket<'_>>(handle));
        let next = connection.next(socket.map_or(0, |socket| socket.recv_queue()));
        if !connection.is_repeated(wish, before, next) {
            if before != (connection.expected, connection.edge) {
                connection.repeats = 0;
            }
            return false;
        }
        connection.heard = now;
        connection.repeats = connection.repeats.saturating_add(1);
        if connection.repeats == REPEATS {
            connection.send_again(stack);
        }
        true
    }

    /// Tells the library of the end if the other computer has taken it from a question of `net`.
    /// Otherwise the library would not believe the confirmation.
    fn hear_end(&mut self, number: u64, stack: &mut Stack) {
        if let Some(connection) = self.all.get_mut(&number)
            && !connection.is_closed
            && let Some(end) = connection.asked_end
            && connection.expected == Some(end.wrapping_add(1))
            && let Some(handle) = connection.socket
            && let Some(socket) = stack.get::<tcp::Socket<'_>>(handle)
        {
            socket.close();
            connection.is_closed = true;
        }
    }

    /// Returns a copy of a packet that confirms as much as an earlier one, if it confirms less. The
    /// library would drop it with all its bytes, although packets can overtake each other (RFC 9293,
    /// 3.10.7.4).
    fn raise(&self, number: u64, wish: &Wish, packet: &[u8]) -> Option<([u8; MAX_PACKET], usize)> {
        let connection = self.all.get(&number)?;
        let expected = connection.expected?;
        // Without bytes it says nothing new, unless the library has missed something. Then it would
        // take the packet for a repeated one.
        let is_new = wish.count > 0 || wish.ends || connection.known != connection.expected;
        if !is_new || !connection.is_near(wish) || !connection.is_old(wish) {
            return None;
        }
        let window = connection.room()? >> connection.scale;
        confirming(packet, expected, u16::try_from(window).unwrap_or(u16::MAX))
    }

    /// Notes what the other computer expects, and where its bytes end. A number that was never sent
    /// is a mistake, or a stranger has guessed it. Returns what of the packet the library gets.
    fn note(&mut self, number: u64, mut wish: Wish) -> Part {
        let Some(connection) = self.all.get_mut(&number) else {
            return Part::Nothing;
        };
        // Before the first confirmation, only the answer that opens the connection counts.
        let is_answer = wish.begins && wish.expects == connection.sent;
        let is_real = is_answer || connection.is_near(&wish);
        if is_answer {
            connection.scale = wish.scale;
        }
        if connection.stage == Stage::Opening && (is_answer || wish.opens) {
            connection.first_unread = Some(wish.number.wrapping_add(1));
        }
        if is_real && connection.is_old(&wish) {
            // The rest of the packet can still be new.
            wish.expects = connection.expected;
        } else if is_real {
            // A byte that has asked for room can have found some.
            let question = i32::from(connection.is_full);
            let sent = connection.sent.map(|sent| sent.wrapping_add(question));
            connection.is_full = wish.is_full;
            if let (Some(expects), Some(sent)) = (wish.expects, sent)
                && !is_after(expects, sent)
                && connection
                    .expected
                    .is_none_or(|old| expects == old || is_after(expects, old))
            {
                let scale = if wish.begins { 0 } else { connection.scale };
                let window = i32::from(wish.window).wrapping_shl(scale.into());
                connection.expected = Some(expects);
                connection.edge = Some(expects.wrapping_add(window));
            }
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
        if let Some(headers) = packet.first_chunk() {
            connection.headers = *headers;
        }
        if sent.confirms.is_some() {
            connection.window = sent.window;
        }
        connection.keep(&sent, packet);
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
        wish: Wish,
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
            scale: wish.scale,
            first_unread: Some(wish.number.wrapping_add(1)),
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
            connection.asked_at = now;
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
        let ask = handle.and_then(|handle| connection.close(handle, stack, now));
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
                }) || connection.own_end && !connection.is_closed;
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
                    return Some(ask.map_or(due, |ask| ask.min(due)));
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
        if let Some(handle) = connection.socket {
            // The time is looked at after each request.
            connection.close(handle, stack, 0);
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

    /// Returns whether a connection has ended: in both directions, or because something has gone
    /// wrong.
    pub(crate) fn is_over(&self, number: u64) -> bool {
        let connection = self.all.get(&number);
        connection.is_none_or(|connection| !connection.counts())
    }

    /// Returns whether a `read` has something to answer.
    pub(crate) fn can_read(&self, number: u64, stack: &Stack) -> bool {
        let Some(connection) = self.all.get(&number) else {
            return true;
        };
        let handle = connection.socket;
        let socket = handle.and_then(|handle| stack.peek::<tcp::Socket<'_>>(handle));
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
        let before = socket.recv_queue();
        let mut rest = count;
        // They can be in two parts.
        for _ in 0..2 {
            let _ = socket.recv(|bytes| {
                let part = bytes.len().min(rest);
                rest = rest.saturating_sub(part);
                (part, ())
            });
        }
        let left = socket.recv_queue();
        let is_empty = left == 0;
        let taken = i32::try_from(before.saturating_sub(left)).unwrap_or(0);
        if let Some(connection) = self.all.get_mut(&number) {
            let first = connection.first_unread;
            connection.first_unread = first.map(|first| first.wrapping_add(taken));
        }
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
    pub(crate) fn room(&self, number: u64, stack: &Stack) -> Option<Result<usize, Error>> {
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
        let socket = handle.and_then(|handle| stack.peek::<tcp::Socket<'_>>(handle))?;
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
        known: None,
        is_full: false,
        edge: None,
        scale: 0,
        repeats: 0,
        is_closed: false,
        asked_end: None,
        asked_at: 0,
        kept: None,
        headers: [0; HEADERS],
        window: 0,
        first_unread: None,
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
