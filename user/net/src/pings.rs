//! Measuring how long the answer of another computer takes.

use alloc::vec;
use alloc::vec::Vec;

use core::net::Ipv4Addr;

use protocol::Error;
use protocol::network::{Host, MAX_PINGS, NO_NETWORK, TIMED_OUT};
use runtime::reserve::has_memory;
use smoltcp::iface::SocketHandle;
use smoltcp::phy::ChecksumCapabilities;
use smoltcp::socket::icmp;
use smoltcp::wire::{Icmpv4Packet, Icmpv4Repr, IpAddress};

use crate::stack::Stack;

/// The number of each packet within its `ping`. There is only one.
const SEQUENCE: u16 = 1;

/// How many bytes the header of a packet has.
const HEADER: usize = 8;

/// How much memory must be free in a row before a socket is made.
const RESERVE: usize = 1 << 14;

/// Somebody waits for an answer.
#[derive(Debug)]
struct Ping {
    /// The number of this `ping` in `net`.
    key: u64,
    /// Who is asked.
    host: Host,
    /// The number of this `ping` in its packet.
    number: u16,
    /// How many bytes go along.
    size: usize,
    /// Its socket. What arrives never goes through it.
    socket: Option<SocketHandle>,
    /// How long it may take in all.
    limit: u64,
    /// When it is over.
    ends_at: u64,
    /// When the packet was sent, by the clock for measuring.
    sent_at: Option<u64>,
    /// How long the answer took, or what went wrong.
    result: Option<Result<u64, Error>>,
}

/// Every `ping` that somebody waits for.
#[derive(Debug)]
pub(crate) struct Pings {
    /// All of them. It has its memory from the start.
    all: Vec<Ping>,
    /// The number of the last one in its packet.
    last: u16,
}

/// Returns the bytes that go along with a `ping`: each one has another value than its neighbours.
fn pattern(number: u16, size: usize) -> impl Iterator<Item = u8> {
    let [first, _] = number.to_le_bytes();
    (0..=u8::MAX)
        .cycle()
        .map(move |byte| byte.wrapping_add(first))
        .take(size)
}

impl Pings {
    /// Has none.
    ///
    /// # Errors
    /// [`Error::OutOfMemory`].
    pub(crate) fn new() -> Result<Self, Error> {
        let mut all = Vec::new();
        all.try_reserve_exact(MAX_PINGS)
            .map_err(|_| Error::OutOfMemory)?;
        Ok(Self { all, last: 0 })
    }

    /// Returns whether there is room for one more.
    pub(crate) fn has_room(&self) -> bool {
        self.all.len() < MAX_PINGS
    }

    /// Sends a `ping` with `size` bytes, which ends after `limit`. `key` names it from now on.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if there is no room or no memory.
    pub(crate) fn begin(
        &mut self,
        key: u64,
        host: Host,
        size: usize,
        (limit, now): (u64, u64),
        stack: &mut Stack,
    ) -> Result<(), Error> {
        if !self.has_room() || !has_memory(RESERVE) {
            return Err(Error::LimitReached);
        }
        // There are at most 8 at once, so no other one has the same number.
        self.last = self.last.wrapping_add(1);
        let number = self.last;
        let data: Vec<u8> = pattern(number, size).collect();
        let nothing = icmp::PacketBuffer::new(Vec::new(), Vec::new());
        let length = size.saturating_add(HEADER);
        let one = icmp::PacketBuffer::new(vec![icmp::PacketMetadata::EMPTY], vec![0; length]);
        let mut socket = icmp::Socket::new(nothing, one);
        socket
            .bind(icmp::Endpoint::Ident(number))
            .map_err(|_| Error::LimitReached)?;
        let packet = socket.send(length, IpAddress::Ipv4(host.get()));
        let packet = packet.map_err(|_| Error::LimitReached)?;
        let request = Icmpv4Repr::EchoRequest {
            ident: number,
            seq_no: SEQUENCE,
            data: &data,
        };
        request.emit(
            &mut Icmpv4Packet::new_unchecked(packet),
            &ChecksumCapabilities::default(),
        );
        self.all.push(Ping {
            key,
            host,
            number,
            size,
            socket: Some(stack.add(socket)),
            limit,
            ends_at: now.saturating_add(limit),
            sent_at: None,
            result: None,
        });
        Ok(())
    }

    /// Returns the computers whose packets are still here.
    pub(crate) fn wanted(&self) -> impl Iterator<Item = Ipv4Addr> {
        let waiting = |ping: &&Ping| ping.sent_at.is_none() && ping.result.is_none();
        let waiting = self.all.iter().filter(waiting);
        waiting.map(|ping| ping.host.get())
    }

    /// Lets all limits begin again.
    pub(crate) fn begin_again(&mut self, now: u64) {
        for ping in &mut self.all {
            ping.ends_at = now.saturating_add(ping.limit);
        }
    }

    /// Notes which ones were sent in the last round of the library. A packet waits in its socket
    /// until the number of the other card is known, and that time does not count. `real` is the time
    /// for measuring.
    pub(crate) fn note_sent(&mut self, stack: &mut Stack, real: u64) {
        for ping in &mut self.all {
            let handle = ping.socket.filter(|_| ping.sent_at.is_none());
            let socket = handle.and_then(|handle| stack.get::<icmp::Socket<'_>>(handle));
            if socket.is_some_and(|socket| socket.send_queue() == 0) {
                ping.sent_at = Some(real);
            }
        }
    }

    /// Reads an answer. It counts only if everything in it is right. `real` is as above.
    pub(crate) fn receive(
        &mut self,
        other: Host,
        (number, sequence): (u16, u16),
        bytes: &[u8],
        real: u64,
    ) {
        for ping in &mut self.all {
            let is_it = ping.host == other
                && ping.number == number
                && sequence == SEQUENCE
                && bytes.iter().copied().eq(pattern(number, ping.size));
            if let Some(sent_at) = ping.sent_at.filter(|_| is_it && ping.result.is_none()) {
                ping.result = Some(Ok(real.saturating_sub(sent_at)));
            }
        }
    }

    /// Ends those that have waited too long. Returns when something is due next.
    pub(crate) fn act(&mut self, now: u64) -> Option<u64> {
        let waiting = self.all.iter_mut().filter(|ping| ping.result.is_none());
        let due = waiting.filter_map(|ping| {
            if now < ping.ends_at {
                return Some(ping.ends_at);
            }
            ping.result = Some(Err(TIMED_OUT));
            None
        });
        due.min()
    }

    /// Ends all, because there is no network any more.
    pub(crate) fn lose_network(&mut self) {
        for ping in &mut self.all {
            ping.result = ping.result.or(Some(Err(NO_NETWORK)));
        }
    }

    /// Returns the result of a `ping`, or `None` if there is none yet.
    pub(crate) fn result(&self, key: u64) -> Option<Result<u64, Error>> {
        let ping = self.all.iter().find(|ping| ping.key == key);
        ping.map_or(Some(Err(Error::Gone)), |ping| ping.result)
    }

    /// Forgets a `ping`.
    pub(crate) fn forget(&mut self, key: u64, stack: &mut Stack) {
        let Some(index) = self.all.iter().position(|ping| ping.key == key) else {
            return;
        };
        if let Some(socket) = self.all.swap_remove(index).socket {
            stack.remove(socket);
        }
    }
}
