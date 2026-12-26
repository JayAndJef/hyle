//! A strict `net` on paper. It gets and answers real messages, checks each request against the
//! page of the protocol, and can also lie.

use std::collections::VecDeque;

use protocol::network_cards::{Answer, Request};
use protocol::{Error, Message, TypedAnswer, TypedRequest};

/// A place of the buffer, and how many there are for each direction.
pub const PLACE: usize = 2_048;
pub const PLACES: usize = 64;
/// Where the packet begins in its place.
const START: usize = 16;

/// The labels of the requests that a driver makes as long as its card works.
pub const ARRIVED: u64 = 0x12_0011;
pub const CABLE: u64 = 0x12_0013;
pub const EXCHANGE: u64 = 0x12_0014;

/// What `net` knows about the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Known {
    pub number: u64,
    pub has_cable: bool,
    pub largest: u64,
}

/// One request, and when it came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asked {
    pub at: u64,
    pub label: u64,
    pub words: [u64; 4],
}

/// A wrong answer.
#[derive(Clone, Copy, Debug)]
pub enum Lie {
    /// This answer, although the request has been carried out.
    Instead(u64, [u64; 4]),
    /// This answer, and the request has not been carried out.
    Refuses(u64, [u64; 4]),
}

pub struct Net {
    pub id: u64,
    pub known: Option<Known>,
    /// Whether it takes a card.
    pub wants: bool,
    /// The packets to send, each with the length that `net` writes in front of it.
    pub waiting: VecDeque<(u16, Vec<u8>)>,
    /// The most packets that it hands over at once.
    pub at_once: usize,
    /// The packets that have arrived.
    pub got: Vec<Vec<u8>>,
    /// The right packets that it has handed over, in this order.
    pub given: Vec<Vec<u8>>,
    pub asked: Vec<Asked>,
    /// What it answers next, for the requests after so many right ones.
    pub lies: VecDeque<(u32, Lie)>,
    /// Whether it has ever lied, so that the driver may ask for things that make no sense.
    pub has_lied: bool,
    /// After each look at the buffer, the lengths in it are different.
    pub changes_lengths: bool,
    /// How long it takes to answer.
    pub takes: u64,

    /// Whether a signal is on its way.
    pub signals: bool,
    /// Whether the driver has heard one since its last `exchange`.
    pub was_heard: bool,
    said_more: bool,
    is_new: bool,
    refused_at: Option<u64>,
    /// How many packets the last answer has brought.
    count: usize,
    pub buffer: Vec<u8>,
    /// Where the driver has written since its last `exchange`.
    written: Vec<(usize, usize)>,
}

impl Net {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            known: None,
            wants: true,
            waiting: VecDeque::new(),
            at_once: PLACES,
            got: Vec::new(),
            given: Vec::new(),
            asked: Vec::new(),
            lies: VecDeque::new(),
            has_lied: false,
            changes_lengths: false,
            takes: 0,
            signals: false,
            was_heard: false,
            said_more: false,
            is_new: false,
            refused_at: None,
            count: 0,
            buffer: vec![0; 2 * PLACES * PLACE],
            written: Vec::new(),
        }
    }

    /// The driver connects: it calls `listen`, and gets a signal at once.
    pub fn listen(&mut self) {
        self.signals = true;
    }

    /// Has a packet to send.
    pub fn send(&mut self, packet: &[u8]) {
        let length = u16::try_from(packet.len()).unwrap();
        self.send_with(length, packet);
    }

    /// The same, but writes this length in front of it.
    pub fn send_with(&mut self, length: u16, packet: &[u8]) {
        self.waiting.push_back((length, packet.to_vec()));
        // The last answer has said it otherwise.
        if !self.said_more {
            self.signals = true;
        }
    }

    pub fn labels(&self) -> Vec<u64> {
        self.asked.iter().map(|asked| asked.label).collect()
    }

    pub fn count_of(&self, label: u64) -> usize {
        self.asked
            .iter()
            .filter(|asked| asked.label == label)
            .count()
    }

    /// Carries out a request. `room` is how many packets the card could take now.
    /// `is_known` says whether the driver can know that.
    pub fn serve(&mut self, message: Message, now: u64, room: usize, is_known: bool) -> Message {
        assert!(message.capability.is_none());
        self.asked.push(Asked {
            at: now,
            label: message.label,
            words: message.words,
        });
        let lie = match self.lies.front_mut() {
            Some((0, _)) => self.lies.pop_front().map(|(_, lie)| lie),
            Some((count, _)) => {
                *count -= 1;
                None
            }
            None => None,
        };
        self.has_lied |= lie.is_some();
        if let Some(Lie::Refuses(_, words) | Lie::Instead(_, words)) = lie
            && message.label == EXCHANGE
        {
            // The driver may believe a number that is possible.
            self.count = usize::try_from(words[0]).map_or(PLACES, |count| count.min(PLACES));
        }
        if let Some(Lie::Refuses(label, words)) = lie {
            return answer(label, words);
        }
        let request = Request::decode(&message).expect("the request breaks the protocol");
        let count = self.count;
        let result = self.carry_out(request, now, room, is_known);
        if lie.is_some() {
            self.count = self.count.max(count);
        }
        if let Some(Lie::Instead(label, words)) = lie {
            return answer(label, words);
        }
        match result {
            Ok(answer) => answer.encode(),
            Err(error) => {
                assert!(self.has_lied, "{request:?} leads to {error:?}");
                answer(error.number(), [0; 4])
            }
        }
    }

    fn carry_out(
        &mut self,
        request: Request,
        now: u64,
        room: usize,
        is_known: bool,
    ) -> Result<Answer, Error> {
        match request {
            Request::Arrived {
                card,
                has_cable,
                largest,
            } => {
                if self.known.is_some() {
                    return Err(Error::AlreadyExists);
                }
                let earliest = self.refused_at.map_or(0, |at| at + 1_000_000);
                assert!(now >= earliest, "it offers the card twice within a second");
                self.refused_at = (!self.wants).then_some(now);
                if self.wants {
                    self.known = Some(Known {
                        number: card.get(),
                        has_cable,
                        largest,
                    });
                    self.is_new = true;
                    self.said_more = false;
                    self.signals |= !self.waiting.is_empty();
                }
                Ok(Answer::Arrived {
                    is_wanted: self.wants,
                })
            }
            Request::Gone => {
                assert!(self.has_lied, "the card is still there");
                self.known.take().ok_or(Error::NotFound)?;
                Ok(Answer::Gone)
            }
            Request::Cable { has_cable } => {
                self.known.as_mut().ok_or(Error::NotFound)?.has_cable = has_cable;
                Ok(Answer::Cable)
            }
            Request::Exchange {
                arrived,
                room: said,
            } => {
                let arrived = usize::try_from(arrived).unwrap();
                let said = usize::try_from(said).unwrap();
                let written = std::mem::take(&mut self.written);
                self.known.ok_or(Error::NotFound)?;
                assert!(
                    said <= room,
                    "it has room for {room} and not {said} packets"
                );
                assert!(
                    said == room || !is_known,
                    "it has room for {room}, not {said}"
                );
                let has_reason =
                    arrived > 0 || self.was_heard || self.is_new || self.said_more && said > 0;
                assert!(has_reason || self.has_lied, "`exchange` without a reason");
                self.was_heard = false;
                self.is_new = false;
                for place in 0..arrived {
                    self.get(place, &written);
                }
                self.count = self.waiting.len().min(said).min(self.at_once);
                for place in PLACES..PLACES + self.count {
                    self.give(place);
                }
                self.said_more = !self.waiting.is_empty();
                Ok(Answer::Exchange {
                    count: u64::try_from(self.count).unwrap(),
                    has_more: self.said_more,
                })
            }
            _ => panic!("a driver does not send {request:?}"),
        }
    }

    /// Takes a packet out of the buffer.
    fn get(&mut self, place: usize, written: &[(usize, usize)]) {
        let start = place * PLACE;
        let bytes = &self.buffer[start..start + PLACE];
        let length = usize::from(bytes[0]) | usize::from(bytes[1]) << 8;
        assert!(
            (14..=1_514).contains(&length),
            "{length} bytes have arrived"
        );
        let packet = bytes[START..START + length].to_vec();
        for &(from, to) in written {
            for index in from.max(start)..to.min(start + PLACE) {
                let index = index - start;
                let is_part = index < 2 || (START..START + length).contains(&index);
                assert!(
                    is_part || bytes[index] == 0,
                    "byte {index} of a place is no part of its packet of {length} bytes"
                );
            }
        }
        self.got.push(packet);
    }

    /// Puts the next packet into the buffer.
    fn give(&mut self, place: usize) {
        let (length, packet) = self.waiting.pop_front().unwrap();
        let bytes = &mut self.buffer[place * PLACE..(place + 1) * PLACE];
        // The bytes in between mean nothing, and those behind are old ones.
        bytes.fill(0xb9);
        bytes[..2].copy_from_slice(&length.to_le_bytes());
        bytes[START..START + packet.len()].copy_from_slice(&packet);
        let largest = self.known.map_or(1_514, |known| known.largest);
        if (14..=largest).contains(&length.into()) {
            assert_eq!(usize::from(length), packet.len());
            self.given.push(packet);
        }
    }

    pub fn write(&mut self, start: usize, bytes: &[u8]) {
        self.written.push((start, start + bytes.len()));
        self.buffer[start..start + bytes.len()].copy_from_slice(bytes);
    }

    pub fn read(&mut self, start: usize, copy: &mut [u8]) {
        let place = start / PLACE;
        assert!(
            (PLACES..PLACES + self.count).contains(&place),
            "place {place} is empty"
        );
        copy.copy_from_slice(&self.buffer[start..start + copy.len()]);
        if self.changes_lengths {
            let length = &mut self.buffer[place * PLACE..place * PLACE + 2];
            let other = if length[1] == 0xff {
                [14, 0]
            } else {
                [0xff, 0xff]
            };
            length.copy_from_slice(&other);
        }
    }
}

fn answer(label: u64, words: [u64; 4]) -> Message {
    Message {
        label,
        words,
        capability: None,
    }
}
