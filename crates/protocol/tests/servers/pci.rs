//! `docs/spec/pci.md`.

use proptest::prelude::*;
use protocol::pci::{Answer, Device, NO_MESSAGES, Place, Request, Setting, VERSION, Width};
use protocol::{Argument, TypedRequest};

use crate::{check, check_malformed, check_unknown, message, program, wrong};

/// `00:03.0`, as in the example.
const PLACE: Place = Place(0x18);

/// The highest address that a message can have.
const HIGHEST: u64 = u64::MAX - 3;

/// Lets a device send this message, or those of its own table if the address is 0.
const fn switch_on(address: u64, value: u16) -> Request {
    Request::SwitchOn { address, value }
}

#[test]
fn messages_are_those_of_the_page() {
    let describe = Answer::Describe { version: VERSION };
    let next = Request::NextDevice { from: Place(1) };
    let disk = Answer::NextDevice(Some(Device {
        place: PLACE,
        maker: 0x1af4,
        model: 0x1042,
        class: 0x01_0000,
    }));
    let area = Request::Area {
        place: PLACE,
        number: 4,
    };
    let registers = Answer::Area {
        address: 0xc000_0000,
        size: 16_384,
    };
    let hand_over = Request::HandOver {
        place: PLACE,
        program: program(7),
    };
    let take_back = Request::TakeBack { place: PLACE };
    let read = Request::ReadSetting(Setting::new(0, Width::Two).unwrap());
    let maker = Answer::ReadSetting { value: 0x1af4 };
    let [table, message_32, message_64] = [(0, 0), (0xfee0_0000, 0), (!3, 0xffff)]
        .map(|(address, value)| Request::SwitchOn { address, value });
    // The request, its label, its words and how many it uses. The same for the answer.
    #[rustfmt::skip]
    let all = [
        (Request::Describe, 0, [0, 0], 0, describe, [12, 2, 0, 0], 2),
        (next, 16, [1, 0], 1, disk, [1, 0x18, 0x1042_1af4, 0x01_0000], 4),
        (next, 16, [1, 0], 1, Answer::NextDevice(None), [0; 4], 0),
        (area, 17, [0x18, 4], 2, registers, [0xc000_0000, 16_384, 0, 0], 2),
        (hand_over, 18, [0x18, 7], 2, Answer::HandOver, [0; 4], 0),
        (take_back, 19, [0x18, 0], 1, Answer::TakeBack, [0; 4], 0),
        (read, 20, [0, 2], 2, maker, [0x1af4, 0, 0, 0], 1),
        (table, 21, [0, 0], 2, Answer::SwitchOn, [0; 4], 0),
        (message_32, 21, [0xfee0_0000, 0], 2, Answer::SwitchOn, [0; 4], 0),
        (message_64, 21, [!3, 0xffff], 2, Answer::SwitchOn, [0; 4], 0),
        (switch_on(0, 0), 21, [0, 0], 2, Answer::SwitchOn, [0; 4], 0),
        (switch_on(0xfee0_1000, 0x81), 21, [0xfee0_1000, 0x81], 2, Answer::SwitchOn, [0; 4], 0),
        (switch_on(4, 0), 21, [4, 0], 2, Answer::SwitchOn, [0; 4], 0),
        (switch_on(HIGHEST, 0xffff), 21, [HIGHEST, 0xffff], 2, Answer::SwitchOn, [0; 4], 0),
    ];
    for (request, operation, [first, second], used, answer, words, results) in all {
        let sent = message(0xc_0000 + operation, [first, second, 0, 0]);
        check(request, sent, used, answer, words, results);
    }
    check_unknown::<Request>(&[0, 0xb_0010, 0xc_0001, 0xc_000f, 0xc_0016, 0x1_000c_0010]);
    assert_eq!(NO_MESSAGES.number(), 100);
}

#[test]
fn wrong_arguments_count_from_word_1_on() {
    use Argument::{Word1, Word2};

    for (operation, words, argument) in [
        (16, [0x1_0000, 0], Word1),
        (17, [0x1_0000, 6], Word1),
        (17, [0xffff, 6], Word2),
        (17, [0, u64::MAX], Word2),
        (18, [0x1_0000, 0], Word1),
        // `init` gets no device.
        (18, [0, 0], Word2),
        (18, [0, 1], Word2),
        (18, [0, 1 << 48], Word2),
        (19, [0x1_0000, 0], Word1),
        // Too high counts first, then the width, and then whether both fit.
        (20, [4_096, 3], Word1),
        (20, [1, 0], Word2),
        (20, [1, 3], Word2),
        (20, [1, 8], Word2),
        (20, [1, 2], Word1),
        (20, [2, 4], Word1),
        // The address counts first. Without one, there is no value either.
        (21, [1, 0x1_0000], Word1),
        (21, [0xfee0_0002, 0], Word1),
        (21, [u64::MAX, 0], Word1),
        (21, [0xfee0_0000, 0x1_0000], Word2),
        (21, [4, u64::MAX], Word2),
        (21, [0, 1], Word2),
        // No multiple of 4 counts first, then a value that is too high or has no address.
        (21, [1, 0], Word1),
        (21, [2, 0x1_0000], Word1),
        (21, [0xfee0_1003, 0x81], Word1),
        (21, [u64::MAX, u64::MAX], Word1),
        (21, [0xfee0_1000, 0x1_0000], Word2),
        (21, [0xfee0_1000, 1 << 32 | 0x81], Word2),
        (21, [0xfee0_1000, u64::MAX], Word2),
        (21, [0, 1], Word2),
        (21, [0, 0xffff], Word2),
        (21, [0, 0x1_0000], Word2),
    ] {
        let [first, second] = words;
        let sent = message(0xc_0000 + operation, [first, second, 0, 0]);
        assert_eq!(Request::decode(&sent), wrong(argument), "{sent:x?}");
    }
}

#[test]
fn answers_that_break_the_protocol_are_noticed() {
    let next = Request::NextDevice { from: PLACE };
    let answers = [
        // Before the place, too high a place, too much in word 3, and a class with 25 bits.
        [1, 0x17, 1, 0],
        [1, 0x1_0000, 1, 0],
        [1, 0x18, 1 << 32, 0],
        [1, 0x18, 1, 1 << 24],
        // Neither yes nor no, and a no with something else.
        [2, 0x18, 1, 0],
        [0, 0x18, 0, 0],
    ];
    check_malformed(&next, &answers);
    for (width, first) in [
        (Width::One, 1 << 8),
        (Width::Two, 1 << 16),
        (Width::Four, 1 << 32),
    ] {
        let read = Request::ReadSetting(Setting::new(0, width).unwrap());
        check_malformed(&read, &[[first, 0, 0, 0]]);
    }
}

proptest! {
    #[test]
    fn a_place_consists_of_three_numbers(number: u16) {
        let place = Place(number);
        let [bus, device, function] = [place.bus(), place.device(), place.function()].map(u16::from);
        prop_assert!(device < 32 && function < 8);
        prop_assert_eq!(bus * 256 + device * 8 + function, number);
    }
}
