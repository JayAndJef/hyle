//! Finding the addresses for a name, by asking the name servers.
//!
//! Each question has a number and a port of its own, which nobody can guess. An answer counts only
//! if it comes from the right server, and if number, port and question are right.

use alloc::vec::Vec;
use core::net::Ipv4Addr;
use core::num::NonZeroU16;

use protocol::Error;
use protocol::network::{End, Host, MAX_LOOK_UPS, NO_ANSWER, NO_NETWORK, TIMED_OUT};
use smoltcp::iface::SocketHandle;
use smoltcp::wire::{
    DnsFlags, DnsOpcode, DnsPacket, DnsQueryType, DnsQuestion, DnsRcode, DnsRecord, DnsRecordData,
    DnsRepr, IpEndpoint,
};

use crate::clock::SECOND;
use crate::dhcp::{MAX_NAME_SERVERS, make_udp_socket};
use crate::number::quarters;
use crate::stack::{Stack, choose_port, end_of};

/// How long one server has for its answer.
const SERVER_TIME: u64 = 2 * SECOND;

/// How long all of them have together.
const WHOLE_TIME: u64 = 10 * SECOND;

/// The port of every name server.
const NAME_PORT: NonZeroU16 = NonZeroU16::new(53).unwrap();

/// The most addresses in one result.
pub(crate) const MOST: usize = 4;

/// How many bytes a question can have: the header, the longest name, and what is asked.
const LARGEST_QUESTION: usize = 12 + 255 + 4;

/// How many times one name can stand for the next one. A longer row is a mistake, or meant badly.
const MOST_NAMES: usize = 16;

/// The addresses that were found, and how many there are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Found {
    /// The addresses. Those that are there come first.
    addresses: [Option<Ipv4Addr>; MOST],
}

impl Found {
    /// Has one address.
    pub(crate) const fn one(address: Ipv4Addr) -> Self {
        Self {
            addresses: [Some(address), None, None, None],
        }
    }

    /// Returns the addresses.
    pub(crate) fn iter(&self) -> impl Iterator<Item = Ipv4Addr> {
        self.addresses.into_iter().flatten()
    }

    /// Adds one, if there is room.
    fn add(&mut self, address: Ipv4Addr) {
        if let Some(place) = self.addresses.iter_mut().find(|place| place.is_none()) {
            *place = Some(address);
        }
    }
}

/// A question that is on its way.
#[derive(Debug)]
struct Asked {
    /// The server.
    server: Host,
    /// The number of the question.
    number: u16,
    /// The own port.
    port: NonZeroU16,
    /// Its socket. What arrives never goes through it.
    socket: SocketHandle,
    /// When the next server is asked.
    due: u64,
}

/// Somebody waits for the addresses of a name.
#[derive(Debug)]
struct LookUp {
    /// The number of this search.
    key: u64,
    /// The name, as it is in a packet.
    name: Vec<u8>,
    /// The servers, as they were at the start.
    servers: [Option<Host>; MAX_NAME_SERVERS],
    /// Which of them have said that they cannot answer.
    have_failed: [bool; MAX_NAME_SERVERS],
    /// The index of the server that is asked now.
    index: usize,
    /// When all is over.
    ends_at: u64,
    /// The question that is on its way.
    asked: Option<Asked>,
    /// The result.
    result: Option<Result<Found, Error>>,
}

/// All searches for names.
#[derive(Debug)]
pub(crate) struct LookUps {
    /// The searches. It has its memory from the start.
    all: Vec<LookUp>,
}

/// Turns a name that was checked into the form in which it is in a packet: each part after its
/// length, and a 0 at the end. `None` if there is no memory.
fn pack(name: &[u8]) -> Option<Vec<u8>> {
    let name = name.strip_suffix(b".").unwrap_or(name);
    let mut packed = Vec::new();
    packed
        .try_reserve_exact(name.len().saturating_add(2))
        .ok()?;
    for part in name.split(|byte| *byte == b'.') {
        packed.push(u8::try_from(part.len()).ok()?);
        packed.extend_from_slice(part);
    }
    packed.push(0);
    Some(packed)
}

impl LookUps {
    /// Has none.
    ///
    /// # Errors
    /// [`Error::OutOfMemory`].
    pub(crate) fn new() -> Result<Self, Error> {
        let mut all = Vec::new();
        all.try_reserve_exact(MAX_LOOK_UPS)
            .map_err(|_| Error::OutOfMemory)?;
        Ok(Self { all })
    }

    /// Returns whether there is room for one more.
    pub(crate) fn has_room(&self) -> bool {
        self.all.len() < MAX_LOOK_UPS
    }

    /// Begins to look for a name, which must be a right one. `key` names this search from now on.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::LimitReached`] if there is no room or no memory.
    /// - [`NO_NETWORK`] if there is no name server.
    /// - [`Error::Gone`] if `draw` returns nothing.
    pub(crate) fn begin(
        &mut self,
        key: u64,
        name: &[u8],
        servers: [Option<Host>; MAX_NAME_SERVERS],
        stack: &mut Stack,
        now: u64,
        draw: impl FnOnce() -> Option<[u64; 4]>,
    ) -> Result<(), Error> {
        if !self.has_room() {
            return Err(Error::LimitReached);
        }
        if servers.first().is_none_or(Option::is_none) {
            return Err(NO_NETWORK);
        }
        let mut one = LookUp {
            key,
            name: pack(name).ok_or(Error::LimitReached)?,
            servers,
            have_failed: [false; MAX_NAME_SERVERS],
            index: 0,
            ends_at: now.saturating_add(WHOLE_TIME),
            asked: None,
            result: None,
        };
        self.ask(&mut one, stack, now, draw)?;
        self.all.push(one);
        Ok(())
    }

    /// Asks the server whose turn it is.
    ///
    /// # Errors
    /// - [`Error::Gone`] if `draw` returns nothing.
    /// - [`Error::LimitReached`] if there is no memory.
    fn ask(
        &self,
        one: &mut LookUp,
        stack: &mut Stack,
        now: u64,
        draw: impl FnOnce() -> Option<[u64; 4]>,
    ) -> Result<(), Error> {
        let server = one.servers.get(one.index).copied().flatten();
        let server = server.ok_or(NO_NETWORK)?;
        let [word, random @ ..] = draw().ok_or(Error::Gone)?;
        let [number, ..] = quarters(word);
        let port = choose_port(&random, |port| {
            let mut asked = self.all.iter().filter_map(|one| one.asked.as_ref());
            asked.any(|asked| asked.port == port)
        });
        let port = port.ok_or(Error::LimitReached)?;
        let question = DnsRepr {
            transaction_id: number,
            opcode: DnsOpcode::Query,
            flags: DnsFlags::RECURSION_DESIRED,
            question: DnsQuestion {
                name: &one.name,
                type_: DnsQueryType::A,
            },
        };
        let mut bytes = [0; LARGEST_QUESTION];
        let length = question.buffer_len();
        let bytes = bytes.get_mut(..length).ok_or(Error::LimitReached)?;
        question.emit(&mut DnsPacket::new_unchecked(&mut *bytes));
        let mut socket = make_udp_socket(LARGEST_QUESTION)?;
        let to: IpEndpoint = end_of(End {
            address: server.get(),
            port: NAME_PORT,
        });
        socket.bind(port.get()).map_err(|_| Error::LimitReached)?;
        socket
            .send_slice(bytes, to)
            .map_err(|_| Error::LimitReached)?;
        one.asked = Some(Asked {
            server,
            number,
            port,
            socket: stack.add(socket),
            due: now.saturating_add(SERVER_TIME).min(one.ends_at),
        });
        Ok(())
    }

    /// Goes on with the next server, or with the first one after the last.
    fn ask_next(
        &mut self,
        index: usize,
        stack: &mut Stack,
        now: u64,
        draw: impl FnOnce() -> Option<[u64; 4]>,
    ) {
        if index >= self.all.len() {
            return;
        }
        let mut one = self.all.swap_remove(index);
        let next = one.index.saturating_add(1);
        let is_there = one.servers.get(next).is_some_and(Option::is_some);
        one.index = if is_there { next } else { 0 };
        if let Err(error) = self.ask(&mut one, stack, now, draw) {
            one.result = Some(Err(error));
        }
        self.all.push(one);
    }

    /// Asks the next server where the last one has not answered in time. Returns when something is
    /// due next.
    pub(crate) fn act(
        &mut self,
        stack: &mut Stack,
        now: u64,
        mut draw: impl FnMut() -> Option<[u64; 4]>,
    ) -> Option<u64> {
        let is_late = |one: &LookUp| {
            let asked = one.asked.as_ref().filter(|_| one.result.is_none());
            asked.is_some_and(|asked| now >= asked.due)
        };
        while let Some(index) = self.all.iter().position(is_late) {
            let one = self.all.get_mut(index)?;
            if let Some(asked) = one.asked.take() {
                stack.remove(asked.socket);
            }
            if now >= one.ends_at {
                one.result = Some(Err(TIMED_OUT));
            } else {
                self.ask_next(index, stack, now, &mut draw);
            }
        }
        let waiting = self.all.iter().filter(|one| one.result.is_none());
        let asked = waiting.filter_map(|one| one.asked.as_ref());
        asked.map(|asked| asked.due).min()
    }

    /// Lets all limits begin again.
    pub(crate) fn begin_again(&mut self, now: u64) {
        for one in &mut self.all {
            one.ends_at = now.saturating_add(WHOLE_TIME);
            if let Some(asked) = &mut one.asked {
                asked.due = now.saturating_add(SERVER_TIME);
            }
        }
    }

    /// Returns the servers that are asked at the moment.
    pub(crate) fn wanted(&self) -> impl Iterator<Item = Ipv4Addr> {
        let asked = self.all.iter().filter_map(|one| one.asked.as_ref());
        asked.map(|asked| asked.server.get())
    }

    /// Reads what somebody has sent to a port of UDP. Returns whether the port belongs to a
    /// question. A packet that does not answer it is dropped then.
    pub(crate) fn receive(
        &mut self,
        other: End,
        port: NonZeroU16,
        text: &[u8],
        stack: &mut Stack,
        now: u64,
        draw: impl FnOnce() -> Option<[u64; 4]>,
    ) -> bool {
        let is_it = |one: &LookUp| one.asked.as_ref().is_some_and(|asked| asked.port == port);
        let Some(index) = self.all.iter().position(is_it) else {
            return false;
        };
        let Some(one) = self.all.get_mut(index) else {
            return false;
        };
        let Some(asked) = &one.asked else {
            return false;
        };
        if other.address != asked.server.get() || other.port != NAME_PORT {
            return true;
        }
        let Some(answer) = read(text, asked.number, &one.name) else {
            return true;
        };
        if let Some(asked) = one.asked.take() {
            stack.remove(asked.socket);
        }
        match answer {
            Reading::Found(found) => one.result = Some(Ok(found)),
            Reading::Nothing => one.result = Some(Err(Error::NotFound)),
            Reading::CannotSay => {
                if let Some(has_failed) = one.have_failed.get_mut(one.index) {
                    *has_failed = true;
                }
                let mut servers = one.servers.iter().zip(one.have_failed);
                if servers.all(|(server, has_failed)| server.is_none() || has_failed) {
                    one.result = Some(Err(NO_ANSWER));
                } else {
                    self.ask_next(index, stack, now, draw);
                }
            }
        }
        true
    }

    /// Ends all searches, because there is no network any more.
    pub(crate) fn lose_network(&mut self, stack: &mut Stack) {
        for one in &mut self.all {
            if let Some(asked) = one.asked.take() {
                stack.remove(asked.socket);
            }
            one.result = one.result.or(Some(Err(NO_NETWORK)));
        }
    }

    /// Returns the result of a search, or `None` if there is none yet.
    pub(crate) fn result(&self, key: u64) -> Option<Result<Found, Error>> {
        let one = self.all.iter().find(|one| one.key == key);
        one.map_or(Some(Err(Error::Gone)), |one| one.result)
    }

    /// Forgets a search.
    pub(crate) fn forget(&mut self, key: u64, stack: &mut Stack) {
        let Some(index) = self.all.iter().position(|one| one.key == key) else {
            return;
        };
        if let Some(asked) = self.all.swap_remove(index).asked {
            stack.remove(asked.socket);
        }
    }
}

/// What a name server says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reading {
    /// There are addresses.
    Found(Found),
    /// There is no such name, or it has no address.
    Nothing,
    /// The server cannot answer, or refuses to.
    CannotSay,
}

/// Reads the answer to a question with this number for this name. `None` if it is something else,
/// or damaged.
fn read(text: &[u8], number: u16, name: &[u8]) -> Option<Reading> {
    let packet = DnsPacket::new_checked(text).ok()?;
    let flags = packet.flags();
    let is_answer = flags.contains(DnsFlags::RESPONSE)
        && packet.opcode() == DnsOpcode::Query
        && packet.transaction_id() == number
        && packet.question_count() == 1;
    if !is_answer {
        return None;
    }
    let (records, question) = DnsQuestion::parse(packet.payload()).ok()?;
    if question.type_ != DnsQueryType::A || !is_same(&packet, question.name, name) {
        return None;
    }
    match packet.rcode() {
        DnsRcode::NoError => {}
        DnsRcode::NXDomain => return Some(Reading::Nothing),
        _ => return Some(Reading::CannotSay),
    }
    let found = find(&packet, records, name)?;
    Some(if found != Found::default() {
        Reading::Found(found)
    } else if flags.contains(DnsFlags::TRUNCATED) {
        // The addresses can be in the part that is missing.
        Reading::CannotSay
    } else {
        Reading::Nothing
    })
}

/// Looks for the addresses of a name in the records of an answer. If the name stands for another
/// one, it goes on with that. `None` if a record is damaged.
fn find(packet: &DnsPacket<&[u8]>, records: &[u8], name: &[u8]) -> Option<Found> {
    let mut wanted = name;
    for _ in 0..MOST_NAMES {
        let mut found = Found::default();
        let mut next = None;
        let mut rest = records;
        for _ in 0..packet.answer_record_count() {
            let (behind, record) = DnsRecord::parse(rest).ok()?;
            rest = behind;
            if !is_same(packet, record.name, wanted) {
                continue;
            }
            match record.data {
                DnsRecordData::A(address) => found.add(address),
                DnsRecordData::Cname(other) => next = next.or(Some(other)),
                DnsRecordData::Other(..) => {}
            }
        }
        match next {
            Some(other) if found == Found::default() => wanted = other,
            _ => return Some(found),
        }
    }
    Some(Found::default())
}

/// Returns whether two names in a packet are equal. Capital and small letters count as equal.
fn is_same(packet: &DnsPacket<&[u8]>, one: &[u8], other: &[u8]) -> bool {
    let mut one = packet.parse_name(one);
    let mut other = packet.parse_name(other);
    loop {
        match (one.next(), other.next()) {
            (None, None) => return true,
            (Some(Ok(one)), Some(Ok(other))) if one.eq_ignore_ascii_case(other) => {}
            _ => return false,
        }
    }
}
