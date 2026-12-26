//! Everything around the server: time, a clock, the root program, and the disk on paper.

use std::cell::{RefCell, RefMut};
use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;

use abi::SlotName;
use block_server::{ALARM, Disk, GONE, INTERRUPT, Patience, Signals};
use disk::{DiskServer, Hardware, Trouble, Virtio};
use protocol::clock::{self, Moment};
use protocol::disk::{Answer, Request};
use protocol::memory::{self, DeviceAddress, Limit};
use protocol::pci::{NO_MESSAGES, Place, Setting, Width};
use protocol::programs::{ClockRate, Priority, StartAddress};
use protocol::{Error, Failure, Name, ProgramNumber};
use runtime::either::Either;
use runtime::root::{Mapping, Root};
use runtime::server::{Call, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network, Node, Pending, StandIn};
use virtio::Page;

use crate::paper::{MESSAGE, PaperDisk};

/// One second, in microseconds.
pub const SECOND: u64 = 1_000_000;

/// No request may take longer than this, whatever happens. That is time for a few clocks that
/// crash one after the other.
const MOST: u64 = 60 * SECOND;

/// The numbers of the first clock and of the client.
const FIRST_CLOCK: u64 = 20;
pub const CLIENT: u64 = 9;

type Calls = Node<'static, 'static>;
/// As many Replies as the program has.
const REPLIES: usize = 2;
type DiskStandIn = StandIn<DiskServer<Shared, Shared, Calls>, REPLIES>;
/// A request that waits for its answer.
pub type Waiting<'a> = Pending<'a, DiskServer<Shared, Shared, Calls>, Request, REPLIES>;

/// What a test wants from the server.
#[derive(Clone, Copy, Debug)]
pub enum Job {
    /// `begin_read` at place 0, and `finish`.
    Read(u64, u64),
    /// `begin_write` at place 0, and `finish`.
    Write(u64, u64),
    /// Any single request.
    Ask(Request),
}

impl From<Request> for Job {
    fn from(request: Request) -> Self {
        Self::Ask(request)
    }
}

pub struct World {
    root: &'static StandIn<RootStandIn>,
    network: &'static Network<'static>,
    /// The time, in microseconds.
    pub now: u64,
    /// Until when the request must have an answer.
    deadline: u64,
    /// What the counter shows. If it is not steady, it stands still while the server sleeps.
    counter: u64,
    is_steady: bool,
    /// Signals that the server has not taken.
    pub bits: u64,
    /// When the clock signals.
    alarm: Option<u64>,
    /// How many clocks there have been, and whether the last one runs.
    clocks: u64,
    has_clock: bool,
    /// When the clock ends, and when a new one starts.
    pub clock_ends: Option<u64>,
    pub clock_starts: Option<u64>,
    /// When the client ends.
    pub client_ends: Option<u64>,
    /// Whether the clock signals without a reason, 1 ms after each alarm is set.
    pub has_false_alarms: bool,
    false_alarm: Option<u64>,
    /// Whether the clock never signals.
    pub is_broken: bool,
    /// The alarms that somebody has set.
    pub alarms: Vec<u32>,
    pub disk: PaperDisk,
    /// If it is there, all registers show these values, one after the other. Then ones.
    pub junk: Option<VecDeque<u32>>,
    /// Whether `pci` answers, and whether it lets the disk use RAM.
    pub has_pci: bool,
    pub can_switch_on: bool,
    /// Whether there is an IOMMU.
    pub is_limited: bool,
    /// The Pages with registers that are mapped.
    pub mapped: BTreeSet<u64>,
    /// What the server has told the user.
    pub reports: Vec<Trouble>,
}

/// The world, for everybody who needs it.
#[derive(Clone)]
pub struct Shared(Rc<RefCell<World>>);

/// What happens next.
enum Event {
    Disk,
    Alarm,
    FalseAlarm,
    ClockEnds,
    ClockStarts,
    ClientEnds,
}

impl Shared {
    pub fn get(&self) -> RefMut<'_, World> {
        self.0.borrow_mut()
    }

    fn next(&self) -> Option<(u64, Event)> {
        let world = self.get();
        let events = [
            (world.disk.due(), Event::Disk),
            (world.alarm, Event::Alarm),
            (world.false_alarm, Event::FalseAlarm),
            (world.clock_ends, Event::ClockEnds),
            (world.clock_starts, Event::ClockStarts),
            (world.client_ends, Event::ClientEnds),
        ];
        let events = events.into_iter();
        let events = events.filter_map(|(due, event)| due.map(|due| (due, event)));
        events.min_by_key(|(due, _)| *due)
    }

    fn happen(&self, due: u64, event: &Event) {
        let mut world = self.get();
        world.now = world.now.max(due);
        let now = world.now;
        match event {
            Event::Disk => {
                if world.disk.run(now) {
                    world.bits |= INTERRUPT;
                }
            }
            Event::Alarm => {
                world.alarm = None;
                if !world.is_broken {
                    world.bits |= ALARM;
                }
            }
            Event::FalseAlarm => {
                world.false_alarm = None;
                world.bits |= ALARM;
            }
            Event::ClockEnds => {
                world.clock_ends = None;
                drop(world);
                self.end_clock();
            }
            Event::ClockStarts => {
                world.clock_starts = None;
                drop(world);
                self.start_clock();
            }
            Event::ClientEnds => {
                world.client_ends = None;
                world.bits |= GONE;
                let root = world.root;
                drop(world);
                root.end(CLIENT);
            }
        }
    }

    pub fn end_clock(&self) {
        let mut world = self.get();
        if !std::mem::take(&mut world.has_clock) {
            return;
        }
        world.alarm = None;
        world.false_alarm = None;
        world.bits |= GONE;
        let (network, number) = (world.network, FIRST_CLOCK + world.clocks);
        drop(world);
        network.end(number);
    }

    pub fn start_clock(&self) {
        let mut world = self.get();
        if std::mem::replace(&mut world.has_clock, true) {
            return;
        }
        world.clocks += 1;
        let (network, number) = (world.network, FIRST_CLOCK + world.clocks);
        drop(world);
        let clock = PaperClock {
            world: self.clone(),
            listens: false,
        };
        let clock = Box::leak(Box::new(StandIn::new(clock)));
        // It has the same number in every stand-in.
        assert_eq!(clock.notification(), alarm_slot());
        let name = Name::new(clock::SERVICE).unwrap();
        network.add(number, name, clock).unwrap();
    }

    /// Lets time pass.
    pub fn pass(&self, time: u64) {
        let end = self.get().now + time;
        while let Some((due, event)) = self.next()
            && due <= end
        {
            self.happen(due, &event);
        }
        let mut world = self.get();
        world.now = end;
        assert!(end <= world.deadline, "the request takes too long");
    }
}

impl Signals for Shared {
    fn wait(&mut self) -> Option<u64> {
        loop {
            let mut world = self.get();
            assert!(world.now <= world.deadline, "the request takes too long");
            let bits = std::mem::take(&mut world.bits);
            drop(world);
            if bits != 0 {
                return Some(bits);
            }
            let (due, event) = self.next().expect("the server would wait for ever");
            self.happen(due, &event);
        }
    }

    fn acknowledge(&mut self) {}

    fn counter(&mut self) -> u64 {
        self.pass(1);
        let mut world = self.get();
        world.counter += 1;
        if world.is_steady {
            world.now
        } else {
            world.counter
        }
    }

    fn rest(&mut self) {
        self.pass(500);
        self.get().counter += 500;
    }
}

impl virtio::Hardware for Shared {
    type Page = PaperPage;

    fn setting(&mut self, setting: Setting) -> Option<u32> {
        let world = self.get();
        let first = usize::from(setting.first());
        let bytes = &world.disk.settings[first..first + usize::from(setting.width().bytes())];
        let value = bytes
            .iter()
            .rev()
            .fold(0, |value, byte| value << 8 | u32::from(*byte));
        world.has_pci.then_some(value)
    }

    fn switch_on(&mut self) -> Result<(), Failure> {
        let mut world = self.get();
        world.disk.is_on = world.can_switch_on;
        world
            .can_switch_on
            .then_some(())
            .ok_or(Failure::Error(NO_MESSAGES))
    }

    fn map(&mut self, address: DeviceAddress) -> Option<PaperPage> {
        let address = address.get();
        if !PaperDisk::has(address) {
            return None;
        }
        assert!(
            self.get().mapped.insert(address),
            "a Page can be mapped only once"
        );
        Some(PaperPage {
            world: self.clone(),
            address,
        })
    }

    fn message(&mut self) -> (u64, u32) {
        MESSAGE
    }

    fn is_limited(&self) -> bool {
        self.get().is_limited
    }
}

impl Hardware for Shared {
    fn report(&mut self, trouble: Trouble) {
        self.get().reports.push(trouble);
    }
}

/// A Page with registers.
pub struct PaperPage {
    world: Shared,
    address: u64,
}

impl std::fmt::Debug for PaperPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PaperPage({:#x})", self.address)
    }
}

impl Page for PaperPage {
    fn read(&self, place: u16, width: Width) -> u32 {
        self.world.pass(1);
        let address = self.address + u64::from(place);
        let mut world = self.world.get();
        if let Some(junk) = &mut world.junk {
            let value = junk.pop_front().unwrap_or(u32::MAX);
            return value & u32::MAX >> (32 - 8 * u32::from(width.bytes()));
        }
        world.disk.read(address, width)
    }

    fn write(&self, place: u16, width: Width, value: u32) {
        let mut world = self.world.get();
        if world.junk.is_some() {
            return;
        }
        let now = world.now;
        world
            .disk
            .write(self.address + u64::from(place), width, value, now);
    }
}

/// A clock that signals when the time of the world has come.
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
        let mut world = self.world.get();
        Ok(Outcome::Answer(match request {
            clock::Request::Now => {
                // As the real one without a steady counter: whole seconds.
                let seconds = 1_782_604_800 + world.now / SECOND;
                clock::Answer::Now(Moment::new(seconds, 0).unwrap())
            }
            clock::Request::Listen { .. } => {
                self.listens = true;
                // Whoever listens gets a first signal.
                world.bits |= ALARM;
                clock::Answer::Listen
            }
            clock::Request::Alarm { milliseconds } => {
                if !self.listens {
                    return Err(Error::NotAllowed);
                }
                world.alarms.push(milliseconds);
                let due = world.now + 1_000 * u64::from(milliseconds);
                world.alarm = (milliseconds != 0).then_some(due);
                let is_false = world.has_false_alarms && milliseconds > 1;
                world.false_alarm = is_false.then_some(world.now + 1_000);
                clock::Answer::Alarm
            }
            _ => return Err(Error::UnknownOperation),
        }))
    }
}

/// The slot in which the server has the capability for the clock.
fn alarm_slot() -> SlotName {
    StandIn::root().notification();
    SlotName::from_raw(1_000_000)
}

/// The server, and everything around it. Nothing is freed after a test, which keeps the types
/// simple.
pub struct Computer {
    pub world: Shared,
    pub server: DiskStandIn,
    root: &'static StandIn<RootStandIn>,
    driver: ProgramNumber,
}

impl World {
    /// Returns when the clock signals.
    pub const fn alarm(&self) -> Option<u64> {
        self.alarm
    }
}

/// What the server consists of, without the server.
pub struct Parts {
    pub world: Shared,
    pub disk: Disk<Virtio<Shared, Calls>, Shared, Calls>,
    root: &'static StandIn<RootStandIn>,
    driver: ProgramNumber,
    calls: Root<Calls>,
}

impl Parts {
    /// Makes a disk with so many blocks, and a clock. `change` can change the world before.
    pub fn new(blocks: usize, is_steady: bool, change: impl FnOnce(&mut World)) -> Self {
        let root: &'static _ = Box::leak(Box::new(StandIn::root()));
        let network: &'static _ = Box::leak(Box::new(Network::new(root)));
        let init = Root::with_calls(root.client(1));
        let limit = Limit::new(500).unwrap();
        let driver = init
            .create(limit, Priority::new(5).unwrap(), false)
            .unwrap();
        init.give_device(driver, Place(24)).unwrap();
        init.begin(driver, StartAddress::new(0x40_0000).unwrap(), 0)
            .unwrap();
        let world = Shared(Rc::new(RefCell::new(World {
            root,
            network,
            now: 77,
            deadline: MOST,
            counter: 1_000,
            is_steady,
            bits: 0,
            alarm: None,
            clocks: 0,
            has_clock: false,
            clock_ends: None,
            clock_starts: None,
            client_ends: None,
            has_false_alarms: false,
            false_alarm: None,
            is_broken: false,
            alarms: Vec::new(),
            disk: PaperDisk::new(root, blocks),
            junk: None,
            has_pci: true,
            can_switch_on: true,
            is_limited: false,
            mapped: BTreeSet::new(),
            reports: Vec::new(),
        })));
        world.start_clock();
        change(&mut world.get());

        let calls = network.root(driver.get());
        let rate = ClockRate {
            per_second: SECOND,
            is_steady,
        };
        let slot = SlotName::own(50);
        Self {
            disk: Disk::new(
                Virtio::new(calls, world.clone()),
                Patience::new(calls, world.clone(), rate, slot, alarm_slot()),
            ),
            world,
            root,
            driver,
            calls,
        }
    }

    /// Lets the root program tell of ends, as the server does otherwise.
    pub fn listen(&self) {
        self.calls.listen(self.root.notification()).unwrap();
    }

    /// Lets the root program refuse one request, after so many others.
    pub fn refuse_after(&self, count: usize) {
        let mut root = self.root.server();
        root.refuse_after(count, Error::OutOfMemory);
    }

    pub fn into_computer(self) -> Computer {
        let notification = self.root.notification();
        let server = DiskServer::new(self.calls, notification, self.disk);
        Computer {
            world: self.world,
            server: StandIn::with_replies(server.unwrap()),
            root: self.root,
            driver: self.driver,
        }
    }
}

impl Computer {
    /// Lets the root program refuse one request, after so many others.
    pub fn refuse_after(&self, count: usize) {
        let mut root = self.root.server();
        root.refuse_after(count, Error::OutOfMemory);
    }

    pub fn new(blocks: usize) -> Self {
        Self::with(blocks, |_| {})
    }

    /// Starts everything. `change` can change the world before.
    pub fn with(blocks: usize, change: impl FnOnce(&mut World)) -> Self {
        Parts::new(blocks, true, change).into_computer()
    }

    /// Asks the server as the usual client, and waits for the answer.
    pub fn ask(&self, job: impl Into<Job>) -> Result<Answer, Failure> {
        self.ask_as(CLIENT, job)
    }

    pub fn ask_as(&self, client: u64, job: impl Into<Job>) -> Result<Answer, Failure> {
        let place = 0;
        let begin = match job.into() {
            Job::Ask(request) => return self.wait(&self.begin_as(client, request)),
            Job::Read(first, count) => Request::BeginRead {
                first,
                count,
                place,
            },
            Job::Write(first, count) => Request::BeginWrite {
                first,
                count,
                place,
            },
        };
        self.wait(&self.begin_as(client, begin))?;
        self.wait(&self.begin_as(client, Request::Finish { place }))
    }

    /// Sends a request, whose answer may come later.
    pub fn begin(&self, request: Request) -> Waiting<'_> {
        self.begin_as(CLIENT, request)
    }

    pub fn begin_as(&self, client: u64, request: Request) -> Waiting<'_> {
        self.give_time();
        // Signals come before the next request.
        self.deliver();
        self.server.client(client).begin(request)
    }

    /// Lets time pass until there is an answer.
    pub fn wait(&self, waiting: &Waiting<'_>) -> Result<Answer, Failure> {
        self.give_time();
        loop {
            if let Some(result) = waiting.result() {
                return result;
            }
            self.step();
        }
    }

    /// Lets time pass, while the server sleeps in its loop.
    pub fn pass(&self, time: u64) {
        self.give_time();
        let end = self.world.get().now + time;
        self.deliver();
        while let Some((due, _)) = self.world.next()
            && due <= end
        {
            self.step();
        }
        let mut world = self.world.get();
        world.now = world.now.max(end);
    }

    /// Lets the next thing happen, and tells the server.
    pub fn step(&self) {
        if self.world.get().bits == 0 {
            let (due, event) = self.world.next().expect("the server would wait for ever");
            self.world.happen(due, &event);
        }
        self.deliver();
        let world = self.world.get();
        assert!(world.now <= world.deadline, "the request takes too long");
    }

    /// From now on, a request has the full time again.
    fn give_time(&self) {
        let mut world = self.world.get();
        world.deadline = world.now + MOST;
    }

    /// Gives the server its signals.
    fn deliver(&self) {
        let bits = std::mem::take(&mut self.world.get().bits);
        self.server.signal(bits);
    }

    /// Ends a client.
    pub fn end(&self, client: u64) {
        self.server.client(client).end();
        self.root.end(client);
        self.world.get().bits |= GONE;
    }

    pub fn open_buffer(&self, client: u64) -> Result<Mapping, Failure> {
        let answer = self.ask_as(client, Request::Buffer)?;
        self.map_buffer(client, answer)
    }

    /// Maps the buffer that this answer names.
    pub fn map_buffer(&self, client: u64, answer: Answer) -> Result<Mapping, Failure> {
        let Answer::Buffer(buffer) = answer else {
            panic!("{answer:?} is no buffer");
        };
        let root = Root::with_calls(self.root.client(client));
        root.map_shared(buffer.number, None)
    }

    /// How often the server has asked for RAM for the disk.
    pub fn count_device_pages(&self) -> usize {
        let root = self.root.server();
        let is_one = |request: &Either<_, _>| {
            matches!(request, Either::First(memory::Request::DevicePages { .. }))
        };
        let requests = root.requests().iter();
        requests.filter(|(_, request)| is_one(request)).count()
    }

    /// The programs that the server watches.
    pub fn watched(&self) -> Vec<u64> {
        let watched = self.root.server().watched(self.driver);
        watched.into_iter().map(ProgramNumber::get).collect()
    }
}
