//! Tests of `switch_off` in the protocol of the power server, against `docs/spec/power.md`, and
//! of `power_off`, `kernel_text` and `give_more_ports` in that of the root program, against
//! `docs/spec/process-server.md`.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

use proptest::prelude::*;
use protocol::programs::{self, Answer, PortRange, PowerOff, Request};
use protocol::{Argument, Error, Failure, Message, TypedAnswer, TypedRequest, power};

const SWITCH_OFF: u64 = 0xb_0011;
const POWER_OFF: u64 = 0x2_0034;
const KERNEL_TEXT: u64 = 0x2_0035;
const GIVE_MORE_PORTS: u64 = 0x2_0036;

const fn message(label: u64, words: [u64; 4]) -> Message {
    Message {
        label,
        words,
        capability: None,
    }
}

fn give_more_ports(program: u64, first: u64, count: u64) -> Request {
    Request::GiveMorePorts {
        program,
        ports: PortRange::new(first, count).unwrap(),
    }
}

/// What QEMU says: port 0x604 with the number 0, and 2 for the command port 0xb2.
const QEMU: PowerOff = PowerOff {
    control_a: 0x604,
    kind_a: 0,
    control_b: 0,
    kind_b: 0,
    command: 0xb2,
    enable: 2,
};

#[test]
fn the_versions_are_those_of_the_pages() {
    assert_eq!((power::NUMBER.get(), power::VERSION.get()), (11, 2));
    assert_eq!((programs::NUMBER.get(), programs::VERSION.get()), (2, 9));
    let version = power::VERSION;
    let answer = power::Answer::Describe { version };
    assert_eq!(answer.encode(), message(0, [11, 2, 0, 0]));
    let version = programs::VERSION;
    let answer = Answer::Describe { version };
    assert_eq!(answer.encode(), message(0, [2, 9, 0, 0]));
}

#[test]
fn switch_off_uses_no_word() {
    let request = power::Request::SwitchOff;
    let sent = message(SWITCH_OFF, [0; 4]);
    assert_eq!(request.encode(), sent);
    assert_eq!(power::Request::decode(&sent), Ok(request));
    for word in 0..4 {
        for value in [1, u64::MAX] {
            let mut words = [0; 4];
            words[word] = value;
            let decoded = power::Request::decode(&message(SWITCH_OFF, words));
            assert_eq!(decoded, Err(Error::InvalidArgument(Argument::Unused)));
        }
    }
    // The power server has no buffer, and no operation after this one.
    for label in [0xb_0001, 0xb_000f, 0xb_0012, 0x1_000b_0011, 0xc_0011] {
        let decoded = power::Request::decode(&message(label, [0; 4]));
        assert_eq!(decoded, Err(Error::UnknownOperation), "{label:x}");
    }
}

/// If it works, the computer is off. So only an error can be true.
#[test]
fn nothing_reports_that_switch_off_has_succeeded() {
    let request = power::Request::SwitchOff;
    for words in [[0; 4], [1, 0, 0, 0], [11, 2, 0, 0]] {
        let decoded = power::Answer::decode(&request, &message(0, words));
        assert_eq!(decoded, Err(Failure::Malformed), "{words:?}");
    }
    for error in [Error::NotFound, Error::Gone] {
        let decoded = power::Answer::decode(&request, &error.encode());
        assert_eq!(decoded, Err(Failure::Error(error)));
    }
}

#[test]
fn the_three_requests_have_the_numbers_of_the_page() {
    for (request, sent) in [
        (Request::PowerOff, message(POWER_OFF, [0; 4])),
        (
            Request::KernelText { place: 0 },
            message(KERNEL_TEXT, [0; 4]),
        ),
        (
            Request::KernelText { place: 24 },
            message(KERNEL_TEXT, [24, 0, 0, 0]),
        ),
        (
            Request::KernelText { place: 2_048 },
            message(KERNEL_TEXT, [2_048, 0, 0, 0]),
        ),
        (
            give_more_ports(9, 0x604, 2),
            message(GIVE_MORE_PORTS, [9, 0x604, 2, 0]),
        ),
        (
            give_more_ports(u64::MAX, 0, 65_536),
            message(GIVE_MORE_PORTS, [u64::MAX, 0, 65_536, 0]),
        ),
        (
            give_more_ports(0, 65_535, 1),
            message(GIVE_MORE_PORTS, [0, 65_535, 1, 0]),
        ),
    ] {
        assert_eq!(request.encode(), sent);
        assert_eq!(Request::decode(&sent), Ok(request));
    }
}

#[test]
fn every_wrong_word_gives_its_number() {
    for (label, words, number) in [
        (POWER_OFF, [1, 0, 0, 0], 0),
        (POWER_OFF, [0, 1, 0, 0], 0),
        (POWER_OFF, [0, 0, 1, 0], 0),
        (POWER_OFF, [0, 0, 0, u64::MAX], 0),
        (KERNEL_TEXT, [2_049, 0, 0, 0], 1),
        (KERNEL_TEXT, [1 << 32, 0, 0, 0], 1),
        (KERNEL_TEXT, [u64::MAX, 0, 0, 0], 1),
        (KERNEL_TEXT, [0, 1, 0, 0], 0),
        (KERNEL_TEXT, [0, 0, 1, 0], 0),
        (KERNEL_TEXT, [0, 0, 0, 1], 0),
        // A word that is not used counts first.
        (KERNEL_TEXT, [2_049, 0, 0, 1], 0),
        (GIVE_MORE_PORTS, [9, 0x1_0000, 1, 0], 2),
        (GIVE_MORE_PORTS, [9, u64::MAX, 1, 0], 2),
        (GIVE_MORE_PORTS, [9, 0x604, 0, 0], 3),
        (GIVE_MORE_PORTS, [9, 0xffff, 2, 0], 3),
        (GIVE_MORE_PORTS, [9, 1, u64::MAX, 0], 3),
        // The first wrong one counts.
        (GIVE_MORE_PORTS, [9, 0x1_0000, 0, 0], 2),
        (GIVE_MORE_PORTS, [9, 0x1_0000, 0, 1], 0),
        (GIVE_MORE_PORTS, [9, 0x604, 2, 1], 0),
    ] {
        let decoded = Request::decode(&message(label, words));
        let error = decoded.unwrap_err().encode();
        // The label of `InvalidArgument`, and which word it is.
        let expected = Error::InvalidArgument(Argument::Word1).encode().label;
        assert_eq!((error.label, error.words), (expected, [number, 0, 0, 0]));
    }
    // `may_connect` is the last operation, so none comes after it.
    let decoded = Request::decode(&message(0x2_0039, [0; 4]));
    assert_eq!(decoded, Err(Error::UnknownOperation));
}

#[test]
fn the_answer_to_power_off_has_the_words_of_the_page() {
    let all = PowerOff {
        control_a: 0x1804,
        kind_a: 7,
        // The last port that has a second byte behind it.
        control_b: 0xfffe,
        kind_b: 5,
        command: 0xb2,
        enable: 0xff,
    };
    let no_command = PowerOff {
        command: 0,
        enable: 0,
        ..all
    };
    for (power_off, words) in [
        (None, [0; 4]),
        // The three numbers of the example on the page of the power server.
        (Some(QEMU), [1_540, 0, 131_250, 0]),
        (Some(all), [0x7_1804, 0x5_fffe, 0xff_00b2, 0]),
        (Some(no_command), [0x7_1804, 0x5_fffe, 0, 0]),
    ] {
        let answer = Answer::PowerOff(power_off);
        assert_eq!(answer.encode(), message(0, words));
        let decoded = Answer::decode(&Request::PowerOff, &message(0, words));
        assert_eq!(decoded, Ok(answer));
        assert_eq!(power_off.map_or([0; 4], PowerOff::words), words);
    }
    for words in [
        // Word 4 is not used.
        [1_540, 0, 131_250, 1],
        [0, 0, 0, 1],
        // Each number for a port has 8 bits at most.
        [1_540 + (1 << 24), 0, 0, 0],
        [1_540, 1 << 24, 0, 0],
        [1_540, 0, 1 << 24, 0],
        [u64::MAX, 0, 0, 0],
    ] {
        let decoded = Answer::decode(&Request::PowerOff, &message(0, words));
        assert_eq!(decoded, Err(Failure::Malformed), "{words:x?}");
    }
}

/// Makes an answer to `kernel_text` with this text.
fn piece(text: &[u8]) -> Answer {
    let mut bytes = [0; 24];
    bytes[..text.len()].copy_from_slice(text);
    Answer::KernelText {
        length: text.len(),
        bytes,
    }
}

#[test]
fn the_answer_to_kernel_text_has_the_words_of_the_page() {
    let request = Request::KernelText { place: 0 };
    for (text, words) in [
        (&b""[..], [0; 4]),
        (b"h", [1, 0x68, 0, 0]),
        (b"hyle: 1\n", [8, 0x0a31_203a_656c_7968, 0, 0]),
        (b"hyle: 12\n", [9, 0x3231_203a_656c_7968, 0x0a, 0]),
        (
            b"abcdefghijklmnopqrstuvwx",
            [
                24,
                0x6867_6665_6463_6261,
                0x706f_6e6d_6c6b_6a69,
                0x7877_7675_7473_7271,
            ],
        ),
    ] {
        let answer = piece(text);
        assert_eq!(answer.encode(), message(0, words));
        assert_eq!(Answer::decode(&request, &message(0, words)), Ok(answer));
    }
    for words in [
        // More bytes than there is room for.
        [25, 1, 1, 1],
        [u64::MAX, 1, 1, 1],
        // Whole words that are not used.
        [0, 1, 0, 0],
        [8, 1, 1, 0],
        [16, 1, 1, 1],
    ] {
        let decoded = Answer::decode(&request, &message(0, words));
        assert_eq!(decoded, Err(Failure::Malformed), "{words:?}");
    }
}

#[test]
fn the_answer_to_give_more_ports_is_empty() {
    let request = give_more_ports(9, 0x604, 2);
    let answer = Answer::GiveMorePorts;
    assert_eq!(answer.encode(), message(0, [0; 4]));
    assert_eq!(Answer::decode(&request, &message(0, [0; 4])), Ok(answer));
    for word in 0..4 {
        let mut words = [0; 4];
        words[word] = 1;
        let decoded = Answer::decode(&request, &message(0, words));
        assert_eq!(decoded, Err(Failure::Malformed));
    }
}

#[test]
fn every_error_is_an_answer() {
    for request in [
        Request::PowerOff,
        Request::KernelText { place: 0 },
        give_more_ports(9, 0x604, 2),
    ] {
        for error in [Error::NotAllowed, Error::NotFound, Error::LimitReached] {
            let decoded = Answer::decode(&request, &error.encode());
            assert_eq!(decoded, Err(Failure::Error(error)));
        }
    }
}

proptest! {
    #[test]
    fn what_was_encoded_can_be_decoded(
        control_a in 1_u16..,
        kinds in (0_u8..=7, 0_u8..=7),
        control_b in prop_oneof![Just(0), 1_u16..],
        command in prop_oneof![Just(0), 1_u16..],
        enable: u8,
        text in proptest::collection::vec(any::<u8>(), 0..=24),
    ) {
        // Without a port, there is no number for it.
        let power_off = PowerOff {
            control_a,
            kind_a: kinds.0,
            control_b,
            kind_b: if control_b == 0 { 0 } else { kinds.1 },
            command,
            enable: if command == 0 { 0 } else { enable },
        };
        let answer = Answer::PowerOff(Some(power_off));
        prop_assert_eq!(Answer::decode(&Request::PowerOff, &answer.encode()), Ok(answer));

        let answer = piece(&text);
        let request = Request::KernelText { place: 0 };
        prop_assert_eq!(Answer::decode(&request, &answer.encode()), Ok(answer));
    }

    /// Every message is checked like the page says.
    #[test]
    fn random_requests_are_checked_like_the_page(
        operation in 0x34_u64..=0x36,
        words in proptest::array::uniform4(prop_oneof![
            4 => Just(0),
            2 => 0_u64..3_000,
            2 => 65_530_u64..65_540,
            1 => any::<u64>(),
        ]),
    ) {
        let [first, second, third, fourth] = words;
        let wrong = match operation {
            0x34 if words != [0; 4] => Some(Argument::Unused),
            0x35 if [second, third, fourth] != [0; 3] => Some(Argument::Unused),
            0x35 if first > 2_048 => Some(Argument::Word1),
            0x36 if fourth != 0 => Some(Argument::Unused),
            0x36 if second > 65_535 => Some(Argument::Word2),
            0x36 if third == 0 || third > 65_536 - second => Some(Argument::Word3),
            _ => None,
        };
        let sent = message(0x2_0000 + operation, words);
        match (Request::decode(&sent), wrong) {
            (Ok(request), None) => prop_assert_eq!(request.encode(), sent),
            (decoded, Some(wrong)) => {
                prop_assert_eq!(decoded, Err(Error::InvalidArgument(wrong)));
            }
            (decoded, None) => prop_assert!(false, "{:?}", decoded),
        }
    }
}
