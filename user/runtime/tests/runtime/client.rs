//! What a client makes of the results of `call`.

use crate::common::{Answer, Request};
use abi::SlotName;
use protocol::{Argument, Error, Failure, Message, TypedRequest};
use runtime::calls::{ClientCalls, SlotCalls};
use runtime::client::ask;
use runtime::kernel::Received;

const SERVER: SlotName = SlotName::own(7);
const GIFT: SlotName = SlotName::own(8);
const TARGET: SlotName = SlotName::own(9);

/// A kernel that returns one planned result.
struct Planned {
    result: Result<Received, abi::Error>,
    /// Whether the slot [`GIFT`] is empty.
    gift_is_missing: bool,
    /// The message and the target of the call.
    sent: Option<(Message, Option<SlotName>)>,
    deleted: Vec<SlotName>,
}

impl Planned {
    const fn new(result: Result<Received, abi::Error>) -> Self {
        Self {
            result,
            gift_is_missing: false,
            sent: None,
            deleted: Vec::new(),
        }
    }

    /// Answers with this label and first word.
    const fn answer(label: u64, word: u64, has_capability: bool) -> Self {
        Self::new(Ok(Received {
            badge: 0,
            label,
            words: [word, 0, 0, 0],
            has_capability,
            is_signal: false,
        }))
    }
}

impl SlotCalls for Planned {
    fn is_empty(&mut self, slot: SlotName) -> bool {
        assert_eq!(slot, GIFT);
        self.gift_is_missing
    }

    fn delete(&mut self, slot: SlotName) {
        self.deleted.push(slot);
    }
}

impl ClientCalls for Planned {
    fn call(
        &mut self,
        endpoint: SlotName,
        request: Message,
        target: Option<SlotName>,
    ) -> Result<Received, abi::Error> {
        assert_eq!(endpoint, SERVER);
        assert_eq!(self.sent.replace((request, target)), None, "sent twice");
        self.result
    }
}

const fn failure(error: Error) -> Result<Answer, Failure> {
    Err(Failure::Error(error))
}

const NO_CAPABILITY: Error = Error::InvalidArgument(Argument::Capability);

#[test]
fn a_typed_request_gets_a_typed_answer() {
    let mut calls = Planned::answer(0, 7, false);
    let answer = ask(&mut calls, SERVER, &Request::Echo(7), None);
    assert_eq!(answer, Ok(Answer::Number(7)));
    assert_eq!(calls.sent, Some((Request::Echo(7).encode(), None)));

    let mut calls = Planned::answer(Error::NotFound.number(), 0, false);
    let answer = ask(&mut calls, SERVER, &Request::Echo(7), None);
    assert_eq!(answer, failure(Error::NotFound));
    // An error with a word that must be 0.
    let mut calls = Planned::answer(Error::NotFound.number(), 1, false);
    let answer = ask(&mut calls, SERVER, &Request::Echo(7), None);
    assert_eq!(answer, Err(Failure::Malformed));
}

#[test]
fn a_server_that_has_ended_is_gone() {
    use abi::Error::{Cancelled, EmptySlot, NoReply};
    for error in [Cancelled, NoReply, EmptySlot] {
        for request in [Request::Echo(7), Request::Store(GIFT)] {
            let mut calls = Planned::new(Err(error));
            let answer = ask(&mut calls, SERVER, &request, None);
            assert_eq!(answer, failure(Error::Gone), "{error:?} for {request:?}");
        }
    }
}

#[test]
fn a_missing_capability_does_not_look_like_a_server_that_has_ended() {
    let ask_without_gift = |error| {
        let mut calls = Planned::new(Err(error));
        calls.gift_is_missing = true;
        ask(&mut calls, SERVER, &Request::Store(GIFT), None)
    };
    let answer = ask_without_gift(abi::Error::EmptySlot);
    assert_eq!(answer, failure(NO_CAPABILITY));
    // Here the message had arrived, so the capability was there at that time.
    for error in [abi::Error::NoReply, abi::Error::Cancelled] {
        assert_eq!(ask_without_gift(error), failure(Error::Gone));
    }
}

#[test]
fn other_errors_are_mistakes_of_the_client() {
    use abi::Error::{CannotCopy, InvalidSlot, MissingRight, WrongKind};
    for (error, expected) in [
        (CannotCopy, NO_CAPABILITY),
        (MissingRight, Error::NotAllowed),
        (WrongKind, Error::NotAllowed),
        (InvalidSlot, Error::NotAllowed),
    ] {
        let mut calls = Planned::new(Err(error));
        let answer = ask(&mut calls, SERVER, &Request::Store(GIFT), None);
        assert_eq!(answer, failure(expected), "{error:?}");
    }
}

#[test]
fn an_answer_puts_its_capability_into_the_target() {
    let mut calls = Planned::answer(0, 0, true);
    let answer = ask(&mut calls, SERVER, &Request::Fetch, Some(TARGET));
    assert_eq!(answer, Ok(Answer::Capability(TARGET)));
    assert_eq!(calls.sent, Some((Request::Fetch.encode(), Some(TARGET))));
    assert_eq!(calls.deleted, []);

    // The server has promised one.
    let mut calls = Planned::answer(0, 0, false);
    let answer = ask(&mut calls, SERVER, &Request::Fetch, Some(TARGET));
    assert_eq!(answer, Err(Failure::Malformed));
    assert_eq!(calls.deleted, []);
}

#[test]
fn a_capability_that_no_answer_names_is_deleted() {
    // With an ordinary answer, with an error, and with one that nobody can read.
    let error = Error::NotFound.number();
    for (request, label, word) in [
        (Request::Echo(7), 0, 7),
        (Request::Fetch, error, 0),
        (Request::Fetch, 0, 1),
    ] {
        let mut calls = Planned::answer(label, word, true);
        let answer = ask(&mut calls, SERVER, &request, Some(TARGET));
        assert_eq!(calls.deleted, [TARGET], "{answer:?}");
    }
}
