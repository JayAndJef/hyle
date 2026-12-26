//! Tests of `switch_off` in the power server, against `docs/spec/power.md`.
//!
//! The ports are on paper. They note each access with its time. The page says how the server
//! waits for the firmware, but not how often it looks. So several reads of one port in a row
//! count as one.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::RefCell;
use std::collections::BTreeMap;

use power::{Device, PowerServer};
use proptest::prelude::*;
use protocol::power::{Answer, Request, VERSION};
use protocol::programs::{ClockRate, PowerOff};
use protocol::{Argument, Error, Failure, TypedRequest};
use runtime::stand_in::StandIn;

/// What the server does with a port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    Read(u16),
    Write(u16, u16),
    /// The command port, which has 8 bits.
    Command(u16, u8),
    /// The port 0xcf9.
    Restart(u8),
}

use Access::{Command, Read, Restart, Write};

/// The bit that says that the firmware has handed over the ports.
const IS_OURS: u16 = 1;

/// The bit that switches the computer off.
const GO: u16 = 1 << 13;

/// How often the counter counts in a millisecond.
const MILLISECOND: u64 = 3_000;

const RATE: ClockRate = ClockRate {
    per_second: 1_000 * MILLISECOND,
    is_steady: true,
};

#[derive(Default)]
struct Board {
    /// What each control port holds.
    ports: BTreeMap<u16, u16>,
    /// After how many milliseconds the firmware hands over the ports, and which bits of the
    /// first one it changes then.
    handover: Option<(u64, u16)>,
    /// When it was asked to do so.
    asked: Option<u64>,
    /// The first port.
    first: u16,
    /// What has happened, and when.
    accesses: Vec<(u64, Access)>,
    /// What the counter was at the start. It can start again at 0 in the middle.
    start: u64,
    /// How much time has passed, as the counter counts.
    passed: u64,
    /// How many milliseconds pass between two looks at the counter.
    step: u64,
}

impl Board {
    /// Hands the ports over if it is time.
    fn go_on(&mut self) {
        if let (Some(asked), Some((delay, changed))) = (self.asked, self.handover)
            && self.passed >= asked + delay * MILLISECOND
        {
            *self.ports.get_mut(&self.first).unwrap() ^= changed | IS_OURS;
            self.handover = None;
        }
    }
}

/// The test looks at the same board that the server uses.
struct Paper<'a>(&'a RefCell<Board>);

impl Device for Paper<'_> {
    fn write(&mut self, value: u8) {
        let mut board = self.0.borrow_mut();
        let now = board.passed;
        board.accesses.push((now, Restart(value)));
    }

    fn read_16(&mut self, port: u16) -> u16 {
        let mut board = self.0.borrow_mut();
        board.go_on();
        let now = board.passed;
        board.accesses.push((now, Read(port)));
        // The port of somebody else would not be there.
        *board.ports.get(&port).unwrap()
    }

    fn write_16(&mut self, port: u16, value: u16) {
        let mut board = self.0.borrow_mut();
        board.go_on();
        let now = board.passed;
        board.accesses.push((now, Write(port, value)));
        // Not everything can be read again as it was written: bit 13 is always 0, and here the
        // others turn round.
        let entry = board.ports.get_mut(&port);
        *entry.unwrap() = !value & !GO & !IS_OURS | value & IS_OURS;
    }

    fn write_8(&mut self, port: u16, value: u8) {
        let mut board = self.0.borrow_mut();
        let now = board.passed;
        board.accesses.push((now, Command(port, value)));
        board.asked.get_or_insert(now);
    }

    fn counter(&mut self) -> u64 {
        let mut board = self.0.borrow_mut();
        board.passed += board.step * MILLISECOND;
        board.start.wrapping_add(board.passed)
    }
}

/// Everything about one computer.
#[derive(Clone, Copy, Debug)]
struct Case {
    power_off: PowerOff,
    /// What the two ports hold at the start.
    values: [u16; 2],
    /// See [`Board::handover`].
    handover: Option<(u64, u16)>,
}

impl Case {
    fn board(&self) -> RefCell<Board> {
        let PowerOff {
            control_a,
            control_b,
            ..
        } = self.power_off;
        let mut ports = BTreeMap::from([(control_a, self.values[0])]);
        if control_b != 0 {
            ports.insert(control_b, self.values[1]);
        }
        RefCell::new(Board {
            ports,
            handover: self.handover,
            first: control_a,
            // The counter starts again at 0 after about 2 seconds.
            start: u64::MAX - 2_000 * MILLISECOND,
            step: 1,
            ..Board::default()
        })
    }

    /// Returns what the page wants, without times.
    fn expected(&self) -> Vec<Access> {
        let PowerOff {
            control_a,
            kind_a,
            control_b,
            kind_b,
            command,
            enable,
        } = self.power_off;
        let mut first = self.values[0];
        let mut expected = vec![Read(control_a)];
        if command != 0 && first & IS_OURS == 0 {
            expected.extend([Command(command, enable), Read(control_a)]);
            if let Some((_, changed)) = self.handover.filter(|(delay, _)| *delay < 3_000) {
                first ^= changed | IS_OURS;
            }
        }
        // Bits 10 to 12 are the number, and bit 13 is 0.
        let value = |old: u16, kind: u8| old & 0b1100_0011_1111_1111 | u16::from(kind) << 10;
        let first = value(first, kind_a);
        expected.push(Write(control_a, first));
        let second = value(self.values[1], kind_b);
        if control_b != 0 {
            expected.extend([Read(control_b), Write(control_b, second)]);
        }
        expected.push(Write(control_a, first | GO));
        if control_b != 0 {
            expected.push(Write(control_b, second | GO));
        }
        expected
    }
}

/// Returns the accesses, with several reads of one port in a row as one: the last.
fn joined(accesses: &[(u64, Access)]) -> Vec<(u64, Access)> {
    let mut joined: Vec<(u64, Access)> = Vec::new();
    for access in accesses {
        if matches!(access.1, Read(_)) && joined.last().is_some_and(|last| last.1 == access.1) {
            joined.pop();
        }
        joined.push(*access);
    }
    joined
}

/// Switches a computer off that goes on all the same, and checks everything that happens.
#[track_caller]
fn check(case: Case) {
    let board = case.board();
    let server = StandIn::new(PowerServer::new(Paper(&board), RATE, Some(case.power_off)));
    assert!(board.borrow().accesses.is_empty(), "nobody has asked yet");
    let answer = server.client(41).ask(Request::SwitchOff);
    assert_eq!(answer, Err(Failure::Error(Error::NotFound)));

    let board = board.borrow();
    let accesses = joined(&board.accesses);
    let without_times: Vec<Access> = accesses.iter().map(|(_, access)| *access).collect();
    assert_eq!(without_times, case.expected(), "{case:x?}");

    // The times, in milliseconds.
    let time_of = |is_right: &dyn Fn(&Access) -> bool| {
        let found = accesses.iter().find(|(_, access)| is_right(access));
        found.map(|(time, _)| time / MILLISECOND)
    };
    let is_write = |access: &Access| matches!(access, Write(..));
    let first_write = time_of(&is_write).unwrap();
    let begin = match time_of(&|access| matches!(access, Command(..))) {
        Some(asked) => {
            assert!(asked < 10, "it waits before it asks");
            let waited = first_write - asked;
            match case.handover {
                Some((delay, _)) if delay < 3_000 => {
                    assert!((delay..=delay + 20).contains(&waited), "{delay}: {waited}");
                }
                _ => assert!((3_000..=3_020).contains(&waited), "{waited}"),
            }
            first_write
        }
        None => 0,
    };
    let last_write = accesses.iter().rfind(|(_, access)| is_write(access));
    let last_write = last_write.unwrap().0 / MILLISECOND;
    assert!(last_write <= begin + 20, "it waits between the writes");
    let all = board.passed / MILLISECOND;
    let waited = all - last_write;
    assert!((5_000..=5_020).contains(&waited), "{waited} at the end");
    assert!(all <= 8_100, "about 8 seconds at most: {all}");
}

/// The numbers of QEMU.
const QEMU: PowerOff = PowerOff {
    control_a: 0x604,
    kind_a: 0,
    control_b: 0,
    kind_b: 0,
    command: 0xb2,
    enable: 2,
};

/// A computer with everything.
const LARGE: PowerOff = PowerOff {
    control_a: 0x1804,
    kind_a: 7,
    control_b: 0x1904,
    kind_b: 5,
    command: 0xb2,
    enable: 0xf0,
};

const NOBODY_ANSWERS: Result<Answer, Failure> = Err(Failure::Error(Error::NotFound));

/// The example of the page, with the exact numbers.
#[test]
fn the_example_of_the_page() {
    let case = Case {
        power_off: QEMU,
        values: [0, 0],
        handover: Some((0, 0)),
    };
    assert_eq!(
        case.expected(),
        [
            Read(0x604),
            Command(0xb2, 2),
            Read(0x604),
            Write(0x604, 1),
            Write(0x604, 0x2001),
        ]
    );
    check(case);
}

#[test]
fn it_waits_for_the_firmware_for_three_seconds_at_most() {
    for delay in [0, 1, 100, 1_500, 2_900] {
        check(Case {
            power_off: QEMU,
            values: [0, 0],
            // The firmware changes other bits too. What the server writes must have them.
            handover: Some((delay, 0x8302)),
        });
    }
    // Never, and too late.
    for handover in [None, Some((60_000, 0))] {
        check(Case {
            power_off: LARGE,
            values: [0x0200, 0x0300],
            handover,
        });
    }
}

#[test]
fn it_does_not_ask_the_firmware_if_that_is_not_needed() {
    // The bit is 1 already.
    check(Case {
        power_off: LARGE,
        values: [IS_OURS, 0],
        handover: None,
    });
    // There is no command port. The number for it does not matter.
    for enable in [0, 2] {
        check(Case {
            power_off: PowerOff {
                command: 0,
                enable,
                ..LARGE
            },
            values: [0, 0],
            handover: None,
        });
    }
}

/// Bit 0 of the second port says nothing.
#[test]
fn only_the_first_port_says_whose_it_is() {
    for values in [[0, IS_OURS], [IS_OURS, 0]] {
        check(Case {
            power_off: LARGE,
            values,
            handover: Some((50, 0)),
        });
    }
}

#[test]
fn every_number_goes_into_bits_10_to_12() {
    for (kind_a, kind_b) in (0..8).flat_map(|a| (0..8).map(move |b| (a, b))) {
        for values in [[1, 0], [0xffff, 0xffff], [0x5555, 0xaaaa]] {
            check(Case {
                power_off: PowerOff {
                    kind_a,
                    kind_b,
                    ..LARGE
                },
                values,
                handover: None,
            });
        }
    }
}

#[test]
fn a_computer_without_these_numbers_is_left_alone() {
    let without_a = PowerOff {
        control_a: 0,
        ..LARGE
    };
    let nothing = PowerOff {
        control_a: 0,
        kind_a: 0,
        control_b: 0,
        kind_b: 0,
        command: 0,
        enable: 0,
    };
    for power_off in [None, Some(nothing), Some(without_a)] {
        let board = RefCell::new(Board {
            step: 1,
            ..Board::default()
        });
        let server = StandIn::new(PowerServer::new(Paper(&board), RATE, power_off));
        let client = server.client(41);
        for _ in 0..2 {
            assert_eq!(client.ask(Request::SwitchOff), NOBODY_ANSWERS);
        }
        let mut board = board.borrow_mut();
        assert_eq!(board.accesses, [], "{power_off:?}");
        assert!(board.passed <= 10 * MILLISECOND, "the answer comes at once");
        board.passed = 0;
        drop(board);
        // It can still do everything else.
        let version = VERSION;
        assert_eq!(version.get(), 2);
        let described = client.ask(Request::Describe);
        assert_eq!(described, Ok(Answer::Describe { version }));
    }
}

#[test]
fn a_word_that_is_not_used_must_be_0() {
    let case = Case {
        power_off: QEMU,
        values: [0, 0],
        handover: None,
    };
    let board = case.board();
    let server = StandIn::new(PowerServer::new(Paper(&board), RATE, Some(QEMU)));
    for word in 0..4 {
        let mut message = Request::SwitchOff.encode();
        message.words[word] = 1;
        let expected = Error::InvalidArgument(Argument::Unused);
        assert_eq!(server.message(41, message), Some(expected.encode()));
    }
    assert_eq!(board.borrow().accesses, []);
}

/// Nothing is left over from the first time.
#[test]
fn somebody_can_try_again() {
    let case = Case {
        power_off: LARGE,
        values: [0x0100, 0x4000],
        handover: Some((20, 0)),
    };
    let board = case.board();
    let server = StandIn::new(PowerServer::new(Paper(&board), RATE, Some(LARGE)));
    let client = server.client(41);
    assert_eq!(client.ask(Request::SwitchOff), NOBODY_ANSWERS);
    let first: Vec<_> = std::mem::take(&mut board.borrow_mut().accesses);
    assert!(first.iter().any(|(_, one)| *one == Command(0xb2, 0xf0)));

    // The ports belong to the server by now. So the second time is shorter.
    let ports = &board.borrow().ports.clone();
    let again = Case {
        values: [ports[&0x1804], ports[&0x1904]],
        ..case
    };
    assert_eq!(client.ask(Request::SwitchOff), NOBODY_ANSWERS);
    let second: Vec<_> = std::mem::take(&mut board.borrow_mut().accesses);
    let second: Vec<Access> = joined(&second).iter().map(|(_, one)| *one).collect();
    assert_eq!(second, again.expected());

    // `restart` is as before, and touches only its own port.
    let before = board.borrow().passed;
    assert_eq!(client.ask(Request::Restart), NOBODY_ANSWERS);
    let board = board.borrow();
    let restart: Vec<Access> = board.accesses.iter().map(|(_, one)| *one).collect();
    assert_eq!(restart, [Restart(2), Restart(6)]);
    let waited = (board.passed - before) / MILLISECOND;
    assert!((100..=110).contains(&waited), "{waited}");
}

proptest! {
    #[test]
    fn any_computer_gets_the_steps_of_the_page(
        control_a in 1_u16..1_000,
        control_b in prop_oneof![Just(0), 1_000_u16..],
        kinds in (0_u8..8, 0_u8..8),
        command in prop_oneof![Just(0), 1_u16..],
        enable: u8,
        values: [u16; 2],
        // Not near the limit, where a little more time can change the result.
        delay in proptest::option::of(prop_oneof![0_u64..2_900, Just(4_000)]),
        changed: u16,
    ) {
        check(Case {
            power_off: PowerOff {
                control_a,
                kind_a: kinds.0,
                control_b,
                kind_b: kinds.1,
                command,
                enable,
            },
            values,
            handover: delay.map(|delay| (delay, changed & !IS_OURS)),
        });
    }
}
