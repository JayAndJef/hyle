//! The server `net` on paper: it only keeps what has arrived, and hands out what it is given.

use std::collections::VecDeque;

use protocol::network_cards::{Answer, CardNumber, FIRST_TO_SEND, PLACE_SIZE, Request};
use protocol::{Error, Failure, TypedAnswer, TypedRequest};

pub struct PaperNet {
    /// Its number, which no other one ever gets.
    pub number: u64,
    pub buffer: Vec<u8>,
    /// Whether it takes a card.
    pub wants_card: bool,
    /// The card of the driver, with the size of the largest packet.
    pub card: Option<(CardNumber, u64)>,
    pub has_cable: bool,
    /// What it wants to send. A packet can have any length here, and lies about it if it is too long.
    pub to_send: VecDeque<Vec<u8>>,
    pub arrived: Vec<Vec<u8>>,
    pub requests: Vec<Request>,
    /// What it answers next, instead of the truth.
    pub lies: VecDeque<Result<Answer, Failure>>,
    /// Whether it says that there is more, although it has nothing.
    pub always_has_more: bool,
    /// Whether the last answer has said that there is more.
    has_said_more: bool,
    /// Whether it signals.
    pub signals: bool,
}

impl PaperNet {
    pub fn new(number: u64) -> Self {
        Self {
            number,
            buffer: vec![0; 64 * 4_096],
            wants_card: true,
            card: None,
            has_cable: false,
            to_send: VecDeque::new(),
            arrived: Vec::new(),
            requests: Vec::new(),
            lies: VecDeque::new(),
            always_has_more: false,
            has_said_more: false,
            signals: false,
        }
    }

    /// Wants to send a packet, and signals as the page says.
    pub fn send(&mut self, packet: &[u8]) {
        self.to_send.push_back(packet.to_vec());
        self.signals |= self.card.is_some() && !self.has_said_more;
    }

    /// Answers a request, which goes through real messages in both directions.
    pub fn ask(&mut self, request: Request) -> Result<Answer, Failure> {
        let decoded = Request::decode(&request.encode());
        assert_eq!(decoded, Ok(request), "no server would understand this");
        self.requests.push(request);
        if let Some(lie) = self.lies.pop_front() {
            return lie;
        }
        let answer = self.answer(request)?;
        Answer::decode(&request, &answer.encode())
    }

    fn answer(&mut self, request: Request) -> Result<Answer, Error> {
        Ok(match request {
            Request::Arrived {
                card,
                has_cable,
                largest,
            } => {
                if self.card.is_some() {
                    return Err(Error::AlreadyExists);
                }
                if self.wants_card {
                    self.card = Some((card, largest));
                    self.has_cable = has_cable;
                    self.has_said_more = false;
                    self.signals |= !self.to_send.is_empty();
                }
                Answer::Arrived {
                    is_wanted: self.wants_card,
                }
            }
            Request::Gone => {
                self.card.take().ok_or(Error::NotFound)?;
                Answer::Gone
            }
            Request::Cable { has_cable } => {
                self.card.ok_or(Error::NotFound)?;
                assert_ne!(self.has_cable, has_cable, "nothing has changed");
                self.has_cable = has_cable;
                Answer::Cable
            }
            Request::Exchange { arrived, room } => {
                self.card.ok_or(Error::NotFound)?;
                self.take(arrived);
                let mut count = 0;
                while count < room
                    && let Some(packet) = self.to_send.pop_front()
                {
                    self.put(FIRST_TO_SEND + count, &packet);
                    count += 1;
                }
                self.has_said_more = self.always_has_more || !self.to_send.is_empty();
                Answer::Exchange {
                    count,
                    has_more: self.has_said_more,
                }
            }
            _ => panic!("the driver asks {request:?}"),
        })
    }

    fn place(number: u64) -> std::ops::Range<usize> {
        let start = usize::try_from(number * PLACE_SIZE).unwrap();
        start..start + 2_048
    }

    fn take(&mut self, count: u64) {
        for number in 0..count {
            let place = &self.buffer[Self::place(number)];
            let length = usize::from(u16::from_le_bytes([place[0], place[1]]));
            assert!((14..=1_514).contains(&length));
            assert!(place[2..16].iter().all(|byte| *byte == 0));
            let (packet, rest) = place[16..].split_at(length);
            assert!(rest.iter().all(|byte| *byte == 0), "old bytes");
            self.arrived.push(packet.to_vec());
        }
    }

    fn put(&mut self, number: u64, packet: &[u8]) {
        // The rest is full of junk, which must not reach the card.
        let place = &mut self.buffer[Self::place(number)];
        place.fill(0xdd);
        let length = u16::try_from(packet.len()).unwrap();
        place[..2].copy_from_slice(&length.to_le_bytes());
        let count = packet.len().min(2_032);
        place[16..16 + count].copy_from_slice(&packet[..count]);
    }
}
