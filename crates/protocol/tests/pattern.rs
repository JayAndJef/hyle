//! Shows that the pattern of `protocol::example` also fits a protocol with a buffer,
//! with limits, and with capabilities in both directions. No server speaks this one.

use std::num::NonZeroU16;

use abi::SlotName;
use protocol::common::{BUFFER, Buffer, DESCRIBE, Description, FIRST_OWN};
use protocol::{Argument, Error, Failure, Message, TypedAnswer, TypedRequest};

/// The highest number that a protocol can have.
const NUMBER: NonZeroU16 = NonZeroU16::new(u16::MAX).unwrap();

/// Swaps a capability for another one.
const SWAP: u16 = FIRST_OWN;

/// The most bytes in one request.
const MOST: u64 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    In,
    Out,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    Describe,
    Buffer,
    /// `length` is from 1 to [`MOST`].
    Swap {
        place: u64,
        length: u64,
        direction: Direction,
        capability: SlotName,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Describe(Description),
    Buffer(Buffer),
    Swap(SlotName),
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        match *self {
            Self::Describe => Message::request(NUMBER, DESCRIBE, [0; 4]),
            Self::Buffer => Message::request(NUMBER, BUFFER, [0; 4]),
            Self::Swap {
                place,
                length,
                direction,
                capability,
            } => {
                let direction = match direction {
                    Direction::In => 0,
                    Direction::Out => 1,
                };
                Message::request(NUMBER, SWAP, [place, length, direction, 0])
                    .with_capability(capability)
            }
        }
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        match message.operation(NUMBER)? {
            DESCRIBE => {
                let [] = message.arguments()?;
                Ok(Self::Describe)
            }
            BUFFER => {
                let [] = message.arguments()?;
                Ok(Self::Buffer)
            }
            SWAP => {
                let [place, length, direction] = message.arguments()?;
                if place >= MOST {
                    return Err(Error::InvalidArgument(Argument::Word1));
                }
                if !(1..=MOST).contains(&length) {
                    return Err(Error::InvalidArgument(Argument::Word2));
                }
                let direction = match direction {
                    0 => Direction::In,
                    1 => Direction::Out,
                    _ => return Err(Error::InvalidArgument(Argument::Word3)),
                };
                let capability = message
                    .capability
                    .ok_or(Error::InvalidArgument(Argument::Capability))?;
                Ok(Self::Swap {
                    place,
                    length,
                    direction,
                    capability,
                })
            }
            _ => Err(Error::UnknownOperation),
        }
    }
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        match *self {
            Self::Describe(description) => description.encode(),
            Self::Buffer(buffer) => buffer.encode(),
            Self::Swap(capability) => Message::success([0; 4]).with_capability(capability),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        match request {
            Request::Describe => Description::decode(NUMBER, message).map(Self::Describe),
            Request::Buffer => Buffer::decode(message).map(Self::Buffer),
            Request::Swap { .. } => {
                let [] = message.results()?;
                message.capability.map(Self::Swap).ok_or(Failure::Malformed)
            }
        }
    }
}

const SLOT: SlotName = SlotName::own(9);

fn message(operation: u64, words: [u64; 4], capability: Option<SlotName>) -> Message {
    Message {
        label: 0xffff_0000 + operation,
        words,
        capability,
    }
}

#[test]
fn the_common_operations_survive() {
    for (request, operation) in [(Request::Describe, 0), (Request::Buffer, 1)] {
        let sent = message(operation, [0; 4], None);
        assert_eq!(request.encode(), sent);
        assert_eq!(Request::decode(&sent), Ok(request));
        for position in 0..4 {
            let mut sent = sent;
            sent.words[position] = 1;
            let unused = Error::InvalidArgument(Argument::Unused);
            assert_eq!(Request::decode(&sent), Err(unused));
        }
    }
    for operation in 2..16 {
        let result = Request::decode(&message(operation, [0; 4], None));
        assert_eq!(result, Err(Error::UnknownOperation));
    }

    let buffer = Buffer {
        number: u64::MAX,
        pages: 4,
    };
    let sent = Answer::Buffer(buffer).encode();
    assert_eq!((sent.label, sent.words), (0, [u64::MAX, 4, 0, 0]));
    let received = Answer::decode(&Request::Buffer, &sent);
    assert_eq!(received, Ok(Answer::Buffer(buffer)));
    let refused = Answer::decode(&Request::Buffer, &Error::LimitReached.encode());
    assert_eq!(refused, Err(Failure::Error(Error::LimitReached)));
    for position in [2, 3] {
        let mut sent = sent;
        sent.words[position] = 1;
        let received = Answer::decode(&Request::Buffer, &sent);
        assert_eq!(received, Err(Failure::Malformed));
    }
}

#[test]
fn a_capability_travels_in_both_directions() {
    let request = Request::Swap {
        place: 0,
        length: MOST,
        direction: Direction::Out,
        capability: SLOT,
    };
    let sent = message(16, [0, 4096, 1, 0], Some(SLOT));
    assert_eq!(request.encode(), sent);
    assert_eq!(Request::decode(&sent), Ok(request));

    let answer = Answer::Swap(SLOT);
    assert_eq!(Answer::decode(&request, &answer.encode()), Ok(answer));
    // The server has promised one.
    let without = Message::success([0; 4]);
    assert_eq!(Answer::decode(&request, &without), Err(Failure::Malformed));
}

/// Tries every combination of right and wrong arguments. The first wrong one counts.
#[test]
fn errors_come_in_the_order_of_the_specification() {
    for wrong in 0..64_u32 {
        let is_wrong = |bit: u32| wrong & (1 << bit) != 0;
        let words = [
            if is_wrong(2) { MOST } else { 1 },
            if is_wrong(3) { 0 } else { 1 },
            if is_wrong(4) { 2 } else { 0 },
            u64::from(is_wrong(1)),
        ];
        let operation = if is_wrong(0) { 17 } else { 16 };
        let sent = message(operation, words, (!is_wrong(5)).then_some(SLOT));
        let expected = match wrong.trailing_zeros() {
            0 => Some(Error::UnknownOperation),
            1 => Some(Error::InvalidArgument(Argument::Unused)),
            2 => Some(Error::InvalidArgument(Argument::Word1)),
            3 => Some(Error::InvalidArgument(Argument::Word2)),
            4 => Some(Error::InvalidArgument(Argument::Word3)),
            5 => Some(Error::InvalidArgument(Argument::Capability)),
            _ => None,
        };
        assert_eq!(Request::decode(&sent).err(), expected, "{sent:?}");
    }
}
