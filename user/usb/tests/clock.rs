//! Tests of the time of the driver, with a clock that runs in a network on paper.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use abi::SlotName;
use protocol::memory::Limit;
use protocol::programs::{self, ClockRate, Priority, StartAddress};
use protocol::{Error, Name, clock};
use runtime::either::Either;
use runtime::root::Root;
use runtime::server::{Call, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network, Node, StandIn};
use usb::clock::{Clock, Counter};

/// Time, and what the clock was told.
#[derive(Default)]
struct World {
    /// The real time, in microseconds.
    now: Cell<u64>,
    /// How much of it the counter has missed.
    missed: Cell<u64>,
    /// When the clock signals.
    alarm: Cell<Option<u64>>,
    /// Whether it has signalled, and the program has not heard it yet.
    has_signalled: Cell<bool>,
    /// Every request.
    requests: RefCell<Vec<clock::Request>>,
    /// Whether the clock fails at each alarm.
    is_broken: Cell<bool>,
}

#[derive(Clone)]
struct Shared(Rc<World>);

impl Shared {
    fn pass(&self, microseconds: u64) {
        let now = self.0.now.get() + microseconds;
        self.0.now.set(now);
        if self.0.alarm.get().is_some_and(|due| due <= now) {
            self.0.alarm.set(None);
            self.0.has_signalled.set(true);
        }
    }

    /// Lets time pass while the processor sleeps, so an unsteady counter stands still.
    fn sleep(&self, microseconds: u64) {
        self.0.missed.set(self.0.missed.get() + microseconds);
        self.pass(microseconds);
    }
}

/// The counter, which runs with 2 MHz.
struct PaperCounter {
    world: Shared,
    is_steady: bool,
}

impl Counter for PaperCounter {
    fn read(&mut self) -> u64 {
        let world = &self.world.0;
        let missed = if self.is_steady {
            0
        } else {
            world.missed.get()
        };
        2 * (world.now.get() - missed) + 1_000_000
    }

    fn rest(&mut self) {
        self.world.pass(10);
    }

    fn drop_alarm(&mut self) {
        assert!(self.world.0.alarm.get().is_none(), "it could still signal");
        self.world.0.has_signalled.set(false);
    }
}

struct PaperClock {
    world: Shared,
    listens: bool,
}

impl Server for PaperClock {
    type Request = clock::Request;

    fn request(
        &mut self,
        request: clock::Request,
        _call: &mut Call<'_, clock::Request>,
    ) -> Result<Outcome<clock::Answer>, Error> {
        let world = &self.world.0;
        world.requests.borrow_mut().push(request);
        Ok(Outcome::Answer(match request {
            clock::Request::Listen { .. } => {
                self.listens = true;
                // Whoever listens gets a first signal.
                world.has_signalled.set(true);
                clock::Answer::Listen
            }
            clock::Request::Sleep { milliseconds } => {
                self.world.sleep(1_000 * u64::from(milliseconds));
                clock::Answer::Sleep
            }
            clock::Request::Alarm { milliseconds } => {
                if !self.listens || world.is_broken.get() {
                    return Err(Error::NotAllowed);
                }
                let due = world.now.get() + 1_000 * u64::from(milliseconds);
                world.alarm.set((milliseconds != 0).then_some(due));
                clock::Answer::Alarm
            }
            _ => return Err(Error::UnknownOperation),
        }))
    }
}

/// The slot in which the clock finds the capability for the alarm.
const fn alarm_slot() -> SlotName {
    SlotName::from_raw(1_000_000)
}

struct Test {
    world: Shared,
    root: &'static StandIn<RootStandIn>,
    network: &'static Network<'static>,
    clock: Clock<PaperCounter, Node<'static, 'static>>,
}

impl Test {
    fn new(is_steady: bool) -> Self {
        let root: &'static _ = Box::leak(Box::new(StandIn::root()));
        let network: &'static Network<'_> = Box::leak(Box::new(Network::new(root)));
        let world = Shared(Rc::new(World::default()));
        let rate = ClockRate {
            per_second: 2_000_000,
            is_steady,
        };
        let counter = PaperCounter {
            world: world.clone(),
            is_steady,
        };
        let init = Root::with_calls(root.client(1));
        let limit = Limit::new(400).unwrap();
        let priority = Priority::new(5).unwrap();
        let driver = init.create(limit, priority, false).unwrap();
        init.begin(driver, StartAddress::new(0x40_0000).unwrap(), 0)
            .unwrap();
        let calls = network.root(driver.get());
        // As the program does it, before anything else.
        calls.listen(root.notification()).unwrap();
        let clock = Clock::new(calls, counter, rate, SlotName::own(50), alarm_slot());
        Self {
            world,
            root,
            network,
            clock,
        }
    }

    fn start(&self, number: u64) {
        let clock = PaperClock {
            world: self.world.clone(),
            listens: false,
        };
        let clock = Box::leak(Box::new(StandIn::new(clock)));
        // It has the same number in every stand-in.
        assert_eq!(clock.notification(), alarm_slot());
        let name = Name::new(clock::SERVICE).unwrap();
        self.network.add(number, name, clock).unwrap();
    }

    fn requests(&self) -> Vec<clock::Request> {
        self.world.0.requests.take()
    }

    /// Whether the program has asked to hear of the end of this program.
    fn watches(&self, number: u64) -> bool {
        let root = self.root.server();
        let mut requests = root.requests().iter();
        requests.any(|(_, request)| {
            matches!(request, Either::Second(programs::Request::Watch { program })
                if *program == number)
        })
    }

    /// Sleeps until the clock signals, and returns whether the alarm is over then.
    fn hear(&mut self) -> bool {
        let world = &self.world.0;
        if let Some(due) = world.alarm.get() {
            self.world.sleep(due - world.now.get());
        }
        assert!(world.has_signalled.take(), "nobody wakes the program");
        self.clock.hear_alarm()
    }
}

/// An alarm of so many thousandths of a second.
const fn alarm(milliseconds: u32) -> clock::Request {
    clock::Request::Alarm { milliseconds }
}

#[test]
fn a_steady_counter_is_enough() {
    let mut test = Test::new(true);
    assert_eq!(test.clock.now(), 0);
    test.start(20);
    assert!(test.clock.set_alarm(5_000));
    let requests = test.requests();
    assert!(matches!(requests[0], clock::Request::Listen { .. }));
    assert_eq!(requests[1..], [alarm(5_000)]);
    assert!(test.hear());
    assert_eq!(test.clock.now(), 5_000_000);
    // A signal without a reason.
    assert!(!test.clock.hear_alarm());
    // That of an old alarm sets the new one again, for the rest.
    assert!(test.clock.set_alarm(300));
    test.world.pass(100_000);
    test.requests();
    assert!(!test.clock.hear_alarm());
    assert_eq!(test.requests(), [alarm(200)]);
    assert!(test.hear());
    assert_eq!(test.clock.now(), 5_300_000);
}

#[test]
fn a_counter_that_stands_still_catches_up() {
    let mut test = Test::new(false);
    test.start(20);
    assert!(test.clock.set_alarm(250));
    // The first signal, which comes from `Listen`, would count as that of the alarm.
    assert!(!test.world.0.has_signalled.get());
    test.world.sleep(100_000);
    assert_eq!(test.clock.now(), 0);
    assert!(test.hear());
    assert_eq!(test.clock.now(), 250_000);
    // While the program works, the counter runs, and that time does not count twice.
    assert!(test.clock.set_alarm(50));
    test.world.pass(30_000);
    assert_eq!(test.clock.now(), 280_000);
    assert!(test.hear());
    assert_eq!(test.clock.now(), 300_000);
}

#[test]
fn the_signal_of_an_old_alarm_does_not_count() {
    let mut test = Test::new(false);
    test.start(20);
    assert!(test.clock.set_alarm(10));
    // It comes while the program works, right before the next one is set.
    test.world.pass(10_000);
    assert!(test.world.0.has_signalled.get());
    test.requests();
    assert!(test.clock.set_alarm(1_500));
    assert_eq!(test.requests(), [alarm(0), alarm(1_500)]);
    assert!(!test.world.0.has_signalled.get());
    assert_eq!(test.clock.now(), 10_000);
    assert!(test.hear());
    assert_eq!(test.clock.now(), 1_510_000);
    // After a signal that was heard, there is no other one.
    test.requests();
    assert!(test.clock.set_alarm(10));
    assert_eq!(test.requests(), [alarm(10)]);
    // The clock ends after it has signalled.
    test.world.pass(10_000);
    test.network.end(20);
    assert!(test.clock.hear_end());
    test.start(21);
    assert!(test.clock.set_alarm(1_000));
    assert!(!test.world.0.has_signalled.get());
    assert_eq!(test.clock.now(), 1_520_000);
}

#[test]
fn it_finds_the_next_clock() {
    for is_steady in [false, true] {
        let mut test = Test::new(is_steady);
        assert!(!test.clock.set_alarm(10));
        assert!(!test.clock.hear_end());
        test.start(20);
        assert!(test.clock.set_alarm(10));
        assert!(test.watches(20));
        // A signal without a reason.
        assert!(!test.clock.hear_end());
        test.network.end(20);
        test.world.0.alarm.set(None);
        assert!(test.clock.hear_end());
        assert!(!test.clock.hear_end());
        assert!(!test.clock.hear_alarm());
        assert!(!test.clock.set_alarm(10));
        test.start(21);
        assert!(test.clock.set_alarm(10));
        assert!(test.watches(21));
        // This one ends before the program hears of it. The next request finds its successor.
        test.network.end(21);
        test.world.0.alarm.set(None);
        test.start(22);
        test.requests();
        assert!(test.clock.set_alarm(20));
        assert_eq!(test.requests().last(), Some(&alarm(20)));
        assert!(!test.clock.hear_end());
        assert!(test.hear());
        // One that always refuses is as good as none.
        test.world.0.is_broken.set(true);
        assert!(!test.clock.set_alarm(10));
    }
}

#[test]
fn a_pause_works_without_a_clock() {
    for is_steady in [false, true] {
        let mut test = Test::new(is_steady);
        let pause = |test: &mut Test| {
            let start = test.world.0.now.get();
            let counted = test.clock.now();
            test.clock.pause(7);
            let passed = test.world.0.now.get() - start;
            assert!((7_000..7_050).contains(&passed), "{passed}");
            assert_eq!(test.clock.now() - counted, passed);
        };
        pause(&mut test);
        test.start(20);
        pause(&mut test);
        let sleep = clock::Request::Sleep { milliseconds: 7 };
        assert_eq!(test.requests()[1..], [sleep]);
        // It ends without a word.
        test.network.end(20);
        pause(&mut test);
    }
}
