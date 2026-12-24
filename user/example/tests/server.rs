//! Tests of the example server on any system. The stand-ins take the place of the kernel and
//! of the root program.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use example::{CLIENTS, ExampleServer, NUMBERS, capitals};
use protocol::example::{Answer, Request, SUM_TOO_LARGE, VERSION};
use protocol::{Argument, Error, Failure, Message, Name};
use runtime::client::Connection;
use runtime::clients::Clients;
use runtime::root::{Mapping, Root, RootCalls};
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

/// The number of the server as a program. Any number does that no client has.
const SERVER: u64 = 7;

/// Starts the server as a client of the root program.
fn start(root: &StandIn<RootStandIn>) -> StandIn<ExampleServer<impl RootCalls + '_>> {
    let clients = Clients::new(Root::with_calls(root.client(SERVER)), root.notification());
    StandIn::new(ExampleServer::new(clients.unwrap()))
}

/// Ends a client, and lets the server hear of it.
fn end(root: &StandIn<RootStandIn>, server: &StandIn<ExampleServer<impl RootCalls>>, client: u64) {
    server.client(client).end();
    root.end(client);
    server.signal(1);
}

/// Opens the buffer of a client.
fn open_buffer(
    root: &StandIn<RootStandIn>,
    server: &StandIn<ExampleServer<impl RootCalls>>,
    client: u64,
) -> Result<Mapping, Failure> {
    let slot = protocol::programs::LAST_SLOT;
    let connection = Connection::with_calls(server.client(client), slot, None);
    connection.open_buffer(&Root::with_calls(root.client(client)), capitals::NUMBER)
}

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

const fn refused<A>(error: Error) -> Result<A, Failure> {
    Err(Failure::Error(error))
}

#[test]
fn it_adds() {
    let root = StandIn::root();
    let server = start(&root);
    let add = |left, right| server.client(12).ask(Request::Add { left, right });
    assert_eq!(add(20, 22), Ok(Answer::Add { sum: 42 }));
    assert_eq!(add(u64::MAX, 1), refused(SUM_TOO_LARGE));
}

#[test]
fn it_speaks_two_protocols() {
    let root = StandIn::root();
    let server = start(&root);
    let client = server.client(12);
    let version = VERSION;
    assert_eq!(
        client.ask(Request::Describe),
        Ok(Answer::Describe { version })
    );
    let version = capitals::VERSION;
    let answer = client.ask(capitals::Request::Describe);
    assert_eq!(answer, Ok(capitals::Answer::Describe { version }));
    // Only the second one has a buffer. The page of the first one says so.
    let buffer = Message {
        label: 0x3_0001,
        words: [0; 4],
        capability: None,
    };
    let unknown = Error::UnknownOperation.encode();
    assert_eq!(server.message(12, buffer), Some(unknown));
}

/// The example at the end of the page.
#[test]
fn every_client_has_names_of_its_own() {
    let root = StandIn::root();
    let server = start(&root);
    let [first, second] = [12, 13].map(|number| server.client(number));
    let recall = Request::Recall {
        name: name("answer"),
    };
    let remember = |number| Request::Remember {
        name: name("answer"),
        number,
    };
    assert_eq!(first.ask(remember(42)), Ok(Answer::Remember));
    assert_eq!(second.ask(recall), refused(Error::NotFound));
    assert_eq!(second.ask(remember(7)), Ok(Answer::Remember));
    assert_eq!(first.ask(remember(43)), Ok(Answer::Remember));
    assert_eq!(first.ask(recall), Ok(Answer::Recall { number: 43 }));
    assert_eq!(second.ask(recall), Ok(Answer::Recall { number: 7 }));
}

#[test]
fn it_has_room_for_a_fixed_count_of_numbers_and_clients() {
    let root = StandIn::root();
    let server = start(&root);
    let remember = |client, index| {
        server.client(client).ask(Request::Remember {
            name: name(&format!("n{index}")),
            number: 1,
        })
    };
    for index in 0..NUMBERS {
        assert_eq!(remember(100, index), Ok(Answer::Remember));
    }
    assert_eq!(remember(100, NUMBERS), refused(Error::LimitReached));
    // A name that it knows needs no more room, and other clients have room of their own.
    assert_eq!(remember(100, 0), Ok(Answer::Remember));
    for client in 101..100 + CLIENTS as u64 {
        assert_eq!(remember(client, 0), Ok(Answer::Remember));
    }
    assert_eq!(remember(200, 0), refused(Error::LimitReached));

    end(&root, &server, 100);
    assert_eq!(remember(200, 0), Ok(Answer::Remember));
}

#[test]
fn it_forgets_a_client_that_has_ended() {
    let root = StandIn::root();
    let server = start(&root);
    let used = || Root::with_calls(root.client(SERVER)).usage().unwrap().used;
    let before = used();
    let remember = Request::Remember {
        name: name("answer"),
        number: 42,
    };
    assert_eq!(server.client(12).ask(remember), Ok(Answer::Remember));
    let _buffer = open_buffer(&root, &server, 12).unwrap();
    assert_eq!(used(), before + capitals::PAGES.get());

    end(&root, &server, 12);
    assert_eq!(used(), before);
    // A late request with its number does not bring anything back.
    assert_eq!(server.client(12).ask(remember), refused(Error::Gone));
    let recall = Request::Recall {
        name: name("answer"),
    };
    assert_eq!(server.client(12).ask(recall), refused(Error::NotFound));
}

#[test]
fn it_turns_letters_in_the_buffer_into_capitals() {
    let root = StandIn::root();
    let server = start(&root);
    let convert = |length| server.client(12).ask(capitals::Request::Convert { length });
    assert_eq!(convert(1), refused(Error::NotAllowed));

    let buffer = open_buffer(&root, &server, 12).unwrap();
    let size = buffer.size();
    assert_eq!(size, 64 << 10);
    let text: Vec<u8> = b"Hello, locOS! "
        .iter()
        .copied()
        .cycle()
        .take(size)
        .collect();
    buffer.write(0, &text).unwrap();
    let small = |text: &[u8]| text.iter().filter(|byte| byte.is_ascii_lowercase()).count() as u64;
    // One byte too many, and nothing changes.
    let outside = Error::InvalidArgument(Argument::Word1);
    for length in [size as u64 + 1, u64::MAX] {
        assert_eq!(convert(length), refused(outside));
    }
    let mut copy = vec![0; size];
    buffer.read(0, &mut copy).unwrap();
    assert_eq!(copy, text);

    // A length that is no multiple of what the server copies at a time.
    let changed = small(&text[..1000]);
    assert_eq!(convert(1000), Ok(capitals::Answer::Convert { changed }));
    buffer.read(0, &mut copy).unwrap();
    assert_eq!(copy[..1000], text[..1000].to_ascii_uppercase());
    assert_eq!(copy[1000..], text[1000..]);

    let changed = small(&copy);
    let all = convert(size as u64);
    assert_eq!(all, Ok(capitals::Answer::Convert { changed }));
    buffer.read(0, &mut copy).unwrap();
    assert_eq!(copy, text.to_ascii_uppercase());
    assert_eq!(convert(0), Ok(capitals::Answer::Convert { changed: 0 }));
}
