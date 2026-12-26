//! Tests of the clock server on any system. The chip, the counter and the timer of the kernel are
//! on paper, and time passes only when a test says so.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::RefCell;
use std::rc::Rc;

use abi::SlotName;
use clock::{ClockServer, Device, TIMER};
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
/// The same for a billionth of a second.
const PER_NS: u64 = 3;
/// The longest time that the timer runs, in billionths of a second.
const HOUR: u64 = 3_600_000_000_000;
/// The bit that the root program sets when a client has ended.
const ENDED: u64 = 1;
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

/// The chip, the counter and the timer on paper.
struct Paper {
    registers: [u8; 128],
    counter: u64,
    /// How often the date changes while somebody reads it.
    changes: u32,
    /// What the counter will show when the timer signals.
    end: Option<u64>,
    /// How much later than that the signal arrives, because something else runs.
    delay: u64,
    /// How often the server has set the timer.
    calls: u32,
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
        paper.registers[usize::from(register)]
    }

    /// As `docs/spec/devices.md` says: a new time replaces the old one.
    fn set_timer(&mut self, nanoseconds: u64) {
        assert_ne!(nanoseconds, 0, "that would end it without a signal");
        let mut paper = self.0.borrow_mut();
        let end = paper.counter + nanoseconds.min(HOUR) * PER_NS + paper.delay;
        paper.end = Some(end);
        paper.calls += 1;
    }

    fn counter(&mut self) -> u64 {
        self.0.borrow().counter
    }
}

impl Shared {
    fn new(registers: &[(u8, u8)]) -> Self {
        let mut paper = Paper {
            registers: [0; 128],
            counter: 77,
            changes: 3,
            end: None,
            delay: 0,
            calls: 0,
        };
        for (register, value) in registers {
            paper.registers[usize::from(*register)] = *value;
        }
        Self(Rc::new(RefCell::new(paper)))
    }

    /// Lets time pass until the counter shows `until`, or until the timer signals. Returns
    /// whether it has.
    fn step<C: RootCalls>(&self, server: &StandIn<ClockServer<Self, C>, 31>, until: u64) -> bool {
        let has_signalled = {
            let mut paper = self.0.borrow_mut();
            let end = paper.end.take_if(|end| *end <= until);
            paper.counter = end.unwrap_or(until);
            end.is_some()
        };
        if has_signalled {
            server.signal(TIMER);
        }
        has_signalled
    }

    /// Lets time pass, with all signals for the server.
    fn pass<C: RootCalls>(&self, server: &StandIn<ClockServer<Self, C>, 31>, milliseconds: u64) {
        let until = self.now() + milliseconds * PER_MS;
        while self.step(server, until) {}
    }

    fn now(&self) -> u64 {
        self.0.borrow().counter
    }

    fn is_running(&self) -> bool {
        self.0.borrow().end.is_some()
    }

    fn calls(&self) -> u32 {
        self.0.borrow().calls
    }
}

fn start<'a>(
    root: &'a StandIn<RootStandIn>,
    device: &Shared,
    is_steady: bool,
) -> StandIn<ClockServer<Shared, impl RootCalls + 'a>, 31> {
    let mut slots = FreeSlots::new();
    // The program needs some for itself.
    for _ in 0..35 {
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
    device.pass(&server, 1);
    assert_eq!(pause.result(), Some(Ok(Answer::Sleep)));
    assert_eq!(client.ask(Request::Now), now(START + 1, 750_000_000));
    // Nobody waits any more, and the server keeps nothing for the program.
    assert_eq!((device.is_running(), device.calls()), (false, 1));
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
fn without_a_steady_counter_the_timer_counts() {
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

    // Between two signals, the server cannot know how much time has passed. The counter tells
    // nonsense.
    let ended = |device: &Shared| {
        let pause = client.begin(sleep(100));
        for passed in 1..=200 {
            device.pass(&server, 1);
            if let Some(result) = pause.result() {
                assert_eq!(result, Ok(Answer::Sleep));
                return passed;
            }
        }
        panic!("nobody wakes the program");
    };
    assert_eq!(ended(&device), 100);
    assert!(!device.is_running(), "nobody waits");
    // Another one waits already, and its 4 ms have begun 1 ms ago.
    let other = server.client(32).begin(sleep(10_000));
    device.pass(&server, 1);
    assert_eq!(ended(&device), 103);
    // An end of a program is no tick.
    let pause = client.begin(sleep(20));
    for _ in 0..50 {
        server.signal(ENDED);
    }
    device.pass(&server, 19);
    assert_eq!((pause.result(), other.result()), (None, None));
}

/// What is left can be less than a billionth of a second. It must not become 0, which would end
/// the time.
#[test]
fn the_smallest_rest_gets_a_signal() {
    let root = StandIn::root();
    let device = Shared::new(&REGISTERS);
    let server = start(&root, &device, true);
    let first = server.client(31).begin(sleep(5));
    device.0.borrow_mut().counter += 1;
    let second = server.client(32).begin(sleep(5));
    assert!(device.step(&server, u64::MAX));
    assert_eq!(
        (first.result(), second.result()),
        (Some(Ok(Answer::Sleep)), None)
    );
    assert!(device.step(&server, u64::MAX));
    assert_eq!(second.result(), Some(Ok(Answer::Sleep)));
}

/// The timer signals after an hour at the latest, and a pause can last 49 days.
#[test]
fn a_long_pause_needs_several_signals() {
    let root = StandIn::root();
    let device = Shared::new(&REGISTERS);
    let server = start(&root, &device, true);
    let pause = server.client(31).begin(sleep(u32::MAX));
    device.pass(&server, u64::from(u32::MAX) - 1);
    assert_eq!(pause.result(), None);
    device.pass(&server, 1);
    assert_eq!(pause.result(), Some(Ok(Answer::Sleep)));
    // 1,193 whole hours and a rest.
    assert_eq!(device.calls(), 1_194);
}

/// The disk driver sets an alarm of 5 seconds for each request, and ends it soon. Nearly all of
/// them need no call to the kernel.
#[test]
fn alarms_that_are_ended_cost_almost_nothing() {
    let root = StandIn::root();
    let device = Shared::new(&REGISTERS);
    let server = start(&root, &device, true);
    let client = server.client(31);
    let notification = server.notification();
    let listen = Request::Listen { notification };
    assert_eq!(client.ask(listen), Ok(Answer::Listen));
    for _ in 0..10_000 {
        assert_eq!(client.ask(alarm(5_000)), Ok(Answer::Alarm));
        device.pass(&server, 1);
        assert_eq!(client.ask(alarm(0)), Ok(Answer::Alarm));
    }
    // In 10 seconds: one at the start, and one or two after signals that found an alarm.
    assert!(device.calls() <= 3, "{}", device.calls());
    assert_eq!(server.signals(notification), 1);

    // One that is due earlier does not wait for the old time.
    let calls = device.calls();
    let pause = server.client(32).begin(sleep(2));
    assert_eq!(device.calls(), calls + 1);
    device.pass(&server, 2);
    assert_eq!(pause.result(), Some(Ok(Answer::Sleep)));
    // The alarm that really comes is right all the same.
    assert_eq!(client.ask(alarm(5_000)), Ok(Answer::Alarm));
    device.pass(&server, 4_999);
    assert_eq!(server.signals(notification), 1);
    device.pass(&server, 1);
    assert_eq!(server.signals(notification), 2);
    // Nobody waits, so the server asks no more.
    let calls = device.calls();
    device.pass(&server, 100_000);
    assert_eq!((device.is_running(), device.calls()), (false, calls));
}

/// A signal and a new time can cross each other: the timer has signalled, but the server first
/// handles a request that sets it anew.
#[test]
fn a_signal_from_before_wakes_nobody_early() {
    let root = StandIn::root();
    let device = Shared::new(&REGISTERS);
    let server = start(&root, &device, true);
    let [first, second] = [31, 32].map(|number| server.client(number));
    let long = first.begin(sleep(10));
    device.pass(&server, 1);
    let short = second.begin(sleep(5));
    server.signal(TIMER);
    assert_eq!((long.result(), short.result()), (None, None));
    device.pass(&server, 4);
    assert_eq!(short.result(), None);
    device.pass(&server, 1);
    assert_eq!(
        (long.result(), short.result()),
        (None, Some(Ok(Answer::Sleep)))
    );
    // Both signals are one, together with the end of a program.
    device.0.borrow_mut().end = None;
    device.0.borrow_mut().counter += 4 * PER_MS;
    server.signal(TIMER | ENDED);
    assert_eq!(long.result(), Some(Ok(Answer::Sleep)));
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
    server.signal(ENDED);
    let instead = late.begin(sleep(20));
    device.pass(&server, 20);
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
    device.pass(&server, 1);
    assert_eq!(server.signals(notification), 2);
    device.pass(&server, 300);
    assert_eq!(server.signals(notification), 2);

    // 0 ends it.
    assert_eq!(client.ask(alarm(10)), Ok(Answer::Alarm));
    assert_eq!(client.ask(alarm(0)), Ok(Answer::Alarm));
    device.pass(&server, 30);
    assert_eq!(server.signals(notification), 2);

    // It can also sleep in the meantime. That does not end the alarm.
    assert_eq!(client.ask(alarm(50)), Ok(Answer::Alarm));
    let pause = client.begin(sleep(10));
    device.pass(&server, 50);
    assert_eq!(
        (pause.result(), server.signals(notification)),
        (Some(Ok(Answer::Sleep)), 3)
    );

    // A Notification that is taken back is forgotten.
    assert_eq!(client.ask(alarm(10)), Ok(Answer::Alarm));
    server.revoke(notification);
    device.pass(&server, 10);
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
    device.pass(&server, 5);
    assert!(
        pauses
            .iter()
            .all(|pause| pause.result() == Some(Ok(Answer::Sleep)))
    );

    // Its place is free after the end of a program.
    root.end(101);
    server.signal(ENDED);
    assert_eq!(server.held(notifications[1]), 0);
    assert_eq!(listen(0, 200), Ok(Answer::Listen));
}

#[derive(Clone, Copy, Debug)]
enum Step {
    /// Until the counter shows so much more. Mostly, this is no whole number of anything.
    Pass(u64),
    Sleep(usize, u32),
    Alarm(usize, u32),
    End(usize),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let program = 0_usize..6;
    let pause = prop_oneof![0_u32..5, 0_u32..200];
    let step = prop_oneof![
        3 => (0..60 * PER_MS).prop_map(Step::Pass),
        3 => (program.clone(), pause.clone()).prop_map(|(a, b)| Step::Sleep(a, b)),
        3 => (program.clone(), pause).prop_map(|(a, b)| Step::Alarm(a, b)),
        1 => program.prop_map(Step::End),
    ];
    prop::collection::vec(step, 0..60)
}

/// How late signals arrive.
fn delays() -> impl Strategy<Value = u64> {
    prop_oneof![Just(0), 0..3 * PER_MS]
}

/// A program that sleeps, has an alarm, or both. The moments are those of the counter.
struct Sleeper<P> {
    number: u64,
    pause: Option<(P, u64)>,
    notification: SlotName,
    alarm: Option<u64>,
    /// How often its Notification has been signalled.
    signals: u64,
}

proptest! {
    /// Nobody wakes early. With a steady counter, everybody wakes when the signal arrives that
    /// belongs to the pause. Otherwise, it is at most 8 ms later than the pause ends.
    #[test]
    fn everybody_wakes_in_time(steps in steps(), is_steady: bool, delay in delays()) {
        let root = StandIn::root();
        let device = Shared::new(&REGISTERS);
        // Without a steady counter, each tick is late, so there is no simple limit.
        let delay = if is_steady { delay } else { 0 };
        device.0.borrow_mut().delay = delay;
        let server = start(&root, &device, is_steady);
        // The time until the signal is rounded up to billionths of a second.
        let latest = if is_steady { delay + PER_NS } else { 8 * PER_MS };
        let new = |number| {
            let notification = server.notification();
            server.client(number).ask(Request::Listen { notification }).unwrap();
            Sleeper { number, pause: None, notification, alarm: None, signals: 1 }
        };
        let mut programs: Vec<_> = (100..106).map(new).collect();
        let mut next = 200;
        for step in steps {
            let now = device.now();
            let mut until = now;
            match step {
                Step::Pass(counts) => until += counts,
                Step::Sleep(index, milliseconds) => {
                    let program = &mut programs[index];
                    let pause = server.client(program.number).begin(sleep(milliseconds));
                    program.pause = Some((pause, now + u64::from(milliseconds) * PER_MS));
                }
                Step::Alarm(index, milliseconds) => {
                    let program = &mut programs[index];
                    // A program that waits cannot ask anything without giving that up.
                    program.pause = None;
                    let answer = server.client(program.number).ask(alarm(milliseconds));
                    prop_assert_eq!(answer, Ok(Answer::Alarm));
                    let end = now + u64::from(milliseconds) * PER_MS;
                    program.alarm = (milliseconds > 0).then_some(end);
                }
                Step::End(index) => {
                    let program = &mut programs[index];
                    root.end(program.number);
                    server.signal(ENDED);
                    prop_assert_eq!(server.held(program.notification), 0);
                    *program = new(next);
                    next += 1;
                }
            }
            // After each signal, it must be clear who has woken.
            loop {
                let has_signalled = device.step(&server, until);
                let now = device.now();
                for program in &mut programs {
                    if let Some((pause, due)) = &program.pause {
                        if let Some(result) = pause.result() {
                            prop_assert_eq!(result, Ok(Answer::Sleep));
                            prop_assert!(*due <= now);
                            program.pause = None;
                        } else {
                            prop_assert!(now <= *due + latest);
                        }
                    }
                    let signals = server.signals(program.notification);
                    if signals == program.signals {
                        prop_assert!(program.alarm.is_none_or(|due| now <= due + latest));
                    } else {
                        prop_assert_eq!(signals, program.signals + 1);
                        prop_assert!(program.alarm.is_some_and(|due| due <= now));
                        (program.alarm, program.signals) = (None, signals);
                    }
                }
                if !has_signalled {
                    break;
                }
            }
            let waits = programs.iter().any(|program| {
                program.alarm.is_some() || program.pause.is_some()
            });
            prop_assert!(device.is_running() || !waits);
        }
        // Later, nobody waits any more. Then the server asks for no time.
        device.pass(&server, 250);
        prop_assert!(!device.is_running());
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
