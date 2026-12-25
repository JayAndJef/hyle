//! The example server, as `docs/spec/example-server.md` specifies it.

use protocol::example::{Answer, Request, SUM_TOO_LARGE, VERSION};
use protocol::{Argument, Error, Failure, Message, Name, ProgramNumber};
use runtime::example::ExampleServer;
use runtime::stand_in::StandIn;

#[expect(clippy::unwrap_used, reason = "all names here are valid")]
fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

const fn refused(error: Error) -> Result<Answer, Failure> {
    Err(Failure::Error(error))
}

#[test]
fn it_says_which_version_it_speaks() {
    let stand_in = StandIn::new(ExampleServer::<4>::new());
    let answer = stand_in.client(1).ask(Request::Describe);
    assert_eq!(answer, Ok(Answer::Describe { version: VERSION }));
    let raw = Message {
        label: 0x3_0000,
        words: [0; 4],
        capability: None,
    };
    let answer = stand_in.message(1, raw);
    assert_eq!(answer, Some(Message::success([3, 1, 0, 0])));
}

#[test]
fn it_adds() {
    let stand_in = StandIn::new(ExampleServer::<4>::new());
    let add = |left, right| stand_in.client(1).ask(Request::Add { left, right });
    assert_eq!(add(20, 22), Ok(Answer::Add { sum: 42 }));
    assert_eq!(add(u64::MAX, 0), Ok(Answer::Add { sum: u64::MAX }));
    assert_eq!(add(u64::MAX, 1), refused(SUM_TOO_LARGE));
}

/// The example at the end of the page.
#[test]
fn two_programs_use_one_name() {
    let stand_in = StandIn::new(ExampleServer::<4>::new());
    let [first, second] = [12, 13].map(|number| stand_in.client(number));
    let answer = name("answer");
    let recall = Request::Recall { name: answer };
    let remember = |number| Request::Remember {
        name: answer,
        number,
    };
    assert_eq!(first.ask(remember(42)), Ok(Answer::Remember));
    assert_eq!(second.ask(recall), refused(Error::NotFound));
    assert_eq!(second.ask(remember(7)), Ok(Answer::Remember));
    assert_eq!(first.ask(remember(43)), Ok(Answer::Remember));
    assert_eq!(first.ask(recall), Ok(Answer::Recall { number: 43 }));
    assert_eq!(second.ask(recall), Ok(Answer::Recall { number: 7 }));

    // No name of the runtime can have a space, so this message is made by hand.
    let two_words = u64::from_le_bytes(*b"two word");
    let message = Message {
        label: 0x3_0012,
        words: [two_words, u64::from(b's'), 0, 0],
        capability: None,
    };
    let wrong = Error::InvalidArgument(Argument::Word1);
    assert_eq!(stand_in.message(12, message), Some(wrong.encode()));
}

#[test]
fn it_has_room_for_a_fixed_count_of_numbers() {
    let stand_in = StandIn::new(ExampleServer::<2>::new());
    let remember = |client, text, number| {
        let name = name(text);
        stand_in
            .client(client)
            .ask(Request::Remember { name, number })
    };
    assert_eq!(remember(1, "a", 1), Ok(Answer::Remember));
    assert_eq!(remember(2, "a", 2), Ok(Answer::Remember));
    assert_eq!(remember(2, "b", 3), refused(Error::LimitReached));
    // A name that it knows needs no more room.
    assert_eq!(remember(1, "a", 4), Ok(Answer::Remember));

    // When a program ends, its room is free again, and nobody finds its numbers.
    let ended = ProgramNumber::new(1).unwrap();
    stand_in.server().forget(ended);
    let recall = Request::Recall { name: name("a") };
    assert_eq!(stand_in.client(1).ask(recall), refused(Error::NotFound));
    assert_eq!(remember(2, "b", 3), Ok(Answer::Remember));
    let kept = stand_in.client(2).ask(recall);
    assert_eq!(kept, Ok(Answer::Recall { number: 2 }));
}

#[test]
fn it_refuses_other_operations() {
    let stand_in = StandIn::new(ExampleServer::<4>::new());
    let unknown = Some(Error::UnknownOperation.encode());
    // `buffer`, one that is kept for later, one behind the last, and another protocol.
    for label in [
        0x3_0001,
        0x3_0002,
        0x3_0013,
        0x4_0010,
        0,
        1 << 32 | 0x3_0010,
    ] {
        let message = Message {
            label,
            words: [0; 4],
            capability: None,
        };
        assert_eq!(stand_in.message(1, message), unknown, "{label:#x}");
    }
}
