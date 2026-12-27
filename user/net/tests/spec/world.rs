//! `net` with everything that it needs, and the programs that use it.
//!
//! Programs send plain numbers and get plain numbers back, as the tables in the pages have them.

use std::cell::{Cell, RefCell, RefMut};
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::rc::Rc;

use abi::SlotName;
use net::{ALARM, Clock, NetServer, REPLIES};
use protocol::programs::{ClockRate, Permission};
use protocol::{
    Error, Failure, Message, Name, ProgramNumber, TypedAnswer, TypedRequest, clock, random,
};
use runtime::root::{Mapping, Root};
use runtime::server::{Call, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Network, Node, Pending, StandIn};

use crate::judge::{Flow, Judge, Place};
use crate::lan::{ALIVE, CARD, Dice, FRIEND, Lan, Manner, Offer, Peer};
use crate::wire::{Frame, Mac, Segment};

/// The label of an answer that reports an error, and its first word.
pub type Wrong = (u64, u64);
pub type Words = [u64; 4];

pub const UNKNOWN: Wrong = (1, 0);
pub const NOT_FOUND: Wrong = (3, 0);
pub const NOT_ALLOWED: Wrong = (4, 0);
pub const EXISTS: Wrong = (5, 0);
pub const LIMIT: Wrong = (6, 0);
pub const GONE: Wrong = (8, 0);
pub const NO_NETWORK: Wrong = (100, 0);
pub const REFUSED: Wrong = (101, 0);
pub const TIMED_OUT: Wrong = (102, 0);
pub const RESET: Wrong = (103, 0);
pub const NO_ANSWER: Wrong = (104, 0);

pub const fn wrong(word: u64) -> Wrong {
    (2, word)
}

// The labels, as the pages have them.
pub const CONNECT: u64 = 0x11_0010;
pub const FINISH: u64 = 0x11_0011;
pub const LISTEN: u64 = 0x11_0012;
pub const ACCEPT: u64 = 0x11_0013;
pub const STOP: u64 = 0x11_0014;
pub const ENDS: u64 = 0x11_0015;
pub const LOOK_UP: u64 = 0x11_0016;
pub const PING: u64 = 0x11_0017;
pub const STATE: u64 = 0x11_0018;
pub const CARD_INFO: u64 = 0x11_0019;
pub const BUFFER: u64 = 0x5_0001;
pub const READ: u64 = 0x5_0010;
pub const WRITE: u64 = 0x5_0011;
pub const CLOSE: u64 = 0x5_0012;
pub const ADMIT: u64 = 0x5_0013;
pub const TAKE_BACK: u64 = 0x5_0014;
pub const KIND: u64 = 0x5_0015;
pub const READ_NOW: u64 = 0x5_0016;
pub const WRITE_NOW: u64 = 0x5_0017;
pub const READY: u64 = 0x5_0018;
/// `listen` of the streams, and not of the network.
pub const HEAR: u64 = 0x5_0019;
pub const CARD_BUFFER: u64 = 0x12_0001;
pub const CARD_LISTEN: u64 = 0x12_0010;
pub const ARRIVED: u64 = 0x12_0011;
pub const CARD_GONE: u64 = 0x12_0012;
pub const CABLE: u64 = 0x12_0013;
pub const EXCHANGE: u64 = 0x12_0014;

pub const DRIVER: u64 = 10;
const NET: u64 = 9;

/// Turns an address into a word.
pub fn word(address: Ipv4Addr) -> u64 {
    u64::from(u32::from(address))
}

/// Any request, and any answer.
#[derive(Clone, Copy, Debug)]
pub struct Plain(Message);

impl TypedRequest for Plain {
    type Answer = PlainAnswer;

    fn encode(&self) -> Message {
        self.0
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        Ok(Self(*message))
    }
}

pub struct PlainAnswer(Message);

impl TypedAnswer for PlainAnswer {
    type Request = Plain;

    fn encode(&self) -> Message {
        self.0
    }

    fn decode(_: &Plain, message: &Message) -> Result<Self, Failure> {
        Ok(Self(*message))
    }
}

type Counter = Box<dyn FnMut() -> u64>;
type Tested = NetServer<Counter, Node<'static, 'static>>;

/// The time, and what `clock` knows.
#[derive(Default)]
pub struct Time {
    /// In millionths of a second.
    now: Cell<u64>,
    alarm: Cell<Option<u64>>,
    has_signalled: Cell<bool>,
}

struct PaperClock {
    time: Rc<Time>,
    has_listener: bool,
}

impl Server for PaperClock {
    type Request = clock::Request;

    fn request(
        &mut self,
        request: clock::Request,
        _: &mut Call<'_, clock::Request>,
    ) -> Result<Outcome<clock::Answer>, Error> {
        let time = &self.time;
        Ok(Outcome::Answer(match request {
            clock::Request::Listen { .. } => {
                self.has_listener = true;
                time.has_signalled.set(true);
                clock::Answer::Listen
            }
            clock::Request::Alarm { milliseconds } => {
                if !self.has_listener {
                    return Err(Error::NotAllowed);
                }
                let due = time.now.get() + 1_000 * u64::from(milliseconds);
                time.alarm.set((milliseconds != 0).then_some(due));
                clock::Answer::Alarm
            }
            other => panic!("`net` may not wait, and needs nothing else: {other:?}"),
        }))
    }
}

/// `random`, which counts how often somebody asks.
struct PaperRandom {
    dice: Dice,
    draws: Rc<Cell<u64>>,
}

impl Server for PaperRandom {
    type Request = random::Request;

    fn request(
        &mut self,
        request: random::Request,
        _: &mut Call<'_, random::Request>,
    ) -> Result<Outcome<random::Answer>, Error> {
        assert_eq!(request, random::Request::Draw);
        self.draws.set(self.draws.get() + 1);
        let words = [(); 4].map(|()| self.dice.word());
        Ok(Outcome::Answer(random::Answer::Draw { words }))
    }
}

fn leak<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

fn name(name: &str) -> Name {
    Name::new(name).unwrap()
}

pub struct Driver {
    pub number: u64,
    pub notification: SlotName,
    pub buffer: Mapping,
    heard: Cell<u64>,
    /// How many packets it can send at once.
    pub room: Cell<u64>,
    pub has_more: Cell<bool>,
}

pub struct World {
    pub time: Rc<Time>,
    pub root: &'static StandIn<RootStandIn>,
    network: &'static Network<'static>,
    pub net: &'static StandIn<Tested, REPLIES>,
    lan: RefCell<Lan>,
    judge: RefCell<Judge>,
    driver: RefCell<Option<Rc<Driver>>>,
    /// Every packet of `net` since the last look, with its time.
    log: RefCell<Vec<(u64, Frame)>>,
    pub draws: Rc<Cell<u64>>,
    clock: Cell<u64>,
    random: Cell<u64>,
    /// The next program that asks for the state.
    asker: Cell<u64>,
    /// The buffers of the programs, by their numbers.
    buffers: RefCell<BTreeMap<u64, Rc<Mapping>>>,
}

impl World {
    /// Starts only `net`.
    pub fn alone() -> Self {
        let root: &'static _ = leak(StandIn::root());
        let network: &'static Network<'static> = leak(Network::new(root));
        let time = Rc::new(Time::default());
        let counter: Counter = {
            let time = Rc::clone(&time);
            Box::new(move || 3 * time.now.get() + 1_000_003)
        };
        let rate = ClockRate {
            per_second: 3_000_000,
            is_steady: true,
        };
        let calls = network.root(NET);
        // The first capability of each clock on paper.
        let alarm = SlotName::own(1_000_000);
        let clock = Clock::new(calls, counter, rate, SlotName::own(50), alarm);
        let slots = [60, 61, 62, 63, 64].map(SlotName::own);
        let server = NetServer::new(calls, clock, root.notification(), slots).unwrap();
        let net = leak(StandIn::with_replies(server));
        network.add(NET, name("network"), net).unwrap();
        Self {
            time,
            root,
            network,
            net,
            lan: RefCell::new(Lan::new()),
            judge: RefCell::new(Judge::new(CARD, 1_514)),
            driver: RefCell::new(None),
            log: RefCell::new(Vec::new()),
            draws: Rc::new(Cell::new(0)),
            clock: Cell::new(1_000_000),
            random: Cell::new(2_000_000),
            asker: Cell::new(3_000_000),
            buffers: RefCell::new(BTreeMap::new()),
        }
    }

    /// Starts `net`, `clock` and `random`, but no driver.
    pub fn without_card() -> Self {
        let world = Self::alone();
        world.start_clock();
        world.start_random(1);
        world
    }

    /// Starts everything, and waits for the address.
    pub fn new() -> Self {
        Self::with(|_| {})
    }

    /// The same, with other computers that behave differently.
    pub fn with(change: impl FnOnce(&mut Lan)) -> Self {
        let world = Self::without_card();
        change(&mut world.lan());
        world.start_driver(1_514);
        world.run();
        assert_eq!(world.state()[0], 3, "there is no address");
        world.take();
        world
    }

    pub fn start_clock(&self) {
        let clock = leak(StandIn::new(PaperClock {
            time: Rc::clone(&self.time),
            has_listener: false,
        }));
        assert_eq!(clock.notification(), SlotName::own(1_000_000));
        self.clock.set(self.clock.get() + 1);
        let add = self.network.add(self.clock.get(), name("clock"), clock);
        add.unwrap();
    }

    pub fn start_random(&self, seed: u64) {
        let random = leak(StandIn::new(PaperRandom {
            dice: Dice::new(seed),
            draws: Rc::clone(&self.draws),
        }));
        self.random.set(self.random.get() + 1);
        let add = self.network.add(self.random.get(), name("random"), random);
        add.unwrap();
    }

    pub fn end_clock(&self) {
        self.time.alarm.set(None);
        self.time.has_signalled.set(false);
        self.end(self.clock.get());
    }

    pub fn end_random(&self) {
        self.end(self.random.get());
    }

    /// Ends a program, and tells everybody.
    pub fn end(&self, program: u64) {
        let driver = self.driver.borrow().clone();
        if driver.is_some_and(|driver| driver.number == program) {
            *self.driver.borrow_mut() = None;
            self.lan().clear();
        }
        self.buffers.borrow_mut().remove(&program);
        self.net.client(program).end();
        self.network.end(program);
    }

    pub fn lan(&self) -> RefMut<'_, Lan> {
        self.lan.borrow_mut()
    }

    pub fn judge(&self) -> RefMut<'_, Judge> {
        self.judge.borrow_mut()
    }

    pub fn peer(&self, flow: Flow) -> RefMut<'_, Peer> {
        RefMut::map(self.lan.borrow_mut(), |lan| {
            lan.peers.get_mut(&flow).expect("no such connection")
        })
    }

    pub fn driver(&self) -> Rc<Driver> {
        self.driver.borrow().clone().expect("no driver")
    }

    pub fn program(&self, number: u64) -> Program<'_> {
        Program {
            world: self,
            number,
            client: self.net.client(number),
        }
    }

    /// Returns a program that may connect only to these names.
    pub fn limited(&self, number: u64, names: &[&str]) -> Program<'_> {
        let names: Vec<_> = names
            .iter()
            .map(|one| (name(one), Permission::Connect))
            .collect();
        let program = ProgramNumber::new(number).unwrap();
        self.root.server().allow_only(program, &names);
        self.program(number)
    }

    pub fn set_creator(&self, program: u64, creator: u64) {
        let [program, creator] = [program, creator].map(|one| ProgramNumber::new(one).unwrap());
        self.root.server().set_creator(program, creator);
    }

    /// Makes a program ready to offer a card.
    pub fn make_driver(&self, number: u64) -> Driver {
        let program = self.program(number);
        let notification = self.net.notification();
        let answer = program.send(CARD_LISTEN, [0; 4], Some(notification));
        assert_eq!(answer.now(), Ok([0; 4]));
        let [share, pages, 0, 0] = program.ask(CARD_BUFFER, [0; 4]).unwrap() else {
            panic!("words that are not used");
        };
        assert_eq!(pages, 64);
        let root = Root::with_calls(self.root.client(number));
        Driver {
            number,
            notification,
            buffer: root.map_shared(share, None).unwrap(),
            heard: Cell::new(0),
            room: Cell::new(64),
            has_more: Cell::new(false),
        }
    }

    /// Makes this the driver that hands over the packets.
    pub fn use_driver(&self, driver: Driver) {
        *self.driver.borrow_mut() = Some(Rc::new(driver));
    }

    /// Starts the driver, whose network takes packets of this size.
    pub fn start_driver(&self, largest: u64) {
        let driver = self.make_driver(DRIVER);
        self.judge().largest = usize::try_from(largest).unwrap();
        let words = [mac_word(CARD), 1, largest, 0];
        let answer = self.program(DRIVER).ask(ARRIVED, words);
        assert_eq!(answer, Ok([1, 0, 0, 0]), "`net` does not want the card");
        self.use_driver(driver);
    }

    /// Hands over packets, and returns those of `net` as they lie in the buffer.
    pub fn exchange(&self, driver: &Driver, packets: &[Vec<u8>]) -> Result<Vec<Vec<u8>>, Wrong> {
        for (place, packet) in (0..).step_by(2_048).zip(packets) {
            let length = u16::try_from(packet.len()).unwrap().to_le_bytes();
            driver.buffer.write(place, &length).unwrap();
            let part = &packet[..packet.len().min(2_032)];
            driver.buffer.write(place + 16, part).unwrap();
        }
        let room = driver.room.get();
        let words = [packets.len() as u64, room, 0, 0];
        let [count, more, 0, 0] = self.program(driver.number).ask(EXCHANGE, words)? else {
            panic!("words that are not used");
        };
        assert!(count <= room, "more packets than the driver can send");
        assert!(more <= 1);
        driver.has_more.set(more == 1);
        Ok((0..count)
            .map(|index| {
                let place = 2_048 * (64 + index);
                let mut length = [0; 2];
                driver.buffer.read(place, &mut length).unwrap();
                let mut packet = vec![0; u16::from_le_bytes(length).into()];
                driver.buffer.read(place + 16, &mut packet).unwrap();
                packet
            })
            .collect())
    }

    /// Returns whether `net` has signalled since the last call.
    pub fn hears(&self, driver: &Driver) -> bool {
        let signals = self.net.signals(driver.notification);
        driver.heard.replace(signals) != signals
    }

    /// Plugs the cable in, or pulls it out.
    pub fn cable(&self, is_in: bool) {
        self.judge().has_cable = is_in;
        let answer = self
            .program(self.driver().number)
            .ask(CABLE, [is_in.into(), 0, 0, 0]);
        assert_eq!(answer, Ok([0; 4]));
        self.run();
    }

    /// Takes the card away.
    pub fn card_gone(&self) {
        let answer = self.program(self.driver().number).ask(CARD_GONE, [0; 4]);
        assert_eq!(answer, Ok([0; 4]));
        self.judge().place = None;
        self.run();
    }

    pub fn now(&self) -> u64 {
        self.time.now.get()
    }

    fn set_time(&self, now: u64) {
        self.time.now.set(now);
        if self.time.alarm.get().is_some_and(|due| due <= now) {
            self.time.alarm.set(None);
            self.time.has_signalled.set(true);
        }
    }

    fn step(&self) -> bool {
        let mut has_worked = self.time.has_signalled.take();
        if has_worked {
            self.net.signal(ALARM);
        }
        let Some(driver) = self.driver.borrow().clone() else {
            return has_worked;
        };
        let ways = self.lan().packets(self.now());
        // A driver asks only for the reasons on the page. So a signal that is missing shows.
        if self.hears(&driver) | driver.has_more.get() | !ways.is_empty() {
            has_worked = true;
            let mut packets = Vec::new();
            self.judge().exchanges(self.now());
            for way in ways {
                if let Some(offer) = way.offer {
                    let mut judge = self.judge();
                    judge.place = Some(offer.place);
                    judge.name_servers = offer.name_servers;
                    judge.name_servers.truncate(3);
                }
                self.judge().arrives(&way.bytes);
                packets.push(way.bytes);
            }
            let sent = match self.exchange(&driver, &packets) {
                Ok(sent) => sent,
                // Without a card, all packets are lost.
                Err(NOT_FOUND) => Vec::new(),
                Err(other) => panic!("{other:?}"),
            };
            for packet in sent {
                let frame = self.judge().sends(&packet, self.now());
                self.lan().take(&frame, self.now());
                self.log.borrow_mut().push((self.now(), frame));
            }
        }
        has_worked
    }

    /// Lets everybody work until nothing more happens at this moment.
    pub fn run(&self) {
        for _ in 0..50_000 {
            if !self.step() {
                return;
            }
        }
        panic!("they never stop");
    }

    /// Lets so many thousandths of a second pass.
    pub fn pass(&self, milliseconds: u64) {
        let end = self.now() + 1_000 * milliseconds;
        loop {
            self.run();
            let now = self.now();
            if now >= end {
                return;
            }
            let lan = self.lan().due().map(|due| due.max(now + 100));
            let next = [self.time.alarm.get(), lan].into_iter().flatten().min();
            self.set_time(next.unwrap_or(end).clamp(now + 1, end));
        }
    }

    /// Sends a packet to `net`, and lets everybody work.
    pub fn give(&self, frame: &Frame) {
        self.lan().send(self.now(), frame);
        self.run();
    }

    /// The same with bytes that need not be right.
    pub fn give_bytes(&self, bytes: &[u8]) {
        self.lan().send_bytes(self.now(), bytes.to_vec(), None);
        self.run();
    }

    /// Changes one side of a connection, and sends the packet that this returns.
    pub fn peer_sends(&self, flow: Flow, change: impl FnOnce(&mut Peer) -> Frame) {
        let frame = change(&mut self.peer(flow));
        self.give(&frame);
    }

    /// Lets the other side of a connection send these bytes.
    pub fn sends(&self, flow: Flow, bytes: &[u8]) {
        self.peer(flow).bytes.extend(bytes);
        self.lan().push(self.now(), flow);
        self.run();
    }

    pub fn ends(&self, flow: Flow) {
        self.peer(flow).wants_end = true;
        self.lan().push(self.now(), flow);
        self.run();
    }

    /// Returns what `net` has sent since the last call.
    pub fn take(&self) -> Vec<Frame> {
        let log = self.log.take();
        log.into_iter().map(|(_, frame)| frame).collect()
    }

    /// The same with the times.
    pub fn take_timed(&self) -> Vec<(u64, Frame)> {
        self.log.take()
    }

    /// Returns the segments of one connection that `net` has sent since the last call. The other
    /// packets are forgotten.
    pub fn segments(&self, flow: Flow) -> Vec<Segment> {
        let frames = self.take();
        let mine = frames.iter().filter(|frame| {
            let segment = frame.tcp();
            segment.is_some_and(|one| (one.from, frame.ip().unwrap().to, one.to) == flow)
        });
        mine.filter_map(Frame::tcp).collect()
    }

    /// Returns the words that `state` answers. Each time, another program asks and ends, so that
    /// it does not count as a client.
    pub fn state(&self) -> Words {
        let program = self.program(self.asker.replace(self.asker.get() + 1));
        let words = program.ask(STATE, [0; 4]).unwrap();
        program.end();
        words
    }

    /// Opens a connection from outside to a port where somebody listens.
    pub fn call_in(&self, from: (Ipv4Addr, u16), to: u16, manner: Manner) -> Flow {
        let flow = self.lan().connect(self.now(), from, to, manner);
        self.run();
        flow
    }
}

pub fn mac_word(card: Mac) -> u64 {
    card.iter()
        .fold(0, |word, byte| word << 8 | u64::from(*byte))
}

/// What `state` answers with the usual address.
pub fn ready(offer: &Offer) -> Words {
    let Place { own, bits, router } = offer.place;
    [
        3,
        word(own) | u64::from(bits) << 32,
        router.map_or(0, word),
        offer.name_servers.first().map_or(0, |server| word(*server)),
    ]
}

/// A request that can wait.
pub struct Request {
    pending: Pending<'static, Tested, Plain, REPLIES>,
}

impl Request {
    /// Returns the answer, or `None` as long as the program waits.
    pub fn answer(&self) -> Option<Result<Words, Wrong>> {
        let answer = self.pending.result()?;
        let PlainAnswer(message) = answer.expect("the server is gone");
        assert_eq!(message.capability, None, "nobody wants a capability");
        let [first, rest @ ..] = message.words;
        Some(match message.label {
            0 => Ok(message.words),
            label => {
                assert_eq!(rest, [0; 3], "words after an error");
                assert!(first == 0 || label == 2, "a word after an error");
                Err((label, first))
            }
        })
    }

    pub fn now(&self) -> Result<Words, Wrong> {
        self.answer().expect("the program waits")
    }

    pub fn waits(&self) -> bool {
        self.answer().is_none()
    }

    /// Returns the first word, and checks that the others are 0.
    pub fn one(&self) -> Result<u64, Wrong> {
        self.now().map(only)
    }
}

/// Returns the first word. All others must be 0.
pub fn only(words: Words) -> u64 {
    assert_eq!(words[1..], [0; 3], "words that are not used");
    words[0]
}

pub struct Program<'w> {
    pub world: &'w World,
    pub number: u64,
    client: Client<'static, Tested, REPLIES>,
}

impl Program<'_> {
    pub fn send(&self, label: u64, words: Words, capability: Option<SlotName>) -> Request {
        let message = Message {
            label,
            words,
            capability,
        };
        Request {
            pending: self.client.begin(Plain(message)),
        }
    }

    pub fn begin(&self, label: u64, words: Words) -> Request {
        self.send(label, words, None)
    }

    /// Asks something that does not wait.
    pub fn ask(&self, label: u64, words: Words) -> Result<Words, Wrong> {
        self.begin(label, words).now()
    }

    pub fn end(&self) {
        self.world.end(self.number);
    }

    /// Returns the buffer, and asks for it at the first time.
    pub fn buffer(&self) -> Rc<Mapping> {
        let mut buffers = self.world.buffers.borrow_mut();
        Rc::clone(buffers.entry(self.number).or_insert_with(|| {
            let [share, 16, 0, 0] = self.ask(BUFFER, [0; 4]).unwrap() else {
                panic!("not 16 Pages");
            };
            let root = Root::with_calls(self.world.root.client(self.number));
            Rc::new(root.map_shared(share, None).unwrap())
        }))
    }

    pub fn connect(&self, to: Ipv4Addr, port: u16) -> Request {
        self.world.judge().connects.push((to, port));
        self.begin(CONNECT, [word(to), port.into(), 0, 0])
    }

    /// Opens a connection to a computer on paper with this manner. Returns the stream and what
    /// names the connection.
    pub fn open(&self, to: Ipv4Addr, port: u16, manner: Manner) -> (u64, Flow) {
        self.world.lan().servers.insert((to, port), manner);
        let request = self.connect(to, port);
        self.world.run();
        let stream = request.one().expect("it does not open");
        (stream, self.flow(stream))
    }

    /// Opens a usual connection.
    pub fn opened(&self) -> (u64, Flow) {
        self.open(FRIEND, 80, ALIVE)
    }

    /// Asks between which addresses a stream is.
    pub fn flow(&self, stream: u64) -> Flow {
        let [own, own_port, other, port] = self.ask(ENDS, [stream, 0, 0, 0]).unwrap();
        assert_eq!(own, word(self.world.lan().offer.place.own));
        let address = Ipv4Addr::from(u32::try_from(other).unwrap());
        let [own_port, port] = [own_port, port].map(|port| u16::try_from(port).unwrap());
        (own_port, address, port)
    }

    pub fn listen(&self, port: u16) -> Result<u64, Wrong> {
        let answer = self.ask(LISTEN, [port.into(), 0, 0, 0]);
        if answer.is_ok() {
            self.world.judge().listeners.insert(port);
        }
        answer.map(only)
    }

    pub fn accept(&self, listener: u64) -> Request {
        self.begin(ACCEPT, [listener, 0, 0, 0])
    }

    /// Takes a connection that waits already.
    pub fn accepted(&self, listener: u64) -> (u64, Flow) {
        let [stream, address, port, 0] = self.accept(listener).now().unwrap() else {
            panic!("a word that is not used");
        };
        let flow = self.flow(stream);
        assert_eq!((address, port), (word(flow.1), flow.2.into()));
        (stream, flow)
    }

    pub fn finish(&self, stream: u64) -> Result<Words, Wrong> {
        let answer = self.ask(FINISH, [stream, 0, 0, 0]);
        self.world.run();
        answer
    }

    pub fn close(&self, stream: u64) -> Result<Words, Wrong> {
        let answer = self.ask(CLOSE, [stream, 0, 0, 0]);
        self.world.run();
        answer
    }

    pub fn read(&self, stream: u64, most: u64) -> Request {
        self.buffer();
        self.begin(READ, [stream, most, 0, 0])
    }

    /// Returns the bytes that a request has brought.
    pub fn bytes(&self, request: &Request) -> Result<Vec<u8>, Wrong> {
        let count = request.one()?;
        let mut bytes = vec![0; usize::try_from(count).unwrap()];
        self.buffer().read(0, &mut bytes).unwrap();
        Ok(bytes)
    }

    /// Returns whether there is nothing to read, not even the end. It gives up the request, so that
    /// nobody waits for the next bytes.
    pub fn has_nothing(&self, stream: u64) -> bool {
        let request = self.read(stream, 1);
        let waits = request.waits();
        self.ask(STATE, [0; 4]).unwrap();
        assert!(!waits || request.now() == Err(GONE));
        waits
    }

    /// Reads what is there.
    pub fn get(&self, stream: u64) -> Result<Vec<u8>, Wrong> {
        let bytes = self.bytes(&self.read(stream, 65_536));
        self.world.run();
        bytes
    }

    /// Reads until there is nothing or the end.
    pub fn get_all(&self, stream: u64) -> Vec<u8> {
        let mut all = Vec::new();
        loop {
            let request = self.read(stream, 65_536);
            self.world.run();
            if request.waits() {
                return all;
            }
            match self.bytes(&request).unwrap() {
                bytes if bytes.is_empty() => return all,
                bytes => all.extend(bytes),
            }
        }
    }

    pub fn write(&self, stream: u64, bytes: &[u8]) -> Request {
        self.buffer().write(0, bytes).unwrap();
        self.begin(WRITE, [stream, bytes.len() as u64, 0, 0])
    }

    /// Writes bytes for which there is room, and lets everybody work.
    pub fn put(&self, stream: u64, bytes: &[u8]) {
        let request = self.write(stream, bytes);
        assert_eq!(request.one(), Ok(bytes.len() as u64));
        self.world.run();
    }

    pub fn look_up(&self, name: &str) -> Request {
        let plain = name.strip_suffix('.').unwrap_or(name);
        self.world.judge().names.insert(plain.into());
        self.buffer().write(0, name.as_bytes()).unwrap();
        self.begin(LOOK_UP, [name.len() as u64, 0, 0, 0])
    }

    /// Returns the addresses that a request has brought.
    pub fn found(&self, request: &Request) -> Result<Vec<Ipv4Addr>, Wrong> {
        let count = request.one()?;
        assert!((1..=4).contains(&count));
        let mut bytes = vec![0; usize::try_from(4 * count).unwrap()];
        self.buffer().read(0, &mut bytes).unwrap();
        // The lowest byte is first.
        let addresses = bytes
            .chunks(4)
            .map(|four| Ipv4Addr::from([four[3], four[2], four[1], four[0]]));
        Ok(addresses.collect())
    }

    pub fn ping(&self, to: Ipv4Addr, bytes: u16, milliseconds: u64) -> Request {
        self.world.judge().pings.push((to, bytes.into()));
        self.begin(PING, [word(to), bytes.into(), milliseconds, 0])
    }
}
