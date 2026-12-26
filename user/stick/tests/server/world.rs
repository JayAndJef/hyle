//! The whole server, and everything around it on paper: the kernel, a clock, drivers with sticks,
//! and the file server. All of it runs in one Thread. Each time that the server waits, the others
//! go on, and time passes only if none of them has anything to do.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::{Rc, Weak};

use abi::SlotName;
use protocol::clock::{self, Moment, Zone};
use protocol::programs::ClockRate;
use protocol::stick as jobs;
use protocol::usb_devices::{self as devices, Ending, Task};
use protocol::{Error, Failure, Message, Name, TypedAnswer, TypedRequest};
use runtime::calls::{Receiver, ServerCalls};
use runtime::kernel::Received;
use runtime::root::{Mapping, Root};
use runtime::server::{Call, Outcome, Server, Slots};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network, Node, StandIn};
use stick::{ALARM, Front, GONE, Listeners, Order, Pump, Watch, work};

use super::paper::Stick;
use super::table::DATE;

/// The numbers of the programs.
const SERVER: u64 = 7;
pub const FILES: u64 = 12;
pub const DRIVER: u64 = 21;
/// It lets things happen.
const FATE: u64 = 40;
const FIRST_CLOCK: u64 = 100;

/// The error with which the kernel ends the server, when nobody has anything to do any more.
const END: abi::Error = abi::Error::EmptySlot;

/// How many steps the counter makes in a millisecond.
const STEPS: u64 = 2_400_000;

type Calls = Node<'static, 'static>;

/// Something that a program does.
pub enum Act {
    /// It writes to its buffer.
    Put(u64, Vec<u8>),
    /// It sends a request to `stick`, and keeps the answer.
    Ask(jobs::Request),
    /// The same to `usb-devices`.
    AskDevices(devices::Request),
    /// It begins a job, waits for the signal, and fetches the result.
    Job(jobs::Request),
    Sleep(u64),
    Do(Box<dyn FnOnce(&mut World)>),
}

/// An answer that a program has got.
#[derive(Clone, Debug, PartialEq)]
pub enum Got {
    Files(Result<jobs::Answer, Error>),
    Devices(Result<devices::Answer, Error>),
    /// The result of a job, with the path or the bytes that it has found.
    Job(Result<jobs::Outcome, Error>, Vec<u8>),
}

/// Where a program is with its job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    None,
    Begins,
    WaitsForSignal,
    Fetches,
}

/// A device at a driver.
pub struct Plugged {
    pub number: u64,
    pub stick: Stick,
    /// Whether the driver has offered it, or whether nobody wants it any more.
    is_offered: bool,
    pub is_forgotten: bool,
    pub is_gone: bool,
}

/// What makes a program a driver.
#[derive(Default)]
pub struct Driver {
    pub devices: Vec<Plugged>,
    /// How long it takes for an order, in thousandths of a second.
    pub delay: u64,
    /// After this many orders, it does not say any more how one has ended.
    pub hangs_after: Option<usize>,
    pub orders: usize,
    last: u64,
    requests: VecDeque<devices::Request>,
    /// The order in progress, when it is over, and what was in the buffer.
    current: Option<(devices::Order, u64, Vec<u8>)>,
    has_begun: bool,
}

/// A program on paper.
pub struct Program {
    pub number: u64,
    root: Root<Calls>,
    pub buffer: Option<Mapping>,
    pub acts: VecDeque<Act>,
    pub got: Vec<Got>,
    /// Signals that it has not seen yet.
    pub signals: usize,
    stage: Stage,
    sleeps_until: u64,
    /// The request that waits for its answer.
    sent: Option<Message>,
    pub driver: Option<Driver>,
}

/// Everything around the server.
pub struct World {
    me: Weak<RefCell<Self>>,
    root: &'static StandIn<RootStandIn>,
    network: &'static Network<'static>,
    /// Thousandths of a second.
    pub now: u64,
    is_steady: bool,
    counter: u64,
    bits: u64,
    alarm: Option<u64>,
    /// How many clocks there have been, and whether the last one runs.
    clocks: u64,
    has_clock: bool,
    pub programs: Vec<Program>,
    /// What the slots of the server hold: the number of the program whose Notification it is.
    slots: BTreeMap<u64, u64>,
    /// Who has sent the message that the server handles.
    caller: Option<u64>,
    pub log: Vec<String>,
    turn: usize,
    /// Whether an act of a program has changed something.
    has_changed: bool,
    /// How often the server has asked for a message.
    rounds: usize,
}

impl World {
    /// Has a clock and the file server, which has a buffer and listens.
    pub fn new() -> Rc<RefCell<Self>> {
        let root: &'static _ = Box::leak(Box::new(StandIn::root()));
        let network: &'static _ = Box::leak(Box::new(Network::new(root)));
        let world = Rc::new_cyclic(|me| {
            RefCell::new(Self {
                me: me.clone(),
                root,
                network,
                now: 1_000,
                is_steady: true,
                counter: 0,
                bits: 0,
                alarm: None,
                clocks: 0,
                has_clock: false,
                programs: Vec::new(),
                slots: BTreeMap::new(),
                caller: None,
                log: Vec::new(),
                turn: 0,
                has_changed: false,
                rounds: 0,
            })
        });
        let mut borrowed = world.borrow_mut();
        borrowed.start_clock();
        borrowed.add(FATE);
        let files = borrowed.add(FILES);
        files.acts.push_back(Act::Ask(jobs::Request::Buffer));
        files.acts.push_back(Act::Ask(listen()));
        drop(borrowed);
        world
    }

    pub fn add(&mut self, number: u64) -> &mut Program {
        self.programs.push(Program {
            number,
            root: self.network.root(number),
            buffer: None,
            acts: VecDeque::new(),
            got: Vec::new(),
            signals: 0,
            stage: Stage::None,
            sleeps_until: 0,
            sent: None,
            driver: None,
        });
        self.programs.last_mut().unwrap()
    }

    /// Adds a driver with one device, which has the number 1.
    pub fn add_driver(&mut self, number: u64, stick: Stick) -> &mut Driver {
        let program = self.add(number);
        let driver = program.driver.insert(Driver {
            delay: 1,
            ..Driver::default()
        });
        driver.plug(1, stick);
        driver
    }

    pub fn program(&mut self, number: u64) -> &mut Program {
        let mut programs = self.programs.iter_mut();
        programs.find(|program| program.number == number).unwrap()
    }

    pub fn driver(&mut self) -> &mut Driver {
        self.program(DRIVER).driver.as_mut().unwrap()
    }

    /// Lets something happen after some time.
    pub fn later(&mut self, milliseconds: u64, act: impl FnOnce(&mut Self) + 'static) {
        let fate = self.program(FATE);
        fate.acts.push_back(Act::Sleep(milliseconds));
        fate.acts.push_back(Act::Do(Box::new(act)));
    }

    /// Ends a program.
    pub fn end(&mut self, number: u64) {
        self.root.end(number);
        self.programs.retain(|program| program.number != number);
        self.slots.retain(|_, held| *held != number);
        self.bits |= GONE;
    }

    pub fn start_clock(&mut self) {
        self.clocks += 1;
        self.has_clock = true;
        let clock = PaperClock {
            world: self.me.clone(),
        };
        let clock = Box::leak(Box::new(StandIn::new(clock)));
        assert_eq!(clock.notification(), alarm_slot());
        let name = Name::new(clock::SERVICE).unwrap();
        self.network
            .add(FIRST_CLOCK + self.clocks, name, clock)
            .unwrap();
    }

    pub fn end_clock(&mut self) {
        self.has_clock = false;
        self.alarm = None;
        self.bits |= GONE;
        self.network.end(FIRST_CLOCK + self.clocks);
    }

    /// Lets the counter stand still while the server waits.
    pub const fn make_unsteady(&mut self) {
        self.is_steady = false;
    }

    /// Returns the next message for the server.
    fn next_message(&mut self) -> Option<(u64, Message)> {
        self.rounds += 1;
        assert!(self.rounds < 1_000_000, "the server goes round in circles");
        for _ in 0..self.programs.len() {
            self.turn = (self.turn + 1) % self.programs.len();
            while self.programs[self.turn].is_free(self.now) {
                match self.programs[self.turn].next_act(self.now) {
                    Next::Send(message) => {
                        let number = self.programs[self.turn].number;
                        return Some((number, message));
                    }
                    Next::Do(act) => {
                        act(self);
                        self.turn = self.turn.min(self.programs.len() - 1);
                        // Now there can be signals, or something to do for the others.
                        self.has_changed = true;
                        return None;
                    }
                    Next::Again => {}
                    Next::Nothing => break,
                }
            }
        }
        None
    }

    /// Lets time pass until something happens. Returns whether there is anything.
    fn pass(&mut self) -> bool {
        let programs = self
            .programs
            .iter()
            .filter_map(|program| program.due(self.now));
        let Some(due) = programs.chain(self.alarm).min() else {
            return false;
        };
        self.now = self.now.max(due);
        if self.alarm.is_some_and(|alarm| alarm <= self.now) {
            self.alarm = None;
            self.bits |= ALARM;
        }
        true
    }

    fn receive(&mut self, receiver: Receiver) -> Result<Received, abi::Error> {
        assert!(self.caller.is_none(), "somebody still waits for an answer");
        loop {
            if self.bits != 0 {
                return Ok(Received {
                    badge: std::mem::take(&mut self.bits),
                    label: 0,
                    words: [0; 4],
                    has_capability: false,
                    is_signal: true,
                });
            }
            if let Some((number, message)) = self.next_message() {
                self.caller = Some(number);
                let has_capability = message.capability.is_some();
                if has_capability {
                    let target = receiver.target.unwrap().raw();
                    let old = self.slots.insert(target, number);
                    assert_eq!(old, None, "the slot for capabilities is not empty");
                }
                return Ok(Received {
                    badge: number,
                    label: message.label,
                    words: message.words,
                    has_capability,
                    is_signal: false,
                });
            }
            if !std::mem::take(&mut self.has_changed) && !self.pass() {
                return Err(END);
            }
        }
    }

    fn answer(&mut self, answer: &Message) -> Result<(), abi::Error> {
        let caller = self.caller.take().ok_or(abi::Error::NoCaller)?;
        let now = self.now;
        let mut programs = self.programs.iter_mut();
        // It can have ended meanwhile.
        if let Some(program) = programs.find(|program| program.number == caller) {
            program.take_answer(answer, now);
        }
        Ok(())
    }
}

/// What a program does next.
enum Next {
    Send(Message),
    Do(Box<dyn FnOnce(&mut World)>),
    Again,
    Nothing,
}

impl Driver {
    /// Plugs a stick in.
    pub fn plug(&mut self, number: u64, stick: Stick) {
        self.devices.push(Plugged {
            number,
            stick,
            is_offered: false,
            is_forgotten: false,
            is_gone: false,
        });
    }

    /// Pulls a device out. An order in progress ends with that.
    pub fn pull(&mut self, number: u64) {
        self.device(number).is_gone = true;
        self.current = None;
        self.requests
            .push_back(devices::Request::Gone { device: number });
    }

    /// Forgets a device without saying so.
    pub fn pull_silently(&mut self, number: u64) {
        self.device(number).is_gone = true;
        self.current = None;
    }

    pub fn device(&mut self, number: u64) -> &mut Plugged {
        let mut devices = self.devices.iter_mut();
        devices.find(|device| device.number == number).unwrap()
    }
}

impl Program {
    /// Returns whether it can do something now.
    const fn is_free(&self, now: u64) -> bool {
        self.sent.is_none() && self.sleeps_until <= now
    }

    /// Returns when it can go on by itself.
    fn due(&self, now: u64) -> Option<u64> {
        let order = self
            .driver
            .as_ref()
            .and_then(|driver| driver.current.as_ref());
        let order = order.map(|(_, due, _)| *due).filter(|due| *due < u64::MAX);
        let sleep = Some(self.sleeps_until).filter(|until| *until > now);
        order
            .into_iter()
            .chain(sleep)
            .filter(|due| *due > now)
            .min()
    }

    fn send(&mut self, message: Message) -> Next {
        self.sent = Some(message);
        Next::Send(message)
    }

    fn next_act(&mut self, now: u64) -> Next {
        if self.stage == Stage::WaitsForSignal {
            if self.signals == 0 {
                return Next::Nothing;
            }
            self.signals = 0;
            self.stage = Stage::Fetches;
            return self.send(jobs::Request::Result.encode());
        }
        match self.acts.pop_front() {
            Some(Act::Put(place, bytes)) => {
                let buffer = self.buffer.as_ref().unwrap();
                buffer.write(place, &bytes).unwrap();
                Next::Again
            }
            Some(Act::Ask(request)) => self.send(request.encode()),
            Some(Act::AskDevices(request)) => self.send(request.encode()),
            Some(Act::Job(request)) => {
                self.signals = 0;
                self.stage = Stage::Begins;
                self.send(request.encode())
            }
            Some(Act::Sleep(time)) => {
                self.sleeps_until = now + time;
                Next::Again
            }
            Some(Act::Do(act)) => Next::Do(act),
            None => self.drive(now),
        }
    }

    /// Does the work of a driver.
    fn drive(&mut self, now: u64) -> Next {
        let Some(driver) = &mut self.driver else {
            return Next::Nothing;
        };
        if !std::mem::replace(&mut driver.has_begun, true) {
            driver.requests.push_back(devices::Request::Buffer);
            let notification = SlotName::own(9);
            driver
                .requests
                .push_back(devices::Request::Listen { notification });
        }
        if let Some(request) = driver.requests.pop_front() {
            return self.send(request.encode());
        }
        let mut new = driver.devices.iter_mut();
        if let Some(device) = new.find(|device| !device.is_offered && !device.is_gone) {
            device.is_offered = true;
            let request = devices::Request::Arrived {
                device: device.number,
                maker: 0x0781,
                model: 0x5567,
            };
            return self.send(request.encode());
        }
        if let Some((order, due, before)) = driver.current.take() {
            if due > now {
                driver.current = Some((order, due, before));
                return Next::Nothing;
            }
            return self.end_order(order, &before);
        }
        if self.signals > 0 {
            self.signals = 0;
            return self.send(devices::Request::Next.encode());
        }
        Next::Nothing
    }

    /// Carries out an order, and says how it has ended.
    fn end_order(&mut self, order: devices::Order, before: &[u8]) -> Next {
        let buffer = self.buffer.as_ref().unwrap();
        let mut bytes = vec![0; before.len()];
        buffer.read(0, &mut bytes).unwrap();
        assert!(bytes == before, "the buffer has changed during an order");

        let driver = self.driver.as_mut().unwrap();
        let device = driver.device(order.device);
        assert!(device.is_offered && !device.is_forgotten);
        let done = match order.task {
            Task::Send { .. } => device.stick.order(Order::Send(&bytes)),
            Task::Receive { bytes } => {
                let mut room = vec![0; bytes as usize];
                let done = device.stick.order(Order::Receive(&mut room));
                buffer.write(0, &room).unwrap();
                done
            }
            Task::Reset => device.stick.order(Order::Reset),
            Task::ClearSending => device.stick.order(Order::ClearSending),
            Task::ClearReceiving => device.stick.order(Order::ClearReceiving),
            Task::Forget | Task::PassOn => panic!("this order needs no end"),
        };
        let request = match done {
            Some(done) => devices::Request::Done {
                order: order.number.get(),
                ending: done.ending,
                bytes: done.bytes as u64,
            },
            None => {
                device.is_gone = true;
                devices::Request::Gone {
                    device: order.device,
                }
            }
        };
        self.send(request.encode())
    }

    /// Takes the answer to its request.
    fn take_answer(&mut self, answer: &Message, now: u64) {
        let request = self.sent.take().unwrap();
        if let Ok(request) = devices::Request::decode(&request) {
            let answer = understand::<devices::Answer>(&request, answer);
            if let Ok(devices::Answer::Buffer(buffer)) = answer {
                self.open_buffer(buffer.number);
            }
            match &mut self.driver {
                None => self.got.push(Got::Devices(answer)),
                Some(driver) => {
                    let answer = answer.unwrap_or_else(|error| panic!("{request:?}: {error:?}"));
                    driver.hear(&request, answer, self.buffer.as_ref(), now);
                }
            }
            return;
        }
        let request = jobs::Request::decode(&request).unwrap();
        let answer = understand::<jobs::Answer>(&request, answer);
        if let Ok(jobs::Answer::Buffer(buffer)) = answer {
            self.open_buffer(buffer.number);
        }
        match (self.stage, answer) {
            (Stage::None, answer) => self.got.push(Got::Files(answer)),
            (Stage::Begins, Ok(_)) => self.stage = Stage::WaitsForSignal,
            // A signal can come without a reason.
            (Stage::Fetches, Ok(jobs::Answer::Result(None))) => self.stage = Stage::WaitsForSignal,
            (Stage::Fetches, Ok(jobs::Answer::Result(Some(outcome)))) => {
                self.stage = Stage::None;
                let mut bytes = vec![0; 73_728];
                self.buffer.as_ref().unwrap().read(0, &mut bytes).unwrap();
                self.got.push(Got::Job(Ok(outcome), bytes));
            }
            (_, Err(error)) => {
                self.stage = Stage::None;
                self.got.push(Got::Job(Err(error), Vec::new()));
            }
            (stage, answer) => panic!("{stage:?}: {answer:?}"),
        }
    }

    fn open_buffer(&mut self, number: u64) {
        if self.buffer.is_none() {
            self.buffer = Some(self.root.map_shared(number, None).unwrap());
        }
    }
}

impl Driver {
    /// Takes the answer to a request of the driver.
    fn hear(
        &mut self,
        request: &devices::Request,
        answer: devices::Answer,
        buffer: Option<&Mapping>,
        now: u64,
    ) {
        match (request, answer) {
            (devices::Request::Arrived { device, .. }, devices::Answer::Arrived { is_wanted }) => {
                self.device(*device).is_forgotten = !is_wanted;
            }
            (_, devices::Answer::Next(Some(order))) => {
                assert!(order.number.get() > self.last, "an older order");
                assert_eq!(order.milliseconds, 30_000);
                self.last = order.number.get();
                if order.task == Task::Forget {
                    let device = self.device(order.device);
                    assert!(!device.is_forgotten && !device.is_gone);
                    device.is_forgotten = true;
                    // There can be another order behind it.
                    self.requests.push_back(devices::Request::Next);
                    return;
                }
                assert!(!self.device(order.device).is_forgotten);
                self.orders += 1;
                let hangs = self.hangs_after.is_some_and(|most| self.orders > most);
                let due = if hangs { u64::MAX } else { now + self.delay };
                let size = match order.task {
                    Task::Send { bytes } => bytes as usize,
                    _ => 0,
                };
                let mut before = vec![0; size];
                buffer.unwrap().read(0, &mut before).unwrap();
                self.current = Some((order, due, before));
            }
            _ => {}
        }
    }
}

/// Reads an answer of the server.
fn understand<A: TypedAnswer>(request: &A::Request, answer: &Message) -> Result<A, Error> {
    match A::decode(request, answer) {
        Ok(answer) => Ok(answer),
        Err(Failure::Error(error)) => Err(error),
        Err(failure) => panic!("{failure:?}"),
    }
}

/// The request for signals.
pub const fn listen() -> jobs::Request {
    jobs::Request::Listen {
        notification: SlotName::own(9),
    }
}

/// The slot in which the server has the capability for the clock.
fn alarm_slot() -> SlotName {
    StandIn::root().notification();
    SlotName::from_raw(1_000_000)
}

/// The kernel, as the server sees it.
struct Kernel(Rc<RefCell<World>>);

impl ServerCalls for Kernel {
    fn recv(&mut self, receiver: Receiver) -> Result<Received, abi::Error> {
        self.0.borrow_mut().receive(receiver)
    }

    fn reply_recv(&mut self, receiver: Receiver, answer: Message) -> Result<Received, abi::Error> {
        self.reply(receiver.reply, answer)?;
        self.recv(receiver)
    }

    fn reply(&mut self, _: SlotName, answer: Message) -> Result<(), abi::Error> {
        self.0.borrow_mut().answer(&answer)
    }

    fn signal(&mut self, notification: SlotName) -> Result<(), abi::Error> {
        let mut world = self.0.borrow_mut();
        let number = world.slots.get(&notification.raw()).copied();
        let number = number.ok_or(abi::Error::EmptySlot)?;
        world.program(number).signals += 1;
        Ok(())
    }

    fn move_capability(&mut self, from: SlotName, to: SlotName) -> Result<(), abi::Error> {
        let mut world = self.0.borrow_mut();
        let held = world.slots.remove(&from.raw());
        let held = held.ok_or(abi::Error::EmptySlot)?;
        assert_eq!(world.slots.insert(to.raw(), held), None);
        Ok(())
    }

    fn delete(&mut self, slot: SlotName) {
        self.0.borrow_mut().slots.remove(&slot.raw());
    }
}

/// A clock that signals when the time of the world has come.
struct PaperClock {
    world: Weak<RefCell<World>>,
}

impl Server for PaperClock {
    type Request = clock::Request;

    fn request(
        &mut self,
        request: clock::Request,
        _call: &mut Call<'_, clock::Request>,
    ) -> Result<Outcome<clock::Answer>, Error> {
        let world = self.world.upgrade().unwrap();
        let mut world = world.borrow_mut();
        Ok(Outcome::Answer(match request {
            clock::Request::Now => {
                let moment = Moment::new(DATE + world.now / 1_000, 0).unwrap();
                clock::Answer::Now(moment)
            }
            clock::Request::Listen { .. } => {
                // Whoever listens gets a first signal.
                world.bits |= ALARM;
                clock::Answer::Listen
            }
            clock::Request::Alarm { milliseconds } => {
                let due = world.now + u64::from(milliseconds);
                world.alarm = (milliseconds != 0).then_some(due);
                clock::Answer::Alarm
            }
            clock::Request::Zone => clock::Answer::Zone(Zone::new(60).unwrap()),
            _ => return Err(Error::UnknownOperation),
        }))
    }
}

/// Runs the server until nobody has anything to do any more.
pub fn run(world: &Rc<RefCell<World>>) {
    let (network, is_steady) = {
        let world = world.borrow();
        (world.network, world.is_steady)
    };
    let root = network.root(SERVER);
    let gone = world.borrow().root.notification();
    let listeners = Listeners {
        drivers: std::array::from_fn(|index| SlotName::own(20 + index as u32)),
        files: SlotName::own(19),
    };
    let front = Front::new(root, gone, listeners).unwrap();
    let counted = Rc::clone(world);
    let counter = move || {
        let mut world = counted.borrow_mut();
        world.counter += 1;
        if world.is_steady {
            world.now * STEPS
        } else {
            world.counter
        }
    };
    let rate = ClockRate {
        per_second: STEPS * 1_000,
        is_steady,
    };
    let watch = Watch::new(root, counter, rate, SlotName::own(18), alarm_slot());
    let slots = Slots {
        endpoint: SlotName::own(15),
        replies: [SlotName::own(16)],
        notification: Some(SlotName::own(14)),
        target: Some(SlotName::own(17)),
    };
    let log = Rc::clone(world);
    let write = move |line: std::fmt::Arguments<'_>| {
        log.borrow_mut().log.push(line.to_string());
    };
    let mut pump = Pump::new(front, slots, Kernel(Rc::clone(world)), watch, write);
    assert_eq!(work(&mut pump), END);
}

/// Returns the ending of an order for a driver that is not automatic.
pub const fn done(order: u64, bytes: u64) -> devices::Request {
    devices::Request::Done {
        order,
        ending: Ending::Worked,
        bytes,
    }
}
