//! Tests of the power server on any system. The ports are on paper, and restart nothing.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::RefCell;

use power::{Device, Mistake, PowerServer, Settings};
use proptest::prelude::*;
use protocol::power::{Answer, Request, VERSION};
use protocol::programs::{ClockRate, PowerOff};
use protocol::{Argument, Error, Failure, TypedRequest};
use runtime::stand_in::StandIn;

/// What the server has done with a port, and what the counter was then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    /// A byte for 0xcf9.
    Restart(u8, u64),
    /// 16 bits from this port.
    Read(u16, u64),
    /// 16 bits for this port.
    Write(u16, u16, u64),
    /// 8 bits for this port.
    Command(u16, u8, u64),
}

/// A computer on paper that never goes off.
#[derive(Debug, Default)]
struct Paper {
    accesses: Vec<Access>,
    /// What the counter says. It goes on by [`TICK`] whenever somebody looks.
    counter: u64,
    /// The two control ports with their values.
    controls: [(u16, u16); 2],
    /// How long the firmware takes to hand them over after a command. `None` for ever.
    delay: Option<u64>,
    /// When the first control port gets its bit 0.
    ready_at: Option<u64>,
}

/// How far the counter goes at each look.
const TICK: u64 = 1_000;

/// The server has one reference, and the test another one.
#[derive(Clone, Copy)]
struct Shared<'a>(&'a RefCell<Paper>);

impl Device for Shared<'_> {
    fn write(&mut self, value: u8) {
        let mut paper = self.0.borrow_mut();
        let access = Access::Restart(value, paper.counter);
        paper.accesses.push(access);
    }

    fn read_16(&mut self, port: u16) -> u16 {
        let mut paper = self.0.borrow_mut();
        let now = paper.counter;
        paper.accesses.push(Access::Read(port, now));
        if paper.ready_at.is_some_and(|ready| now >= ready) {
            paper.controls[0].1 |= 1;
        }
        let mut controls = paper.controls.iter();
        controls.find(|(one, _)| *one == port).unwrap().1
    }

    fn write_16(&mut self, port: u16, value: u16) {
        let mut paper = self.0.borrow_mut();
        let access = Access::Write(port, value, paper.counter);
        paper.accesses.push(access);
        let mut controls = paper.controls.iter_mut();
        controls.find(|(one, _)| *one == port).unwrap().1 = value;
    }

    fn write_8(&mut self, port: u16, value: u8) {
        let mut paper = self.0.borrow_mut();
        let access = Access::Command(port, value, paper.counter);
        paper.accesses.push(access);
        paper.ready_at = paper.delay.map(|delay| paper.counter + delay);
    }

    fn counter(&mut self) -> u64 {
        let mut paper = self.0.borrow_mut();
        paper.counter = paper.counter.wrapping_add(TICK);
        paper.counter
    }
}

const SECOND: u64 = 1_000_000;

const RATE: ClockRate = ClockRate {
    per_second: SECOND,
    is_steady: true,
};

const NOT_FOUND: Result<Answer, Failure> = Err(Failure::Error(Error::NotFound));

/// The numbers of QEMU.
const QEMU: PowerOff = PowerOff {
    control_a: 0x604,
    kind_a: 0,
    control_b: 0,
    kind_b: 0,
    command: 0xb2,
    enable: 2,
};

/// Asks once, and returns what has happened with the ports, and when the answer came.
fn ask(paper: Paper, power_off: Option<PowerOff>, request: Request) -> (Vec<Access>, u64) {
    let paper = RefCell::new(paper);
    let server = PowerServer::new(Shared(&paper), RATE, power_off);
    let server = StandIn::new(server);
    assert_eq!(server.client(40).ask(request), NOT_FOUND);
    drop(server);
    let paper = paper.into_inner();
    (paper.accesses, paper.counter)
}

#[test]
fn it_writes_two_values_and_waits_for_a_tenth_of_a_second() {
    // The counter can also start again at 0 in the middle.
    let counter = u64::MAX - 5_000;
    let paper = Paper {
        counter,
        ..Paper::default()
    };
    // This computer has no such port.
    let (accesses, end) = ask(paper, Some(QEMU), Request::Restart);
    let expected = [Access::Restart(2, counter), Access::Restart(6, counter)];
    assert_eq!(accesses, expected);
    assert_eq!(end.wrapping_sub(counter), SECOND / 10 + TICK);
}

#[test]
fn it_says_which_version_it_speaks_and_touches_nothing() {
    let paper = RefCell::default();
    let server = StandIn::new(PowerServer::new(Shared(&paper), RATE, Some(QEMU)));
    let answer = server.client(40).ask(Request::Describe);
    assert_eq!(answer, Ok(Answer::Describe { version: VERSION }));
    let paper = paper.borrow();
    assert_eq!((paper.accesses.len(), paper.counter), (0, 0));
}

#[test]
fn a_word_that_is_not_used_must_be_0() {
    let paper = RefCell::default();
    let server = StandIn::new(PowerServer::new(Shared(&paper), RATE, Some(QEMU)));
    for request in [Request::Restart, Request::SwitchOff] {
        let mut message = request.encode();
        message.words[2] = 1;
        let answer = server.message(40, message);
        let expected = Error::InvalidArgument(Argument::Unused);
        assert_eq!(answer, Some(expected.encode()));
    }
    assert!(paper.borrow().accesses.is_empty());
}

/// The example of the page.
#[test]
fn qemu_is_switched_off_with_three_values() {
    let paper = Paper {
        controls: [(0x604, 0), (0, 0)],
        delay: Some(10 * TICK),
        ..Paper::default()
    };
    let (accesses, end) = ask(paper, Some(QEMU), Request::SwitchOff);
    let is_read = |access: &&Access| matches!(access, Access::Read(0x604, _));
    let changes: Vec<_> = accesses.iter().filter(|one| !is_read(one)).collect();
    let [
        Access::Command(0xb2, 2, 0),
        Access::Write(0x604, 1, at),
        Access::Write(0x604, 0x2001, last),
    ] = changes[..]
    else {
        panic!("{changes:?}");
    };
    // As soon as the firmware is ready, and not later.
    assert_eq!((*at, *last), (10 * TICK, 10 * TICK));
    assert_eq!(end - last, 5 * SECOND + TICK);
}

#[test]
fn without_the_numbers_no_port_is_touched() {
    let (accesses, end) = ask(Paper::default(), None, Request::SwitchOff);
    assert_eq!((accesses.len(), end), (0, 0));
}

#[test]
fn a_firmware_that_never_hands_over_gets_three_seconds() {
    let paper = Paper {
        controls: [(0x604, 0), (0, 0)],
        ..Paper::default()
    };
    let (accesses, end) = ask(paper, Some(QEMU), Request::SwitchOff);
    let written = accesses.iter().find_map(|access| match access {
        Access::Write(0x604, value, at) => Some((*value, *at)),
        _ => None,
    });
    assert_eq!(written, Some((0, 3 * SECOND + TICK)));
    assert_eq!(
        accesses.last().unwrap(),
        &Access::Write(0x604, 0x2000, 3 * SECOND + TICK)
    );
    // Both times together stay near the 8 seconds of the page.
    assert_eq!(end, 8 * SECOND + 2 * TICK);
}

/// Bit 0 is there already, or nobody has to be asked. All other bits stay as they are.
#[test]
fn both_ports_change_only_the_bits_of_the_page() {
    let numbers = PowerOff {
        control_a: 0x1804,
        kind_a: 5,
        control_b: 0x1904,
        kind_b: 7,
        command: 0xb2,
        enable: 0xa0,
    };
    let without_command = PowerOff {
        command: 0,
        enable: 0,
        ..numbers
    };
    for (power_off, first) in [(numbers, 0xffff), (without_command, 0xfffe)] {
        let paper = Paper {
            controls: [(0x1804, first), (0x1904, 0x0302)],
            ..Paper::default()
        };
        let (accesses, _) = ask(paper, Some(power_off), Request::SwitchOff);
        let mut accesses = &accesses[..];
        if power_off.command != 0 {
            assert_eq!(accesses[0], Access::Read(0x1804, 0));
            accesses = &accesses[1..];
        }
        // Bits 10 to 12 are 5 and 7, and bit 13 is set only at the end.
        let without = first & !0x3c00;
        let expected = [
            Access::Read(0x1804, 0),
            Access::Write(0x1804, without | 0x1400, 0),
            Access::Read(0x1904, 0),
            Access::Write(0x1904, 0x1f02, 0),
            Access::Write(0x1804, without | 0x3400, 0),
            Access::Write(0x1904, 0x3f02, 0),
        ];
        assert_eq!(accesses, expected);
    }
}

#[test]
fn a_command_with_the_number_0_is_written_too() {
    let paper = Paper {
        controls: [(0x604, 0), (0, 0)],
        delay: Some(0),
        ..Paper::default()
    };
    let power_off = PowerOff { enable: 0, ..QEMU };
    let (accesses, _) = ask(paper, Some(power_off), Request::SwitchOff);
    assert_eq!(accesses[1], Access::Command(0xb2, 0, 0));
}

/// Reads settings, and collects the mistakes.
fn read<'a>(words: &[&'a str]) -> (Option<PowerOff>, Vec<Mistake<'a>>) {
    let mut mistakes = Vec::new();
    let settings = Settings::read(words.iter().copied(), |mistake| mistakes.push(mistake));
    (settings.power_off, mistakes)
}

#[test]
fn settings_are_the_three_words() {
    let words = ["off_a=1540", "off_b=0", "command=131250"];
    assert_eq!(read(&words), (Some(QEMU), vec![]));
    // The order does not matter, and what is missing is 0.
    assert_eq!(
        read(&["command=131250", "off_a=1540"]),
        (Some(QEMU), vec![])
    );
    let alone = PowerOff {
        command: 0,
        enable: 0,
        ..QEMU
    };
    assert_eq!(read(&["off_a=1540"]), (Some(alone), vec![]));
    // Without the first port, nobody knows how.
    assert_eq!(read(&[]), (None, vec![]));
    assert_eq!(read(&["off_a=0", "off_b=0", "command=0"]), (None, vec![]));
    assert_eq!(read(&["off_b=1540", "command=131250"]), (None, vec![]));
}

#[test]
fn settings_that_make_no_sense_are_reported() {
    let (power_off, mistakes) = read(&["off", "on=1", "off_a=0x604", "off_a=1540"]);
    assert_eq!(power_off.map(|power_off| power_off.control_a), Some(0x604));
    let expected = vec![
        Mistake::Unknown("off"),
        Mistake::Unknown("on=1"),
        Mistake::WrongValue("off_a=0x604"),
    ];
    assert_eq!(mistakes, expected);
    // The number for "off" is 8, or the port is the last one.
    for first in [0x8_0604, 0xffff] {
        let word = format!("off_a={first}");
        let expected = vec![Mistake::Impossible([first, 0, 0])];
        assert_eq!(read(&[&word]), (None, expected));
    }
}

proptest! {
    /// What `init` writes on the start page arrives.
    #[test]
    fn all_numbers_survive_the_way_through_the_settings(
        first in 1..=0xfffe_u64,
        second in prop_oneof![Just(0), 1..=0xfffe_u64],
        command in prop_oneof![Just(0), 1..=0xffff_u64],
        kinds in 0..64_u64,
        enable in 0..256_u64,
    ) {
        let join = |port: u64, number: u64| if port == 0 { 0 } else { port | number << 16 };
        let words = [join(first, kinds % 8), join(second, kinds / 8), join(command, enable), 0];
        let expected = PowerOff::from_words(words);
        prop_assert!(expected.is_some());
        let settings = [("off_a", words[0]), ("off_b", words[1]), ("command", words[2])];
        let settings = settings.map(|(name, word)| format!("{name}={word}"));
        let settings = [0, 1, 2].map(|index: usize| settings[index].as_str());
        prop_assert_eq!(read(&settings), (expected, vec![]));
    }
}
