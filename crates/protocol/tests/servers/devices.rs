//! `docs/spec/keyboard.md`, `docs/spec/clock.md` and `docs/spec/power.md`.

use proptest::prelude::*;
use protocol::clock::{self, Moment};
use protocol::keyboard::{self, Key, KeyCode, Special};
use protocol::power;
use protocol::{Argument, Error, Failure, Message, TypedAnswer, TypedRequest};

use crate::{SLOT, check, check_malformed, check_needs_capability, check_unknown, message, wrong};

#[test]
fn keyboard_messages_are_those_of_the_page() {
    use keyboard::{Answer, Request};

    let version = keyboard::VERSION;
    let describe = Answer::Describe { version };
    check(
        Request::Describe,
        message(0x9_0000, [0; 4]),
        0,
        describe,
        [9, 2, 0, 0],
        2,
    );
    let sent = Message {
        capability: Some(SLOT),
        ..message(0x9_0010, [0; 4])
    };
    check(
        Request::Listen { notification: SLOT },
        sent,
        0,
        Answer::Listen,
        [0; 4],
        0,
    );
    // The keys of the example.
    let ctrl_c = Key {
        ctrl: true,
        ..Key::new(KeyCode::Character('c'))
    };
    let up = Key::new(KeyCode::Special(Special::Up));
    for (key, number) in [
        (Some(ctrl_c), 0x2_0000_0063),
        (Some(up), 0x11_0001),
        (None, 0),
    ] {
        let sent = message(0x9_0011, [0; 4]);
        check(
            Request::NextKey,
            sent,
            0,
            Answer::NextKey { key },
            [number, 0, 0, 0],
            1,
        );
    }
    // The keys of the example, and the highest one.
    for (usage, is_down) in [(0xe1, true), (0x04, true), (0x04, false), (0xff, true)] {
        let words = [usage.into(), is_down.into(), 0, 0];
        let key = Request::Key { usage, is_down };
        check(key, message(0x9_0012, words), 2, Answer::Key, [0; 4], 0);
    }
    for (words, argument) in [
        ([0x100, 2, 1, 0], Argument::Unused),
        ([0, 0, 0, 1], Argument::Unused),
        ([0x100, 2, 0, 0], Argument::Word1),
        ([u64::MAX, 0, 0, 0], Argument::Word1),
        ([0xff, 2, 0, 0], Argument::Word2),
        ([4, u64::MAX, 0, 0], Argument::Word2),
    ] {
        let decoded = Request::decode(&message(0x9_0012, words));
        assert_eq!(decoded, wrong(argument), "{words:x?}");
    }
    check_needs_capability::<Request>(0x9_0010);
    check_unknown::<Request>(&[0, 0x8_0010, 0x9_0001, 0x9_000f, 0x9_0013, 0x1_0009_0010]);
}

/// "Request | The number of the key | 1 if it was pressed, 0 if it was let go | 0 | 0", and an
/// answer without words. The page names the numbers of its example too.
#[test]
fn keys_from_other_drivers_are_those_of_the_page() {
    use keyboard::{Answer, KEY, Request};

    assert_eq!(KEY, 18);
    for usage in 0..=u8::MAX {
        for (is_down, second) in [(false, 0), (true, 1)] {
            let sent = message(0x9_0012, [usage.into(), second, 0, 0]);
            let request = Request::Key { usage, is_down };
            check(request, sent, 2, Answer::Key, [0; 4], 0);
        }
    }
}

/// "Errors, in order: the number is above 255: `InvalidArgument` with 1. Word 2 is above 1: 2."
/// A word that is not used counts before both.
#[test]
fn wrong_keys_from_other_drivers() {
    use Argument::{Unused, Word1, Word2};

    for (words, argument) in [
        ([256, 0, 0, 0], Word1),
        ([256, 1, 0, 0], Word1),
        ([256, 2, 0, 0], Word1),
        // The lowest 8 bits are a good number, and so are the lowest 32.
        ([0x104, 1, 0, 0], Word1),
        ([1 << 32 | 4, 1, 0, 0], Word1),
        ([u64::MAX, u64::MAX, 0, 0], Word1),
        ([0, 2, 0, 0], Word2),
        ([255, 2, 0, 0], Word2),
        ([4, 0x101, 0, 0], Word2),
        ([4, 1 << 32, 0, 0], Word2),
        ([4, 1 << 32 | 1, 0, 0], Word2),
        ([4, u64::MAX, 0, 0], Word2),
        ([256, 2, 1, 0], Unused),
        ([256, 2, 0, 1], Unused),
        ([4, 1, 1 << 63, 0], Unused),
    ] {
        let decoded = keyboard::Request::decode(&message(0x9_0012, words));
        assert_eq!(decoded, wrong(argument), "{words:x?}");
    }
}

#[test]
fn keys_have_the_numbers_of_the_page() {
    let special = [
        (Special::Up, 0x11_0001),
        (Special::Down, 0x11_0002),
        (Special::Left, 0x11_0003),
        (Special::Right, 0x11_0004),
        (Special::Home, 0x11_0005),
        (Special::End, 0x11_0006),
        (Special::PageUp, 0x11_0007),
        (Special::PageDown, 0x11_0008),
        (Special::Insert, 0x11_0009),
        (Special::Delete, 0x11_000a),
        (Special::F1, 0x11_0011),
        (Special::F2, 0x11_0012),
        (Special::F3, 0x11_0013),
        (Special::F4, 0x11_0014),
        (Special::F5, 0x11_0015),
        (Special::F6, 0x11_0016),
        (Special::F7, 0x11_0017),
        (Special::F8, 0x11_0018),
        (Special::F9, 0x11_0019),
        (Special::F10, 0x11_001a),
        (Special::F11, 0x11_001b),
        (Special::F12, 0x11_001c),
    ];
    for (code, number) in special {
        let key = Key::new(KeyCode::Special(code));
        assert_eq!(
            (key.number(), Key::from_number(number)),
            (number, Some(key))
        );
    }
    // No other number from here on is a key.
    let found = (0x11_0000..0x12_0000).filter(|number| Key::from_number(*number).is_some());
    assert_eq!(found.count(), special.len());

    let key = Key {
        shift: true,
        alt: true,
        ..Key::new(KeyCode::Character('A'))
    };
    assert_eq!(key.number(), 0x5_0000_0041);
    // Nothing, and Ctrl without a key, a number that is no character, and an unknown bit.
    for wrong in [0, 1 << 33, 0xd800, 1 << 35 | 0x61, 1 << 63 | 0x61] {
        assert_eq!(Key::from_number(wrong), None, "{wrong:x}");
    }
}

#[test]
fn clock_messages_are_those_of_the_page() {
    use clock::{Answer, Request};

    let version = clock::VERSION;
    let describe = Answer::Describe { version };
    check(
        Request::Describe,
        message(0xa_0000, [0; 4]),
        0,
        describe,
        [10, 2, 0, 0],
        2,
    );
    let moment = Moment::new(1_782_604_800, 250_000_000).unwrap();
    let words = [1_782_604_800, 250_000_000, 0, 0];
    check(
        Request::Now,
        message(0xa_0010, [0; 4]),
        0,
        Answer::Now(moment),
        words,
        2,
    );
    for milliseconds in [0, 1_500, u32::MAX] {
        let words = [milliseconds.into(), 0, 0, 0];
        let sleep = Request::Sleep { milliseconds };
        check(sleep, message(0xa_0011, words), 1, Answer::Sleep, [0; 4], 0);
        let alarm = Request::Alarm { milliseconds };
        check(alarm, message(0xa_0013, words), 1, Answer::Alarm, [0; 4], 0);
    }
    let sent = Message {
        capability: Some(SLOT),
        ..message(0xa_0012, [0; 4])
    };
    check(
        Request::Listen { notification: SLOT },
        sent,
        0,
        Answer::Listen,
        [0; 4],
        0,
    );

    for label in [0xa_0011, 0xa_0013] {
        let decoded = Request::decode(&message(label, [1 << 32, 0, 0, 0]));
        assert_eq!(decoded, wrong(Argument::Word1));
    }
    check_needs_capability::<Request>(0xa_0012);
    check_unknown::<Request>(&[0, 0x9_0010, 0xa_0001, 0xa_000f, 0xa_0016, 0x1_000a_0010]);
    check_malformed(
        &Request::Now,
        &[[0, 1_000_000_000, 0, 0], [0, 1 << 32, 0, 0]],
    );
}

#[test]
fn power_messages_are_those_of_the_page() {
    use power::{Answer, Request};

    let version = power::VERSION;
    let describe = Answer::Describe { version };
    check(
        Request::Describe,
        message(0xb_0000, [0; 4]),
        0,
        describe,
        [11, 2, 0, 0],
        2,
    );
    for (request, label) in [(Request::Restart, 0xb_0010), (Request::SwitchOff, 0xb_0011)] {
        let sent = message(label, [0; 4]);
        assert_eq!(request.encode(), sent);
        assert_eq!(Request::decode(&sent), Ok(request));
        let decoded = Request::decode(&message(label, [0, 0, 1, 0]));
        assert_eq!(decoded, wrong(Argument::Unused));
        let decoded = Answer::decode(&request, &Error::NotFound.encode());
        assert_eq!(decoded, Err(Failure::Error(Error::NotFound)));
        // Afterwards, nobody is there to say that it has worked.
        check_malformed(&request, &[[0; 4]]);
    }
    check_unknown::<Request>(&[0, 0xa_0010, 0xb_0001, 0xb_000f, 0xb_0012, 0x1_000b_0010]);
}

#[test]
fn constants_are_those_of_the_pages() {
    let numbers = [keyboard::NUMBER, clock::NUMBER, power::NUMBER].map(|number| number.get());
    assert_eq!(numbers, [9, 10, 11]);
    let versions = [keyboard::VERSION, clock::VERSION, power::VERSION];
    assert_eq!(versions.map(|version| version.get()), [2, 2, 2]);
    let services = [keyboard::SERVICE, clock::SERVICE, power::SERVICE];
    assert_eq!(services, ["keyboard", "clock", "power"]);
    let ports = keyboard::FIRST_PORT..keyboard::FIRST_PORT + keyboard::PORT_COUNT;
    assert_eq!(
        (ports, keyboard::INTERRUPT, keyboard::MAX_KEYS),
        (0x60..0x65, 1, 64)
    );
    assert_eq!(keyboard::MAX_CALLERS, 8);
    let ports = clock::FIRST_PORT..clock::FIRST_PORT + clock::PORT_COUNT;
    assert_eq!((ports, clock::INTERRUPT), (0x70..0x72, 176));
    assert_eq!((clock::MAX_SLEEPING, clock::MAX_LISTENING), (30, 64));
    assert_eq!(power::PORT, 0xcf9);
}

proptest! {
    #[test]
    fn a_number_that_is_a_key_stays_the_same(code in 0_u64..0x11_0020, held in 0_u64..16) {
        let number = held << 32 | code;
        if let Some(key) = Key::from_number(number) {
            prop_assert_eq!(key.number(), number);
        } else {
            let has_no_key = held >= 8 || code == 0 || (0xd800..0xe000).contains(&code);
            prop_assert!(has_no_key || code >= 0x11_0000);
        }
    }
}

#[test]
fn time_zones_are_never_negative_in_a_message() {
    use clock::{Answer, Request, Zone};

    for (minutes, word) in [(60, 1_500), (0, 1_440), (-720, 720), (840, 2_280)] {
        let zone = Zone::new(minutes).unwrap();
        let sent = message(0xa_0014, [0; 4]);
        check(
            Request::Zone,
            sent,
            0,
            Answer::Zone(zone),
            [word, 0, 0, 0],
            1,
        );
        let sent = message(0xa_0015, [word, 0, 0, 0]);
        check(Request::SetZone(zone), sent, 1, Answer::SetZone, [0; 4], 0);
    }
    for word in [0, 719, 2_281, u64::MAX] {
        let sent = message(0xa_0015, [word, 0, 0, 0]);
        assert_eq!(Request::decode(&sent), wrong(Argument::Word1));
        check_malformed(&Request::Zone, &[[word, 0, 0, 0]]);
    }
}
