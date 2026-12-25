//! Tests of the clock server on any system. The chip and the counter are on paper, and time
//! passes only when a test says so.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::RefCell;
use std::rc::Rc;

use clock::{ClockServer, Device};
use proptest::prelude::*;
use protocol::clock::{Answer, MAX_LISTENING, MAX_SLEEPING, Moment, Request, VERSION, Zone};
use protocol::programs::ClockRate;
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::root::{Root, RootCalls};
use runtime::slots::FreeSlots;
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

/// The number of the server as a program.
const SERVER: u64 = 7;
/// Midnight on 28 June 2026.
const START: u64 = 1_782_604_800;
/// How often the counter counts in a millisecond.
const PER_MS: u64 = 3_000_000;
/// The registers for that date, as most computers have them: digits of 4 bits, 24 hours.
const REGISTERS: [(u8, u8); 8] = [
    (0, 0x00),
    (2, 0x00),
    (4, 0x00),
    (7, 0x28),
    (8, 0x06),
    (9, 0x26),
    (0x32, 0x20),
    (11, 0x02),
];

/// The chip and the counter on paper.
struct Paper {
    registers: [u8; 128],
    counter: u64,
    /// How often the date changes while somebody reads it.
    changes: u32,
    /// Whether the line is up: the chip interrupts no more until somebody reads register 12.
    is_up: bool,
    /// Whether the kernel lets the next interrupt through.
    is_open: bool,
    /// An interrupt that has come in the meantime.
    waits: bool,
    /// How many signals the server still has to get.
    signals: u32,
}

#[derive(Clone)]
struct Shared(Rc<RefCell<Paper>>);

impl Device for Shared {
    fn read(&mut self, register: u8) -> u8 {
        let mut paper = self.0.borrow_mut();
        if register == 10 && paper.changes > 0 {
            paper.changes -= 1;
            return paper.registers[10] | 0x80;
        }
        if register == 12 {
            paper.is_up = false;
            return std::mem::take(&mut paper.registers[12]);
        }
        paper.registers[usize::from(register)]
    }

    fn write(&mut self, register: u8, value: u8) {
        assert!([10, 11].contains(&register), "it never changes the date");
        assert_eq!(
            value & if register == 11 { 0x80 } else { 0 },
            0,
            "the date stands still"
        );
        let mut paper = self.0.borrow_mut();
        paper.registers[usize::from(register)] = value;
        // A tick that the chip has noted before interrupts as soon as ticks are on.
        if paper.is_ticking() && paper.registers[12] & 0x40 != 0 {
            paper.registers[12] |= 0x80;
            if !std::mem::replace(&mut paper.is_up, true) {
                paper.interrupt();
            }
        }
    }

    fn acknowledge(&mut self) {
        let mut paper = self.0.borrow_mut();
        paper.is_open = true;
        if std::mem::take(&mut paper.waits) {
            paper.interrupt();
        }
    }

    fn counter(&mut self) -> u64 {
        self.0.borrow().counter
    }
}

impl Paper {
    fn interrupt(&mut self) {
        if std::mem::take(&mut self.is_open) {
            self.signals += 1;
        } else {
            self.waits = true;
        }
    }

    fn is_ticking(&self) -> bool {
        self.registers[11] & 0x40 != 0
    }

    /// One 128th of a second passes at the chip.
    fn tick(&mut self) {
        // The chip notes it also if nobody wants to hear of it.
        self.registers[12] |= 0x40;
        if self.is_ticking() {
            assert_eq!(self.registers[10] & 0xf, 9, "128 ticks in a second");
            self.registers[12] |= 0xc0;
            if !std::mem::replace(&mut self.is_up, true) {
                self.interrupt();
            }
        }
    }
}

impl Shared {
    fn new(registers: &[(u8, u8)]) -> Self {
        let mut paper = Paper {
            registers: [0; 128],
            counter: 77,
            changes: 3,
            is_up: true,
            is_open: true,
            waits: false,
            signals: 0,
        };
        for (register, value) in registers {
            paper.registers[usize::from(*register)] = *value;
        }
        Self(Rc::new(RefCell::new(paper)))
    }

    /// Lets time pass, with a tick every 8 ms and all signals for the server.
    fn pass<C: RootCalls>(&self, server: &StandIn<ClockServer<Self, C>, 31>, milliseconds: u64) {
        for _ in 0..milliseconds {
            let signals = {
                let mut paper = self.0.borrow_mut();
                paper.counter += PER_MS;
                if (paper.counter / PER_MS).is_multiple_of(8) {
                    paper.tick();
                }
                std::mem::take(&mut paper.signals)
            };
            for _ in 0..signals {
                server.signal(1);
            }
        }
    }

    fn is_ticking(&self) -> bool {
        self.0.borrow().is_ticking()
    }
}

fn start<'a>(
    root: &'a StandIn<RootStandIn>,
    device: &Shared,
    is_steady: bool,
) -> StandIn<ClockServer<Shared, impl RootCalls + 'a>, 31> {
    let mut slots = FreeSlots::new();
    // The program needs some for itself.
    for _ in 0..34 {
        slots.take().unwrap();
    }
    let rate = ClockRate {
        per_second: PER_MS * 1_000,
        is_steady,
    };
    let runtime = Root::with_calls(root.client(SERVER));
    let notification = root.notification();
    let server = ClockServer::new(runtime, notification, slots, device.clone(), rate);
    StandIn::with_replies(server.unwrap())
}

const fn sleep(milliseconds: u32) -> Request {
    Request::Sleep { milliseconds }
}

const fn alarm(milliseconds: u32) -> Request {
    Request::Alarm { milliseconds }
}

const fn failure<T>(error: Error) -> Result<T, Failure> {
    Err(Failure::Error(error))
}

fn now(seconds: u64, nanoseconds: u64) -> Result<Answer, Failure> {
    Ok(Answer::Now(Moment::new(seconds, nanoseconds).unwrap()))
}

#[test]
fn the_example_of_the_page_works() {
    let root = StandIn::root();
    let device = Shared::new(&REGISTERS);
    let server = start(&root, &device, true);
    device.pass(&server, 250);
    let client = server.client(31);
    assert_eq!(
        client.ask(Request::Describe),
        Ok(Answer::Describe { version: VERSION })
    );
    assert_eq!(client.ask(Request::Now), now(START, 250_000_000));
    let pause = client.begin(sleep(1_500));
    device.pass(&server, 1_499);
    assert_eq!(pause.result(), None);
    device.pass(&server, 9);
    assert_eq!(pause.result(), Some(Ok(Answer::Sleep)));
    assert_eq!(client.ask(Request::Now), now(START + 1, 758_000_000));
    // Nobody waits any more, and the server keeps nothing for the program.
    assert!(!device.is_ticking());
    let number = ProgramNumber::new(SERVER).unwrap();
    assert_eq!(root.server().watched(number), []);
}

#[test]
fn it_reads_every_way_in_which_a_chip_writes_dates() {
    let afternoon = 0x80;
    for (hour, format, century, seconds) in [
        (0x13, 0x02, 0x20, 13 * 3_600),
        (0x12, 0x00, 0x20, 0),
        (0x12 | afternoon, 0x00, 0x20, 12 * 3_600),
        (0x01 | afternoon, 0x00, 0x20, 13 * 3_600),
        // The place for the century holds something else.
        (0x13, 0x02, 0xff, 13 * 3_600),
        (0x13, 0x02, 0x00, 13 * 3_600),
    ] {
        let mut registers = REGISTERS;
        registers[2].1 = hour;
        registers[6].1 = century;
        registers[7].1 = format;
        let root = StandIn::root();
        let server = start(&root, &Shared::new(&registers), true);
        assert_eq!(server.client(31).ask(Request::Now), now(START + seconds, 0));
    }
    let binary = [
        (0, 0),
        (2, 0),
        (4, 13),
        (7, 28),
        (8, 6),
        (9, 26),
        (0x32, 20),
        (11, 6),
    ];
    let root = StandIn::root();
    let server = start(&root, &Shared::new(&binary), true);
    assert_eq!(
        server.client(31).ask(Request::Now),
        now(START + 13 * 3_600, 0)
    );
}

#[test]
fn without_a_valid_date_time_begins_at_zero() {
    let mut registers = REGISTERS;
    registers[4].1 = 0x13;
    for registers in [&registers[..], &[(10, 0xff)]] {
        let root = StandIn::root();
        let device = Shared::new(registers);
        let server = start(&root, &device, true);
        assert_eq!(server.client(31).ask(Request::Now), now(0, 0));
        device.pass(&server, 1_000);
        assert_eq!(server.client(31).ask(Request::Now), now(1, 0));
    }
}

#[test]
fn without_a_steady_counter_the_chip_counts() {
    let root = StandIn::root();
    let device = Shared::new(&REGISTERS);
    let server = start(&root, &device, false);
    let client = server.client(31);
    assert_eq!(client.ask(Request::Now), now(START, 0));
    device.0.borrow_mut().registers[0] = 0x05;
    assert_eq!(client.ask(Request::Now), now(START + 5, 0));
    // Somebody has set it back. Time stands still then.
    device.0.borrow_mut().registers[0] = 0x03;
    assert_eq!(client.ask(Request::Now), now(START + 5, 0));

    let pause = client.begin(sleep(100));
    device.pass(&server, 100);
    assert_eq!(pause.result(), None);
    device.pass(&server, 17);
    assert_eq!(pause.result(), Some(Ok(Answer::Sleep)));
}

#[test]
fn thirty_programs_can_sleep_and_others_not() {
    let root = StandIn::root();
    let device = Shared::new(&REGISTERS);
    let server = start(&root, &device, true);
    let pauses: Vec<_> = (100..100 + MAX_SLEEPING as u64)
        .map(|program| server.client(program).begin(sleep(20)))
        .collect();
    let late = server.client(200);
    assert_eq!(late.ask(sleep(20)), failure(Error::LimitReached));
    // For 0, there is always room.
    assert_eq!(late.ask(sleep(0)), Ok(Answer::Sleep));
    assert_eq!(late.ask(Request::Now), now(START, 0));
    // One that asks again takes no second place.
    let again = server.client(100).begin(sleep(20));
    assert_eq!(pauses[0].result(), Some(failure(Error::Gone)));

    // One of them ends, which makes room.
    root.end(101);
    server.signal(1);
    let instead = late.begin(sleep(20));
    device.pass(&server, 28);
    for pause in pauses.iter().skip(2).chain([&again, &instead]) {
        assert_eq!(pause.result(), Some(Ok(Answer::Sleep)));
    }
    let number = ProgramNumber::new(SERVER).unwrap();
    assert_eq!(root.server().watched(number), []);
}

#[test]
fn an_alarm_signals_once_and_a_new_one_replaces_it() {
    let root = StandIn::root();
    let device = Shared::new(&REGISTERS);
    let server = start(&root, &device, true);
    let client = server.client(31);
    assert_eq!(client.ask(alarm(10)), failure(Error::NotAllowed));
    let notification = server.notification();
    assert_eq!(
        client.ask(Request::Listen { notification }),
        Ok(Answer::Listen)
    );
    assert_eq!(server.signals(notification), 1);

    assert_eq!(client.ask(alarm(10)), Ok(Answer::Alarm));
    assert_eq!(client.ask(alarm(100)), Ok(Answer::Alarm));
    device.pass(&server, 99);
    assert_eq!(server.signals(notification), 1);
    device.pass(&server, 9);
    assert_eq!(server.signals(notification), 2);
    assert!(!device.is_ticking());
    device.pass(&server, 300);
    assert_eq!(server.signals(notification), 2);

    // 0 ends it.
    assert_eq!(client.ask(alarm(10)), Ok(Answer::Alarm));
    assert_eq!(client.ask(alarm(0)), Ok(Answer::Alarm));
    assert!(!device.is_ticking());
    device.pass(&server, 30);
    assert_eq!(server.signals(notification), 2);

    // It can also sleep in the meantime. That does not end the alarm.
    assert_eq!(client.ask(alarm(50)), Ok(Answer::Alarm));
    let pause = client.begin(sleep(10));
    device.pass(&server, 58);
    assert_eq!(
        (pause.result(), server.signals(notification)),
        (Some(Ok(Answer::Sleep)), 3)
    );

    // A Notification that is taken back is forgotten.
    assert_eq!(client.ask(alarm(10)), Ok(Answer::Alarm));
    server.revoke(notification);
    device.pass(&server, 18);
    assert_eq!(client.ask(alarm(10)), failure(Error::NotAllowed));
    assert_eq!(server.held(notification), 0);
}

#[test]
fn sixty_four_programs_can_listen() {
    let root = StandIn::root();
    let device = Shared::new(&REGISTERS);
    let server = start(&root, &device, true);
    let notifications: Vec<_> = (0..=MAX_LISTENING).map(|_| server.notification()).collect();
    let listen = |index: usize, program: u64| {
        let notification = notifications[index];
        server.client(program).ask(Request::Listen { notification })
    };
    for index in 0..MAX_LISTENING {
        assert_eq!(listen(index, 100 + index as u64), Ok(Answer::Listen));
    }
    assert_eq!(listen(MAX_LISTENING, 200), failure(Error::LimitReached));
    // A new one of the same program replaces the first. A wrong one does not.
    let wrong = Request::Listen {
        notification: server.capability(),
    };
    let wrong = server.client(100).ask(wrong);
    assert_eq!(wrong, failure(Error::InvalidArgument(Argument::Capability)));
    assert_eq!(server.held(notifications[0]), 1);
    assert_eq!(listen(MAX_LISTENING, 100), Ok(Answer::Listen));
    assert_eq!(server.held(notifications[0]), 0);

    // All others can still sleep.
    let pauses: Vec<_> = (300..300 + MAX_SLEEPING as u64)
        .map(|program| server.client(program).begin(sleep(5)))
        .collect();
    device.pass(&server, 13);
    assert!(
        pauses
            .iter()
            .all(|pause| pause.result() == Some(Ok(Answer::Sleep)))
    );

    // Its place is free after the end of a program.
    root.end(101);
    server.signal(1);
    assert_eq!(server.held(notifications[1]), 0);
    assert_eq!(listen(0, 200), Ok(Answer::Listen));
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Pass(u64),
    Sleep(u64, u32),
    Alarm(u64, u32),
    End(u64),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let program = 0_u64..6;
    let pause = prop_oneof![0_u32..5, 0_u32..200];
    let step = prop_oneof![
        3 => (0_u64..60).prop_map(Step::Pass),
        3 => (program.clone(), pause.clone()).prop_map(|(a, b)| Step::Sleep(a, b)),
        3 => (program.clone(), pause).prop_map(|(a, b)| Step::Alarm(a, b)),
        1 => program.prop_map(Step::End),
    ];
    prop::collection::vec(step, 0..60)
}

proptest! {
    /// Nobody wakes early, or more than one tick late. With an unsteady counter, it can be two
    /// ticks, because the first one may come at once.
    #[test]
    fn everybody_wakes_in_time(steps in steps(), is_steady: bool) {
        let root = StandIn::root();
        let device = Shared::new(&REGISTERS);
        let server = start(&root, &device, is_steady);
        let latest = if is_steady { 8 } else { 24 };
        let mut time = 0;
        // For each place: its number, its pause, its Notification, its alarm and its signals.
        let mut programs: Vec<_> = (0..6).map(|index| {
            let notification = server.notification();
            let number = 100 + index;
            server.client(number).ask(Request::Listen { notification }).unwrap();
            (number, None, notification, None, 1)
        }).collect();
        let mut next = 200;
        for step in steps {
            let mut passing = 0;
            match step {
                Step::Pass(milliseconds) => passing = milliseconds,
                Step::Sleep(index, milliseconds) => {
                    let program = &mut programs[index as usize];
                    let pause = server.client(program.0).begin(sleep(milliseconds));
                    program.1 = Some((pause, time + u64::from(milliseconds)));
                }
                Step::Alarm(index, milliseconds) => {
                    let program = &mut programs[index as usize];
                    // A program that waits cannot ask anything without giving that up.
                    program.1 = None;
                    prop_assert_eq!(server.client(program.0).ask(alarm(milliseconds)), Ok(Answer::Alarm));
                    program.3 = (milliseconds > 0).then_some(time + u64::from(milliseconds));
                }
                Step::End(index) => {
                    let program = &mut programs[index as usize];
                    root.end(program.0);
                    server.signal(1);
                    prop_assert_eq!(server.held(program.2), 0);
                    let notification = server.notification();
                    server.client(next).ask(Request::Listen { notification }).unwrap();
                    *program = (next, None, notification, None, 1);
                    next += 1;
                }
            }
            // Any signal wakes the server, so somebody who is due can also wake without a tick.
            for passed in 0..=passing {
                if passed > 0 {
                    device.pass(&server, 1);
                    time += 1;
                }
                for (_, pause, notification, alarm, signals) in &mut programs {
                    if let Some((kept, due)) = pause {
                        if let Some(result) = kept.result() {
                            prop_assert_eq!(result, Ok(Answer::Sleep));
                            prop_assert!(*due <= time);
                            *pause = None;
                        } else {
                            prop_assert!(time < *due + latest);
                        }
                    }
                    let now = server.signals(*notification);
                    if now == *signals {
                        prop_assert!(alarm.is_none_or(|due| time < due + latest));
                    } else {
                        prop_assert_eq!(now, *signals + 1);
                        prop_assert!(alarm.is_some_and(|due| due <= time));
                        (*alarm, *signals) = (None, now);
                    }
                }
            }
            let waits = programs.iter().any(|(_, pause, _, alarm, _)| {
                alarm.is_some() || pause.as_ref().is_some_and(|(kept, _)| kept.result().is_none())
            });
            prop_assert_eq!(device.is_ticking(), waits);
        }
    }
}

#[test]
fn only_init_changes_the_time_zone() {
    let root = StandIn::root();
    let device = Shared::new(&REGISTERS);
    let server = start(&root, &device, true);
    let [init, other] = [1, 31].map(|number| server.client(number));
    assert_eq!(other.ask(Request::Zone), Ok(Answer::Zone(Zone::default())));
    let zone = Zone::new(-330).unwrap();
    let refused = other.ask(Request::SetZone(zone));
    assert_eq!(refused, Err(Failure::Error(Error::NotAllowed)));
    assert_eq!(init.ask(Request::SetZone(zone)), Ok(Answer::SetZone));
    assert_eq!(other.ask(Request::Zone), Ok(Answer::Zone(zone)));
    // The time itself stays in UTC.
    assert_eq!(other.ask(Request::Now), now(START, 0));
}
