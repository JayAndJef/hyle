//! The whole server, and everything around it: the kernel, a clock, drivers with sticks, and the
//! file server. All of it runs in one Thread. Each time that the server waits, the others go on,
//! and time passes only if none of them has anything to do.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::{Rc, Weak};

use abi::SlotName;
use protocol::clock;
use protocol::disk::{self, BLOCK_SIZE};
use protocol::programs::ClockRate;
use protocol::usb_devices::{self as devices, Ending, Task};
use protocol::{Error, Failure, Message, Name, TypedAnswer, TypedRequest};
use runtime::calls::{Receiver, ServerCalls};
use runtime::kernel::Received;
use runtime::root::{Mapping, Root};
use runtime::server::{Call, Outcome, Server, Slots};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network, Node, StandIn};
use stick_common::Order;
use stick_disk::{ALARM, End, Front, GONE, Patient, Pump, Settings, Watch, work};

use super::gpt::{DISK, Gpt};
use super::paper::Stick;

const SERVER: u64 = 7;
pub const FILES: u64 = 12;
pub const DRIVER: u64 = 21;
/// It lets things happen.
const FATE: u64 = 40;
const FIRST_CLOCK: u64 = 100;

/// The error with which the kernel ends the server, when nobody has anything to do any more.
const END: abi::Error = abi::Error::EmptySlot;

/// What the log says about a stick that does not know the command for its cache.
pub const UNSTORED: &str =
    "WARN stick-disk: the stick does not say when files are stored, so a power cut can damage them";

/// How the server ends if it had a stick, or still has it.
pub const SERVED: End = End::Stopped(END);

/// When everything begins.
pub const START: u64 = 1_000;

/// How many steps the counter makes in a millisecond.
const STEPS: u64 = 1_000;

/// The first sector of the partition, and the number of its blocks.
pub const FIRST: u64 = 64;
pub const BLOCKS: u64 = 256;

type Calls = Node<'static, 'static>;

/// Something that happens.
type Event = Box<dyn FnOnce(&mut World)>;

/// Something that a program does.
pub enum Act {
    /// It writes to its buffer.
    Put(u64, Vec<u8>),
    /// It sends a request to `disk`, and keeps the answer.
    Ask(disk::Request),
    /// The same to `usb-disks`.
    AskDevices(devices::Request),
    Sleep(u64),
    Do(Event),
}

/// An answer that a program has got.
#[derive(Clone, Debug, PartialEq)]
pub enum Got {
    Disk(Result<disk::Answer, Error>),
    Devices(Result<devices::Answer, Error>),
}

/// A device at a driver.
pub struct Plugged {
    pub number: u64,
    pub stick: Stick,
    is_offered: bool,
    /// Whether the server wants it.
    pub is_wanted: bool,
    /// The order with which the server has let it go.
    pub left_with: Option<Task>,
    pub is_gone: bool,
    /// Whether everything in the cache is lost when somebody resets it.
    pub loses_cache: bool,
}

/// What makes a program a driver.
#[derive(Default)]
pub struct Driver {
    pub devices: Vec<Plugged>,
    /// How long it takes for an order, in thousandths of a second.
    pub delay: u64,
    /// After this many orders, it does not say any more how one has ended.
    pub hangs_after: Option<usize>,
    /// Whether it never says that it has looked.
    pub never_looks: bool,
    pub orders: usize,
    last: u64,
    requests: VecDeque<devices::Request>,
    current: Option<(devices::Order, u64, Vec<u8>)>,
    has_begun: bool,
    has_looked: bool,
}

/// A program on paper.
pub struct Program {
    pub number: u64,
    root: Root<Calls>,
    pub buffer: Option<Mapping>,
    pub acts: VecDeque<Act>,
    pub got: Vec<Got>,
    /// How long it has waited for each answer.
    pub waited: Vec<u64>,
    pub signals: usize,
    sleeps_until: u64,
    /// The request that waits for its answer, and since when.
    sent: Option<(Message, u64)>,
    pub driver: Option<Driver>,
}

/// Everything around the server.
pub struct World {
    me: Weak<RefCell<Self>>,
    root: &'static StandIn<RootStandIn>,
    network: &'static Network<'static>,
    /// Thousandths of a second.
    pub now: u64,
    /// How many steps the counter has made while the server did not wait.
    counter: u64,
    bits: u64,
    alarm: Option<u64>,
    clocks: u64,
    has_clock: bool,
    pub programs: Vec<Program>,
    /// What the slots of the server hold: the number of the program whose Notification it is.
    slots: BTreeMap<u64, u64>,
    /// Who waits at which Reply.
    callers: BTreeMap<u64, u64>,
    pub log: Vec<String>,
    /// The settings of the server.
    pub settings: String,
    /// When the server has offered `disk`.
    pub offered: Option<u64>,
    /// The number of the present file server.
    files: u64,
    /// Happens right before the next `flush` is answered.
    at_flush: Option<Event>,
    /// How many commands for the cache the stick has got until the last `flush`.
    stored_at: usize,
    /// Whether the root program refuses that.
    pub refuses_offer: bool,
    turn: usize,
    has_changed: bool,
    rounds: usize,
}

impl World {
    /// Has a clock, a file server with a buffer, and one driver without sticks.
    pub fn new() -> Rc<RefCell<Self>> {
        let root: &'static _ = Box::leak(Box::new(StandIn::root()));
        let network: &'static _ = Box::leak(Box::new(Network::new(root)));
        let world = Rc::new_cyclic(|me| {
            RefCell::new(Self {
                me: me.clone(),
                root,
                network,
                now: START,
                counter: 0,
                bits: 0,
                alarm: None,
                clocks: 0,
                has_clock: false,
                programs: Vec::new(),
                slots: BTreeMap::new(),
                callers: BTreeMap::new(),
                log: Vec::new(),
                settings: format!("drivers=1 boot-disk={DISK}"),
                offered: None,
                files: FILES,
                at_flush: None,
                stored_at: 0,
                refuses_offer: false,
                turn: 0,
                has_changed: false,
                rounds: 0,
            })
        });
        let mut borrowed = world.borrow_mut();
        borrowed.start_clock();
        borrowed.add(FATE);
        let files = borrowed.add(FILES);
        files.ask(disk::Request::Buffer);
        borrowed.add_driver(DRIVER);
        drop(borrowed);
        world
    }

    /// The same, with the right stick.
    pub fn with(stick: Stick) -> Rc<RefCell<Self>> {
        let world = Self::new();
        world.borrow_mut().driver().plug(1, stick);
        world
    }

    pub fn add(&mut self, number: u64) -> &mut Program {
        self.programs.push(Program {
            number,
            root: self.network.root(number),
            buffer: None,
            acts: VecDeque::new(),
            got: Vec::new(),
            waited: Vec::new(),
            signals: 0,
            sleeps_until: 0,
            sent: None,
            driver: None,
        });
        self.programs.last_mut().unwrap()
    }

    pub fn add_driver(&mut self, number: u64) -> &mut Driver {
        self.add(number).driver.insert(Driver {
            delay: 1,
            ..Driver::default()
        })
    }

    pub fn program(&mut self, number: u64) -> &mut Program {
        let mut programs = self.programs.iter_mut();
        programs.find(|program| program.number == number).unwrap()
    }

    fn has_program(&self, number: u64) -> bool {
        self.programs.iter().any(|program| program.number == number)
    }

    pub fn driver(&mut self) -> &mut Driver {
        self.program(DRIVER).driver.as_mut().unwrap()
    }

    /// Returns the stick with the number 1.
    pub fn stick(&mut self) -> &mut Stick {
        &mut self.driver().device(1).stick
    }

    pub fn files(&mut self) -> &mut Program {
        self.program(self.files)
    }

    /// Ends the file server, and starts another one.
    pub fn next_files(&mut self) {
        self.end(self.files);
        // No other program has such a number.
        self.files += 1_000;
        self.add(self.files).ask(disk::Request::Buffer);
    }

    /// Lets something happen after the work for the next `flush`, right before its answer.
    pub fn at_flush(&mut self, act: impl FnOnce(&mut Self) + 'static) {
        self.at_flush = Some(Box::new(act));
    }

    /// Returns what must hold every block, if the last answer says that a `flush` has worked. That
    /// is what the stick has stored. If it does not know the command for that, it is what the stick
    /// has at all. Call this after each `flush`.
    pub fn after_flush(&mut self) -> Option<Vec<u8>> {
        let has_worked = self.files().answers().last() == Some(&Ok(disk::Answer::Flush));
        let knows_cache = self.log.iter().all(|line| line != UNSTORED);
        let stick = self.stick();
        let now = stick.count(0x35);
        let contents = if knows_cache {
            stick.stored.clone().unwrap()
        } else {
            stick.bytes.clone()
        };
        let before = std::mem::replace(&mut self.stored_at, now);
        if !knows_cache {
            assert_eq!(
                now, before,
                "the stick has got a command that it does not know"
            );
        } else if has_worked {
            assert!(now > before, "nothing was stored");
        }
        has_worked.then_some(contents)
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
        self.callers.retain(|_, caller| *caller != number);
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

    /// Returns the next message for the server.
    fn next_message(&mut self) -> Option<(u64, Message)> {
        self.rounds += 1;
        assert!(self.rounds < 1_000_000, "the server goes round in circles");
        for _ in 0..self.programs.len() {
            self.turn = (self.turn + 1) % self.programs.len();
            let is_client = self.programs[self.turn].driver.is_none();
            let number = self.programs[self.turn].number;
            if is_client && number != FATE && self.offered.is_none() {
                // It cannot connect yet.
                continue;
            }
            while self.programs[self.turn].is_free(self.now) {
                match self.programs[self.turn].next_act(self.now) {
                    Next::Send(message) => return Some((number, message)),
                    Next::Do(act) => {
                        act(self);
                        self.turn = self.turn.min(self.programs.len() - 1);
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
        let reply = receiver.reply.raw();
        assert!(!self.callers.contains_key(&reply), "this Reply is in use");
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
                self.callers.insert(reply, number);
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

    fn answer(&mut self, reply: SlotName, answer: &Message) -> Result<(), abi::Error> {
        let caller = self.callers.get(&reply.raw()).copied();
        if caller.is_some_and(|caller| self.program(caller).waits_for_flush())
            && let Some(act) = self.at_flush.take()
        {
            act(self);
        }
        let caller = self.callers.remove(&reply.raw());
        let caller = caller.ok_or(abi::Error::NoCaller)?;
        let now = self.now;
        self.program(caller).take_answer(answer, now);
        Ok(())
    }

    /// Checks that no stick has got a write, apart from the one that the server uses. Before it
    /// serves, that one has got at most the command for the cache.
    fn check_untouched(&self, may_serve: bool) {
        for program in &self.programs {
            let devices = program.driver.iter().flat_map(|driver| &driver.devices);
            for device in devices {
                let writes = device.stick.count(0x2a) + device.stick.count(0x35);
                let is_used = may_serve && device.is_wanted && !passed_on(device);
                let is_tested = device.is_wanted && !passed_on(device);
                let only_cache = is_tested && device.stick.count(0x2a) == 0;
                assert!(is_used || only_cache || writes == 0, "a write too early");
            }
        }
    }
}

fn passed_on(device: &Plugged) -> bool {
    device.left_with == Some(Task::PassOn)
}

/// What a program does next.
enum Next {
    Send(Message),
    Do(Event),
    Again,
    Nothing,
}

impl Driver {
    /// Plugs a stick in.
    pub fn plug(&mut self, number: u64, stick: Stick) -> &mut Plugged {
        self.devices.push(Plugged {
            number,
            stick,
            is_offered: false,
            is_wanted: false,
            left_with: None,
            is_gone: false,
            loses_cache: false,
        });
        self.devices.last_mut().unwrap()
    }

    /// Pulls a device out. An order in progress ends with that.
    pub fn pull(&mut self, number: u64) {
        self.device(number).is_gone = true;
        self.current = None;
        self.requests
            .push_back(devices::Request::Gone { device: number });
    }

    pub fn device(&mut self, number: u64) -> &mut Plugged {
        let mut devices = self.devices.iter_mut();
        devices.find(|device| device.number == number).unwrap()
    }
}

impl Plugged {
    /// Carries out an order. A reset, a sense key 6, and an error about an earlier command can empty
    /// the cache.
    fn order(&mut self, order: Order<'_>) -> Option<stick_common::Done> {
        let events = |stick: &Stick| {
            let reasons = stick.reasons_at.values();
            let events = reasons.filter(|(key, _)| *key == 6).count();
            let forms = stick.forms_at.values();
            let earlier = forms.filter(|form| **form != 0x70).count();
            (stick.resets, events, earlier)
        };
        let before = events(&self.stick);
        let done = self.stick.order(order);
        if self.loses_cache
            && before != events(&self.stick)
            && let Some(stored) = &self.stick.stored
        {
            self.stick.bytes.clone_from(stored);
        }
        done
    }
}

impl Program {
    pub fn ask(&mut self, request: disk::Request) {
        self.acts.push_back(Act::Ask(request));
    }

    pub fn sleep(&mut self, milliseconds: u64) {
        self.acts.push_back(Act::Sleep(milliseconds));
    }

    /// Lets something happen when all acts before it are over.
    pub fn then(&mut self, act: impl FnOnce(&mut World) + 'static) {
        self.acts.push_back(Act::Do(Box::new(act)));
    }

    /// Fills blocks with this byte, and begins to write them.
    pub fn write(&mut self, first: u64, count: u64, place: u64, byte: u8) {
        let bytes = vec![byte; (count * BLOCK_SIZE) as usize];
        self.acts.push_back(Act::Put(place * 65_536, bytes));
        self.ask(disk::Request::BeginWrite {
            first,
            count,
            place,
        });
    }

    pub fn read(&mut self, first: u64, count: u64, place: u64) {
        self.ask(disk::Request::BeginRead {
            first,
            count,
            place,
        });
    }

    pub fn finish(&mut self, place: u64) {
        self.ask(disk::Request::Finish { place });
    }

    /// Returns all answers to requests for `disk` behind the buffer.
    pub fn answers(&self) -> Vec<Result<disk::Answer, Error>> {
        let answers = self.got.iter().skip(1).map(|got| match got {
            Got::Disk(answer) => *answer,
            Got::Devices(answer) => panic!("{answer:?}"),
        });
        answers.collect()
    }

    /// Returns what is in a place of the buffer.
    pub fn place(&self, place: u64, bytes: usize) -> Vec<u8> {
        let mut found = vec![0; bytes];
        let buffer = self.buffer.as_ref().unwrap();
        buffer.read(place * 65_536, &mut found).unwrap();
        found
    }

    /// Returns whether it waits for the answer to a `flush`.
    fn waits_for_flush(&self) -> bool {
        let sent = self.sent.as_ref();
        sent.is_some_and(|(message, _)| *message == disk::Request::Flush.encode())
    }

    const fn is_free(&self, now: u64) -> bool {
        self.sent.is_none() && self.sleeps_until <= now
    }

    /// Returns when it can go on by itself.
    fn due(&self, now: u64) -> Option<u64> {
        let driver = self.driver.as_ref();
        let order = driver.and_then(|driver| driver.current.as_ref());
        let order = order.map(|(_, due, _)| *due).filter(|due| *due < u64::MAX);
        order
            .into_iter()
            .chain([self.sleeps_until])
            .filter(|due| *due > now)
            .min()
    }

    fn send(&mut self, message: Message, now: u64) -> Next {
        self.sent = Some((message, now));
        Next::Send(message)
    }

    fn next_act(&mut self, now: u64) -> Next {
        match self.acts.pop_front() {
            Some(Act::Put(place, bytes)) => {
                // Without a buffer, the request after it fails.
                if let Some(buffer) = &self.buffer {
                    buffer.write(place, &bytes).unwrap();
                }
                Next::Again
            }
            Some(Act::Ask(request)) => self.send(request.encode(), now),
            Some(Act::AskDevices(request)) => self.send(request.encode(), now),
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
            return self.send(request.encode(), now);
        }
        let mut new = driver.devices.iter_mut();
        if let Some(device) = new.find(|device| !device.is_offered && !device.is_gone) {
            device.is_offered = true;
            let request = devices::Request::Arrived {
                device: device.number,
                maker: 0x0781,
                model: 0x5567 + device.number as u16 - 1,
            };
            return self.send(request.encode(), now);
        }
        if !driver.never_looks && !std::mem::replace(&mut driver.has_looked, true) {
            return self.send(devices::Request::Looked.encode(), now);
        }
        if let Some((order, due, before)) = driver.current.take() {
            if due > now {
                driver.current = Some((order, due, before));
                return Next::Nothing;
            }
            return self.end_order(order, &before, now);
        }
        if self.signals > 0 {
            self.signals = 0;
            return self.send(devices::Request::Next.encode(), now);
        }
        Next::Nothing
    }

    /// Carries out an order, and says how it has ended.
    fn end_order(&mut self, order: devices::Order, before: &[u8], now: u64) -> Next {
        let buffer = self.buffer.as_ref().unwrap();
        let mut bytes = vec![0; before.len()];
        buffer.read(0, &mut bytes).unwrap();
        assert!(bytes == before, "the buffer has changed during an order");

        let driver = self.driver.as_mut().unwrap();
        let device = driver.device(order.device);
        assert!(device.is_wanted && device.left_with.is_none());
        let done = match order.task {
            Task::Send { .. } => device.order(Order::Send(&bytes)),
            Task::Receive { bytes } => {
                let mut room = vec![0; bytes as usize];
                let done = device.order(Order::Receive(&mut room));
                buffer.write(0, &room).unwrap();
                done
            }
            Task::Reset => device.order(Order::Reset),
            Task::ClearSending => device.order(Order::ClearSending),
            Task::ClearReceiving => device.order(Order::ClearReceiving),
            Task::Forget | Task::PassOn => panic!("this order needs no end"),
        };
        let request = match done {
            Some(done) => {
                let request = devices::Request::Done {
                    order: order.number.get(),
                    ending: done.ending,
                    bytes: done.bytes as u64,
                };
                if done.ending == Ending::TookTooLong {
                    // The driver waits for the whole time of the order.
                    self.sleeps_until = now + u64::from(order.milliseconds);
                    driver.requests.push_back(request);
                    return Next::Again;
                }
                request
            }
            None => {
                device.is_gone = true;
                devices::Request::Gone {
                    device: order.device,
                }
            }
        };
        self.send(request.encode(), now)
    }

    /// Takes the answer to its request.
    fn take_answer(&mut self, answer: &Message, now: u64) {
        let (request, since) = self.sent.take().unwrap();
        // Everybody gets an answer within the time of the page.
        assert!(now - since <= 20_000, "somebody has waited too long");
        if let Ok(request) = devices::Request::decode(&request) {
            assert_eq!(now, since, "a driver has waited");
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
        let request = disk::Request::decode(&request).unwrap();
        let answer = understand::<disk::Answer>(&request, answer);
        if let Ok(disk::Answer::Buffer(buffer)) = answer {
            self.open_buffer(buffer.number);
        }
        self.got.push(Got::Disk(answer));
        self.waited.push(now - since);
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
                self.device(*device).is_wanted = is_wanted;
            }
            (_, devices::Answer::Next(Some(order))) => {
                assert!(order.number.get() > self.last, "an older order");
                self.last = order.number.get();
                if matches!(order.task, Task::Forget | Task::PassOn) {
                    let device = self.device(order.device);
                    assert!(device.is_wanted && device.left_with.is_none() && !device.is_gone);
                    device.left_with = Some(order.task);
                    // There can be another order behind it.
                    self.requests.push_back(devices::Request::Next);
                    return;
                }
                assert!((1..=10_000).contains(&order.milliseconds));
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

/// The slot in which the server has the capability for the clock.
fn alarm_slot() -> SlotName {
    SlotName::from_raw(1_000_000)
}

/// The kernel, as the server sees it.
struct Kernel(Rc<RefCell<World>>);

impl ServerCalls for Kernel {
    fn recv(&mut self, receiver: Receiver) -> Result<Received, abi::Error> {
        self.0.borrow_mut().receive(receiver)
    }

    fn reply_recv(&mut self, receiver: Receiver, answer: Message) -> Result<Received, abi::Error> {
        match self.reply(receiver.reply, answer) {
            // The caller can disappear at any time.
            Ok(()) | Err(abi::Error::NoCaller) => self.recv(receiver),
            Err(error) => Err(error),
        }
    }

    fn reply(&mut self, reply: SlotName, answer: Message) -> Result<(), abi::Error> {
        self.0.borrow_mut().answer(reply, &answer)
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
            _ => return Err(Error::UnknownOperation),
        }))
    }
}

/// Runs the server until it ends, or nobody has anything to do any more.
pub fn run(world: &Rc<RefCell<World>>) -> End {
    let (network, gone, words) = {
        let world = world.borrow();
        let words = world.settings.clone();
        (world.network, world.root.notification(), words)
    };
    let settings = Settings::read(words.split(' '), |mistake| panic!("{mistake}")).unwrap();
    let root = network.root(SERVER);
    let listeners = std::array::from_fn(|index| SlotName::own(20 + index as u32));
    let front = Front::new(root, gone, listeners, settings).unwrap();
    let counted = Rc::clone(world);
    let counter = move || {
        let world = counted.borrow();
        world.now * STEPS + world.counter
    };
    let rate = ClockRate {
        per_second: STEPS * 1_000,
        is_steady: true,
    };
    let watch = Watch::new(root, counter, rate, SlotName::own(18), alarm_slot());
    let rested = Rc::clone(world);
    let time = Patient::new(watch, move || {
        // A thousandth of a second passes, and `init` can start another clock.
        let mut world = rested.borrow_mut();
        world.now += 1;
        let _ = world.next_message_of_fate();
    });
    let slots = Slots {
        endpoint: SlotName::own(15),
        replies: [SlotName::own(16), SlotName::own(13)],
        notification: Some(SlotName::own(14)),
        target: Some(SlotName::own(17)),
    };
    let log = Rc::clone(world);
    let write = move |line: std::fmt::Arguments<'_>| {
        log.borrow_mut().log.push(line.to_string());
    };
    let mut pump = Pump::new(front, slots, Kernel(Rc::clone(world)), time, write);
    let offering = Rc::clone(world);
    let end = work(&mut pump, move || {
        let mut world = offering.borrow_mut();
        world.check_untouched(false);
        if world.has_program(DRIVER) && !world.driver().devices.is_empty() {
            world.stored_at = world.stick().count(0x35);
        }
        if world.refuses_offer {
            return Err(Error::NotAllowed.into());
        }
        world.offered = Some(world.now);
        Ok(())
    });
    let world = world.borrow();
    world.check_untouched(world.offered.is_some());
    assert!(world.log.len() <= 20, "{:?}", world.log);
    end
}

impl World {
    /// Lets things happen while the server is busy.
    fn next_message_of_fate(&mut self) -> Option<()> {
        let now = self.now;
        let fate = self.program(FATE);
        while fate.is_free(now) {
            match fate.next_act(now) {
                Next::Do(act) => {
                    act(self);
                    return Some(());
                }
                Next::Again => {}
                Next::Send(_) | Next::Nothing => break,
            }
        }
        None
    }
}

/// A stick with sectors of 512 bytes, and with this table.
pub fn stick_with(gpt: &Gpt) -> Stick {
    sized_stick(gpt, 512)
}

pub fn sized_stick(gpt: &Gpt, sector: usize) -> Stick {
    let own = gpt.entries[0];
    let count = own.last + 100;
    let mut bytes: Vec<u8> = gpt.sectors(sector, count).concat();
    bytes.resize(count as usize * sector, 0);
    let mut stick = Stick::new(bytes, sector, own.first..own.last + 1);
    stick.stored = Some(stick.bytes.clone());
    stick
}

/// The table of the right stick.
pub fn right() -> Gpt {
    Gpt::new(FIRST, FIRST + BLOCKS * 8 - 1)
}

/// The stick with `/home`.
pub fn home() -> Stick {
    stick_with(&right())
}

/// Another stick with a partition of Hyle.
pub fn other() -> Stick {
    let mut gpt = right();
    gpt.disk = super::gpt::LINUX;
    stick_with(&gpt)
}

/// Returns a block of the partition.
pub fn block(bytes: &[u8], block: u64) -> &[u8] {
    let start = (FIRST * 512 + block * BLOCK_SIZE) as usize;
    &bytes[start..start + BLOCK_SIZE as usize]
}

/// Returns an answer of a driver that is not automatic.
pub const fn done(order: u64, bytes: u64) -> devices::Request {
    devices::Request::Done {
        order,
        ending: Ending::Worked,
        bytes,
    }
}
