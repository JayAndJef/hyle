//! The server with everything around it, and the programs that use it.

use std::cell::{Cell, RefCell};
use std::net::Ipv4Addr;
use std::num::NonZeroU16;
use std::rc::Rc;

use abi::SlotName;
use net::{ALARM, Clock, NetServer, REPLIES};
use protocol::network::{self, Addresses, End, Host, State, from_buffer};
use protocol::network_cards::{self as cards, CardNumber};
use protocol::programs::ClockRate;
use protocol::{Error, Failure, Name, ProgramNumber, TypedRequest, clock, random, streams};
use runtime::root::{Mapping, Root};
use runtime::server::{Call, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Network, Node, Pending, StandIn};

use crate::outside::{CARD, OWN, Outside, Packet};

/// The numbers of the programs.
pub const NET: u64 = 9;
pub const DRIVER: u64 = 10;

pub const SECOND: u64 = 1_000;

/// What `clock` knows, and what the counter of the processor says.
#[derive(Default)]
pub struct Time {
    /// The time, in millionths of a second.
    now: Cell<u64>,
    /// When the clock signals.
    alarm: Cell<Option<u64>>,
    /// Whether it has signalled, and the server has not heard it yet.
    has_signalled: Cell<bool>,
    /// How often somebody has set an alarm.
    pub alarms: Cell<u64>,
}

impl Time {
    pub fn now(&self) -> u64 {
        self.now.get()
    }

    fn set(&self, now: u64) {
        self.now.set(now);
        if self.alarm.get().is_some_and(|due| due <= now) {
            self.alarm.set(None);
            self.has_signalled.set(true);
        }
    }
}

struct PaperClock {
    time: Rc<Time>,
    listens: bool,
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
                self.listens = true;
                // Whoever listens gets a first signal.
                time.has_signalled.set(true);
                clock::Answer::Listen
            }
            clock::Request::Alarm { milliseconds } if self.listens => {
                time.alarms.set(time.alarms.get() + 1);
                let due = time.now() + 1_000 * u64::from(milliseconds);
                time.alarm.set((milliseconds != 0).then_some(due));
                clock::Answer::Alarm
            }
            // The server must not wait.
            _ => return Err(Error::UnknownOperation),
        }))
    }
}

/// A generator of the kind xorshift.
pub struct Dice(pub u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub fn word(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// Returns a number below `end`.
    pub fn below(&mut self, end: u64) -> u64 {
        (self.word() >> 16) % end
    }

    pub fn index(&mut self, end: usize) -> usize {
        usize::try_from(self.below(end as u64)).unwrap()
    }

    /// Returns `true` once in `count` times.
    pub fn one_in(&mut self, count: u64) -> bool {
        self.below(count) == 0
    }
}

struct PaperRandom(Dice);

impl Server for PaperRandom {
    type Request = random::Request;

    fn request(
        &mut self,
        request: random::Request,
        _: &mut Call<'_, random::Request>,
    ) -> Result<Outcome<random::Answer>, Error> {
        assert_eq!(request, random::Request::Draw);
        let words = [(); 4].map(|()| self.0.word());
        Ok(Outcome::Answer(random::Answer::Draw { words }))
    }
}

type Counter = Box<dyn FnMut() -> u64>;
pub type Tested = NetServer<Counter, Node<'static, 'static>>;

fn leak<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

pub fn name(name: &str) -> Name {
    Name::new(name).unwrap()
}

pub fn number(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

/// The driver of the card.
pub struct Driver {
    pub number: u64,
    pub client: Client<'static, Tested, REPLIES>,
    pub buffer: Mapping,
    pub notification: SlotName,
    /// How often it has heard of packets.
    heard: Cell<u64>,
    /// How many packets it takes at once.
    pub room: Cell<u64>,
    /// Whether the last answer has said that there are more.
    pub has_more: Cell<bool>,
    /// Whether it does nothing at the moment.
    pub is_busy: Cell<bool>,
}

impl Driver {
    pub fn ask(&self, request: cards::Request) -> Result<cards::Answer, Error> {
        plain(self.client.ask(request))
    }

    pub fn offer(&self, card: u64, has_cable: bool) -> Result<bool, Error> {
        let answer = self.ask(cards::Request::Arrived {
            card: CardNumber::new(card).unwrap(),
            has_cable,
            largest: 1_514,
        })?;
        match answer {
            cards::Answer::Arrived { is_wanted } => Ok(is_wanted),
            other => panic!("{other:?}"),
        }
    }

    /// Hands over packets, and returns those to send.
    pub fn exchange(&self, arrived: &[Packet]) -> Result<Vec<Packet>, Error> {
        for (place, packet) in (0..).step_by(2_048).zip(arrived) {
            let length = u16::try_from(packet.len()).unwrap().to_le_bytes();
            self.buffer.write(place, &length).unwrap();
            // What does not fit is worth nothing.
            let part = &packet[..packet.len().min(2_032)];
            self.buffer.write(place + 16, part).unwrap();
        }
        let room = self.room.get();
        let answer = self.ask(cards::Request::Exchange {
            arrived: arrived.len() as u64,
            room,
        })?;
        let cards::Answer::Exchange { count, has_more } = answer else {
            panic!("{answer:?}");
        };
        assert!(count <= room);
        self.has_more.set(has_more);
        let packets = (0..count).map(|index| {
            let place = 2_048 * (64 + index);
            let mut length = [0; 2];
            self.buffer.read(place, &mut length).unwrap();
            let length = usize::from(u16::from_le_bytes(length));
            assert!((14..=1_514).contains(&length));
            let mut packet = vec![0; length];
            self.buffer.read(place + 16, &mut packet).unwrap();
            packet
        });
        Ok(packets.collect())
    }

    /// Returns whether the server has signalled since the last call.
    pub fn hears(&self, net: &StandIn<Tested, REPLIES>) -> bool {
        let signals = net.signals(self.notification);
        self.heard.replace(signals) != signals
    }
}

/// Takes the failure apart. All servers here keep to their protocols.
pub fn plain<T>(result: Result<T, Failure>) -> Result<T, Error> {
    result.map_err(|failure| match failure {
        Failure::Error(error) => error,
        other => panic!("the answer breaks the protocol: {other:?}"),
    })
}

/// The server with all that it needs.
pub struct World {
    pub time: Rc<Time>,
    pub root: &'static StandIn<RootStandIn>,
    pub network: &'static Network<'static>,
    pub net: &'static StandIn<Tested, REPLIES>,
    pub outside: RefCell<Outside>,
    pub driver: RefCell<Option<Rc<Driver>>>,
    /// The numbers of `clock` and `random`. Each new one has a number of its own.
    clock: Cell<u64>,
    random: Cell<u64>,
    /// Whether they run.
    pub has_clock: Cell<bool>,
    pub has_random: Cell<bool>,
}

impl World {
    /// Starts the server with `clock` and `random`, but without a card.
    pub fn without_card() -> Self {
        let world = Self::alone();
        world.start_clock();
        world.start_random(1);
        world
    }

    /// Starts only the server.
    pub fn alone() -> Self {
        let root: &'static _ = leak(StandIn::root());
        let network: &'static Network<'static> = leak(Network::new(root));
        let time = Rc::new(Time::default());
        let counter: Counter = {
            let time = Rc::clone(&time);
            // It runs with 2 MHz, and does not begin with 0.
            Box::new(move || 2 * time.now() + 12_345)
        };
        let rate = ClockRate {
            per_second: 2_000_000,
            is_steady: true,
        };
        let calls = network.root(NET);
        // Every stand-in for a clock has its first capability here.
        let alarm = SlotName::own(1_000_000);
        let clock = Clock::new(calls, counter, rate, SlotName::own(50), alarm);
        let slots = [60, 61, 62, 63, 64].map(SlotName::own);
        let server = NetServer::new(calls, clock, root.notification(), slots).unwrap();
        let net = leak(StandIn::with_replies(server));
        network.add(NET, name(network::SERVICE), net).unwrap();
        Self {
            time,
            root,
            network,
            net,
            outside: RefCell::new(Outside::new()),
            driver: RefCell::new(None),
            clock: Cell::new(1_000_000),
            random: Cell::new(2_000_000),
            has_clock: Cell::new(false),
            has_random: Cell::new(false),
        }
    }

    /// Starts everything, and waits until there is an address.
    pub fn new() -> Self {
        let world = Self::without_card();
        world.start_driver(DRIVER);
        world.run();
        assert_eq!(world.state(), State::Ready(READY));
        world.outside.borrow_mut().sent.clear();
        world
    }

    pub fn start_clock(&self) {
        let clock = leak(StandIn::new(PaperClock {
            time: Rc::clone(&self.time),
            listens: false,
        }));
        assert_eq!(clock.notification(), SlotName::own(1_000_000));
        self.has_clock.set(true);
        self.clock.set(self.clock.get() + 1);
        let name = name(clock::SERVICE);
        self.network.add(self.clock.get(), name, clock).unwrap();
    }

    pub fn start_random(&self, seed: u64) {
        let random = leak(StandIn::new(PaperRandom(Dice::new(seed))));
        let name = name(random::SERVICE);
        self.has_random.set(true);
        self.random.set(self.random.get() + 1);
        self.network.add(self.random.get(), name, random).unwrap();
    }

    /// Returns a program that is ready to offer a card.
    pub fn make_driver(&self, program: u64) -> Driver {
        let client = self.net.client(program);
        let notification = self.net.notification();
        let answer = client.ask(cards::Request::Listen { notification });
        assert_eq!(answer, Ok(cards::Answer::Listen));
        let Ok(cards::Answer::Buffer(buffer)) = client.ask(cards::Request::Buffer) else {
            panic!("no buffer");
        };
        let root = Root::with_calls(self.root.client(program));
        let buffer = root.map_shared(buffer.number, None).unwrap();
        assert_eq!(buffer.size(), 128 * 2_048);
        Driver {
            number: program,
            client,
            buffer,
            notification,
            heard: Cell::new(0),
            room: Cell::new(64),
            has_more: Cell::new(false),
            is_busy: Cell::new(false),
        }
    }

    /// Starts the driver of the card.
    pub fn start_driver(&self, program: u64) {
        let driver = self.make_driver(program);
        assert_eq!(driver.offer(CARD, true), Ok(true));
        *self.driver.borrow_mut() = Some(Rc::new(driver));
    }

    pub fn driver(&self) -> Rc<Driver> {
        Rc::clone(self.driver.borrow().as_ref().unwrap())
    }

    /// Ends a program, and tells all others.
    pub fn end(&self, program: u64) {
        self.net.client(program).end();
        self.network.end(program);
    }

    pub fn end_clock(&self) {
        self.has_clock.set(false);
        self.time.alarm.set(None);
        self.time.has_signalled.set(false);
        self.end(self.clock.get());
    }

    pub fn end_random(&self) {
        self.has_random.set(false);
        self.end(self.random.get());
    }

    /// Lets everybody work until nothing more happens at this moment.
    pub fn run(&self) {
        for _ in 0..20_000 {
            if !self.step() {
                return;
            }
        }
        panic!("they never stop");
    }

    /// Does one step, and returns whether there was anything to do.
    pub fn step(&self) -> bool {
        let mut has_worked = self.time.has_signalled.take();
        if has_worked {
            self.net.signal(ALARM);
        }
        let driver = self.driver.borrow().clone();
        let Some(driver) = driver.filter(|driver| !driver.is_busy.get()) else {
            return has_worked;
        };
        let now = self.time.now();
        let arrived = self.outside.borrow_mut().packets(now, 64);
        // Only a reason that the page names makes it ask.
        if driver.hears(self.net) || driver.has_more.get() || !arrived.is_empty() {
            has_worked = true;
            // Without a card, packets are lost.
            let sent = driver.exchange(&arrived).unwrap_or_default();
            let mut outside = self.outside.borrow_mut();
            for packet in sent {
                outside.take(packet, now);
            }
        }
        has_worked
    }

    /// Lets so many thousandths of a second pass.
    pub fn pass(&self, milliseconds: u64) {
        let end = self.time.now() + 1_000 * milliseconds;
        loop {
            self.run();
            let now = self.time.now();
            if now >= end {
                return;
            }
            let alarm = self.time.alarm.get();
            let outside = self.outside.borrow_mut().due(now);
            // The other computers can say "now" and then do nothing.
            let outside = outside.map(|due| due.max(now + 1_000));
            let next = [alarm, outside].into_iter().flatten().min();
            self.time.set(next.unwrap_or(end).clamp(now, end));
        }
    }

    /// Lets one thousandth of a second pass, and only `clock` works.
    pub fn tick(&self) {
        self.time.set(self.time.now() + 1_000);
        if self.time.has_signalled.take() {
            self.net.signal(ALARM);
        }
    }

    pub fn state(&self) -> State {
        // Somebody whom no test needs. It counts as a client.
        self.program(1_000).state()
    }

    pub fn program(&self, number: u64) -> Program<'_> {
        Program {
            world: self,
            client: self.net.client(number),
            number,
            buffer: RefCell::new(None),
        }
    }

    /// Returns a program that may use only these names.
    pub fn limited(&self, program: u64, names: &[&str]) -> Program<'_> {
        let permission = protocol::programs::Permission::Connect;
        let names: Vec<_> = names.iter().map(|one| (name(one), permission)).collect();
        self.root.server().allow_only(number(program), &names);
        self.program(program)
    }
}

/// What `state` says once DHCP is done.
pub const READY: Addresses = Addresses {
    own: OWN,
    network_bits: 24,
    router: Some(crate::outside::ROUTER),
    name_server: Some(crate::outside::NAMES[0]),
};

/// A request that can wait.
pub type Request<R> = Pending<'static, Tested, R, REPLIES>;

/// Returns the answer, or `None` as long as the program waits.
pub fn answer<R: TypedRequest>(request: &Request<R>) -> Option<Result<R::Answer, Error>> {
    request.result().map(plain)
}

/// A program that uses the server.
pub struct Program<'w> {
    pub world: &'w World,
    pub client: Client<'static, Tested, REPLIES>,
    pub number: u64,
    buffer: RefCell<Option<Rc<Mapping>>>,
}

pub fn port(port: u16) -> NonZeroU16 {
    NonZeroU16::new(port).unwrap()
}

pub fn host(address: Ipv4Addr) -> Host {
    Host::new(address).unwrap()
}

impl Program<'_> {
    pub fn ask<R: TypedRequest>(&self, request: R) -> Result<R::Answer, Error> {
        plain(self.client.ask(request))
    }

    pub fn state(&self) -> State {
        match self.ask(network::Request::State) {
            Ok(network::Answer::State(state)) => state,
            other => panic!("{other:?}"),
        }
    }

    pub fn buffer(&self) -> Rc<Mapping> {
        let mut buffer = self.buffer.borrow_mut();
        Rc::clone(buffer.get_or_insert_with(|| {
            let answer = self.ask(streams::Request::Buffer);
            let Ok(streams::Answer::Buffer(buffer)) = answer else {
                panic!("no buffer: {answer:?}");
            };
            let root = Root::with_calls(self.world.root.client(self.number));
            Rc::new(root.map_shared(buffer.number, None).unwrap())
        }))
    }

    pub fn connect(&self, to: (Ipv4Addr, u16)) -> Request<network::Request> {
        self.client.begin(network::Request::Connect {
            host: host(to.0),
            port: port(to.1),
        })
    }

    /// Returns the stream of an open connection.
    pub fn connected(&self, to: (Ipv4Addr, u16)) -> Result<u64, Error> {
        let request = self.connect(to);
        self.world.run();
        stream(&request).expect("the program waits")
    }

    pub fn listen(&self, at: u16) -> Result<u64, Error> {
        let answer = self.ask(network::Request::Listen { port: port(at) })?;
        match answer {
            network::Answer::Listen { listener } => Ok(listener),
            other => panic!("{other:?}"),
        }
    }

    pub fn accept(&self, listener: u64) -> Request<network::Request> {
        self.client.begin(network::Request::Accept { listener })
    }

    /// Returns the stream and the other end of a connection that waits already.
    pub fn accepted(&self, listener: u64) -> (u64, End) {
        match answer(&self.accept(listener)) {
            Some(Ok(network::Answer::Accept { stream, other })) => (stream, other),
            other => panic!("{other:?}"),
        }
    }

    pub fn stop_listening(&self, listener: u64) -> Result<(), Error> {
        let answer = self.ask(network::Request::StopListening { listener })?;
        assert_eq!(answer, network::Answer::StopListening);
        Ok(())
    }

    pub fn finish(&self, stream: u64) -> Result<(), Error> {
        let answer = self.ask(network::Request::Finish { stream })?;
        assert_eq!(answer, network::Answer::Finish);
        Ok(())
    }

    pub fn close(&self, stream: u64) -> Result<(), Error> {
        let answer = self.ask(streams::Request::Close { stream })?;
        assert_eq!(answer, streams::Answer::Close);
        Ok(())
    }

    pub fn read(&self, stream: u64, most: u64) -> Request<streams::Request> {
        self.buffer();
        self.client.begin(streams::Request::Read { stream, most })
    }

    /// Returns what a request to read has brought, or `None` if it waits.
    pub fn bytes(&self, request: &Request<streams::Request>) -> Option<Result<Vec<u8>, Error>> {
        Some(answer(request)?.map(|answer| {
            let streams::Answer::Read { count } = answer else {
                panic!("{answer:?}");
            };
            let mut bytes = vec![0; usize::try_from(count).unwrap()];
            self.buffer().read(0, &mut bytes).unwrap();
            bytes
        }))
    }

    /// Reads what is there. The test fails if the program has to wait.
    pub fn get(&self, stream: u64) -> Result<Vec<u8>, Error> {
        self.bytes(&self.read(stream, 65_536))
            .expect("nothing is there")
    }

    pub fn write(&self, stream: u64, bytes: &[u8]) -> Request<streams::Request> {
        self.buffer().write(0, bytes).unwrap();
        let count = bytes.len() as u64;
        self.client.begin(streams::Request::Write { stream, count })
    }

    /// Writes bytes for which there is room.
    pub fn put(&self, stream: u64, bytes: &[u8]) {
        assert_eq!(written(&self.write(stream, bytes)), Some(Ok(bytes.len())));
    }

    pub fn look_up(&self, name: &str) -> Request<network::Request> {
        self.buffer().write(0, name.as_bytes()).unwrap();
        let length = name.len() as u64;
        self.client.begin(network::Request::LookUp { length })
    }

    /// Returns the addresses that a request has brought, or `None` if it waits.
    pub fn found(
        &self,
        request: &Request<network::Request>,
    ) -> Option<Result<Vec<Ipv4Addr>, Error>> {
        Some(answer(request)?.map(|answer| {
            let network::Answer::LookUp { count } = answer else {
                panic!("{answer:?}");
            };
            assert!((1..=4).contains(&count));
            let addresses = (0..count).map(|index| {
                let mut bytes = [0; 4];
                self.buffer().read(4 * index, &mut bytes).unwrap();
                from_buffer(bytes)
            });
            addresses.collect()
        }))
    }

    pub fn ping(&self, to: Ipv4Addr, bytes: u64, milliseconds: u64) -> Request<network::Request> {
        self.client.begin(network::Request::Ping {
            host: host(to),
            bytes,
            milliseconds,
        })
    }

    /// Admits a program, which this one has created, to a stream.
    pub fn let_in(&self, stream: u64, program: u64) -> Result<(), Error> {
        let program = number(program);
        let mut root = self.world.root.server();
        root.set_creator(program, number(self.number));
        drop(root);
        let answer = self.ask(streams::Request::Admit { stream, program })?;
        assert_eq!(answer, streams::Answer::Admit);
        Ok(())
    }
}

/// Returns the stream that `connect` has brought, or `None` if it waits.
pub fn stream(request: &Request<network::Request>) -> Option<Result<u64, Error>> {
    Some(answer(request)?.map(|answer| match answer {
        network::Answer::Connect { stream } | network::Answer::Accept { stream, .. } => stream,
        other => panic!("{other:?}"),
    }))
}

/// Returns how long a `ping` took, or `None` if it waits.
pub fn pinged(request: &Request<network::Request>) -> Option<Result<u64, Error>> {
    Some(answer(request)?.map(|answer| match answer {
        network::Answer::Ping { microseconds } => microseconds,
        other => panic!("{other:?}"),
    }))
}

/// Returns how many bytes a request to write has handed over, or `None` if it waits.
pub fn written(request: &Request<streams::Request>) -> Option<Result<usize, Error>> {
    Some(answer(request)?.map(|answer| match answer {
        streams::Answer::Write { count } => usize::try_from(count).unwrap(),
        other => panic!("{other:?}"),
    }))
}

/// Returns bytes in which a piece that is missing, doubled or at another place shows.
pub fn pattern(seed: u64, count: usize) -> Vec<u8> {
    let mut dice = Dice::new(seed);
    (0..count).map(|_| dice.word().to_le_bytes()[7]).collect()
}
