//! The requests, their errors, and clients that end.

use protocol::keyboard::{MAX_KEYS, NUMBER, SERVICE, VERSION};
use protocol::{Argument, Error, Message, Name, ProgramNumber, TypedRequest};
use runtime::links::Links;
use runtime::stand_in::Network;

use super::*;

const fn refused<A>(error: Error) -> Result<A, Failure> {
    Err(Failure::Error(error))
}

/// A capability that is missing or wrong.
const NO_CAPABILITY: Error = Error::InvalidArgument(Argument::Capability);

/// Returns the programs that the server watches.
fn watched(root: &StandIn<RootStandIn>) -> Vec<u64> {
    let watched = root.server().watched(ProgramNumber::new(SERVER).unwrap());
    watched.into_iter().map(ProgramNumber::get).collect()
}

/// The example at the end of the page.
#[test]
fn the_example_of_the_page() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    let notification = listen(&server, 12);
    assert_eq!(server.signals(notification), 1);
    assert_eq!(next_key(&server, 12), Ok(None));
    // Ctrl, `c`, both let go, Up.
    chip.send(&[0x1d, 0x2e, 0xae, 0x9d, 0xe0, 0x48, 0xe0, 0xc8]);
    run(&server, &chip);
    assert!((2..=3).contains(&server.signals(notification)));
    assert_eq!(all_keys(&server, 12), [0x2_0000_0063, 0x11_0001]);
}

#[test]
fn it_describes_itself_to_everybody() {
    let root = StandIn::root();
    let server = start(&root, &Imitation::ready());
    let version = VERSION;
    let answer = server.client(12).ask(Request::Describe);
    assert_eq!(answer, Ok(Answer::Describe { version }));
    assert!(watched(&root).is_empty());
}

#[test]
fn it_refuses_what_it_does_not_know() {
    let root = StandIn::root();
    let server = start(&root, &Imitation::ready());
    // There is no buffer.
    for operation in [1, 2, 15, 19, u16::MAX] {
        let message = Message::request(NUMBER, operation, [1; 4]);
        let answer = server.message(12, message);
        assert_eq!(answer, Some(Error::UnknownOperation.encode()));
    }
}

#[test]
fn words_that_are_not_used_must_be_zero() {
    let root = StandIn::root();
    let server = start(&root, &Imitation::ready());
    let unused = Error::InvalidArgument(Argument::Unused).encode();
    for (operation, used) in [(0, 0), (16, 0), (17, 0), (18, 2)] {
        for word in used..4 {
            let mut message = Message::request(NUMBER, operation, [0; 4]);
            message.words[word] = 1;
            // This counts before a missing capability, and before the question who asks.
            assert_eq!(server.message(12, message), Some(unused));
        }
    }
}

#[test]
fn only_the_client_gets_keys() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    chip.send(&[0x1e]);
    run(&server, &chip);
    assert_eq!(next_key(&server, 12), refused(Error::NotAllowed));
    // What was pressed before is still there.
    listen(&server, 12);
    assert_eq!(next_key(&server, 13), refused(Error::NotAllowed));
    assert_eq!(all_keys(&server, 12), [0x61]);
}

#[test]
fn there_is_one_client() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    let first = listen(&server, 12);
    let notification = server.notification();
    let listen_too = || server.client(13).ask(Request::Listen { notification });
    assert_eq!(listen_too(), refused(Error::LimitReached));
    assert_eq!(server.held(notification), 0);
    assert_eq!(watched(&root), [12]);
    // The first one has noticed nothing.
    chip.send(&[0x1e]);
    run(&server, &chip);
    assert_eq!(server.signals(first), 2);

    root.end(12);
    server.signal(1);
    assert_eq!(server.held(first), 0);
    assert_eq!(watched(&root), []);
    assert_eq!(listen_too(), Ok(Answer::Listen));
    assert_eq!(watched(&root), [13]);
}

/// A wrong capability counts before the question who the client is.
#[test]
fn listen_needs_a_notification() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    let without = Message::request(NUMBER, 16, [0; 4]);
    let wrong = |client| {
        assert_eq!(
            server.message(client, without),
            Some(NO_CAPABILITY.encode())
        );
        let notification = server.capability();
        let answer = server.client(client).ask(Request::Listen { notification });
        assert_eq!(answer, refused(NO_CAPABILITY));
        assert_eq!(server.held(notification), 0);
    };
    wrong(12);
    assert_eq!(watched(&root), []);
    assert_eq!(next_key(&server, 12), refused(Error::NotAllowed));

    let first = listen(&server, 12);
    wrong(12);
    wrong(13);
    // The older one stays.
    chip.send(&[0x1e]);
    run(&server, &chip);
    assert_eq!(server.signals(first), 2);
}

#[test]
fn a_second_notification_replaces_the_first() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    let first = listen(&server, 12);
    let second = listen(&server, 12);
    assert_eq!((server.held(first), server.held(second)), (0, 1));
    chip.send(&[0x1e]);
    run(&server, &chip);
    assert_eq!((server.signals(first), server.signals(second)), (1, 2));
}

#[test]
fn a_client_can_take_its_notification_back() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    let first = listen(&server, 12);
    server.revoke(first);
    chip.send(&[0x1e, 0x9e, 0x30]);
    run(&server, &chip);
    // It is still the client.
    assert_eq!(all_keys(&server, 12), [0x61, 0x62]);
    let second = listen(&server, 12);
    chip.send(&[0x2e]);
    run(&server, &chip);
    assert_eq!(server.signals(second), 2);
}

#[test]
fn a_client_that_has_ended_is_refused() {
    let root = StandIn::root();
    let server = start(&root, &Imitation::ready());
    root.end(12);
    let notification = server.notification();
    let answer = server.client(12).ask(Request::Listen { notification });
    assert_eq!(answer, refused(Error::Gone));
    assert_eq!(server.held(notification), 0);
    listen(&server, 13);
}

/// Letting a key go, or pressing Shift, is no event.
#[test]
fn it_signals_only_for_keys() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    let notification = listen(&server, 12);
    for (bytes, signals) in [
        (&[0x2a][..], 1),
        (&[0x1e], 2),
        (&[0x9e], 2),
        (&[0xe0], 2),
        (&[0x48], 3),
    ] {
        chip.send(bytes);
        run(&server, &chip);
        assert_eq!(server.signals(notification), signals, "{bytes:x?}");
    }
}

#[test]
fn it_keeps_64_keys() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    listen(&server, 12);
    chip.send(&[0x1e; MAX_KEYS - 1]);
    chip.send(&[0x30, 0x2e, 0x20]);
    run(&server, &chip);
    let mut expected = vec![0x61; MAX_KEYS - 1];
    // `c` and `d` are lost.
    expected.push(0x62);
    assert_eq!(all_keys(&server, 12), expected);
    // Then there is room again.
    chip.send(&[0x12]);
    run(&server, &chip);
    assert_eq!(all_keys(&server, 12), [0x65]);
}

/// The way in which the screen server asks.
#[test]
fn a_program_finds_it_by_its_name() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    let network = Network::new(&root);
    let name = Name::new(SERVICE).unwrap();
    network.add(SERVER, name, &server).unwrap();
    let links = Links::new(network.root(12));
    let link = links.get(name).unwrap();
    let notification = server.notification();
    let answer = link.ask(&Request::Listen { notification });
    assert_eq!(answer, Ok(Answer::Listen));
    chip.send(&[0x1e]);
    run(&server, &chip);
    let answer = link.ask(&Request::NextKey);
    let key = Key::from_number(0x61);
    assert_eq!(answer, Ok(Answer::NextKey { key }));

    network.end(12);
    assert_eq!(next_key(&server, 12), refused(Error::NotAllowed));
    assert_eq!(server.held(notification), 0);
    assert_eq!(Request::NextKey.encode().words, [0; 4]);
}
