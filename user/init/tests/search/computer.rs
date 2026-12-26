//! A computer on paper. It has the root program, the real file server, and drivers that do what
//! a test wants.
//!
//! As in Hyle, a new program does nothing before `init` waits. Each time `init` waits or asks
//! `pci` or `files` for something, a [moment](Notes::moments) passes. A test can let any
//! program end at any of them.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::sync::OnceLock;

use archive::Archive;
use files::FileServer;
use init::plan::{Program, built_in};
use init::{Init, System};
use protocol::programs::{self, Colour, PciArea, ProgramState, Screen};
use protocol::start_page::StartPage;
use protocol::{
    Argument, Error, Name, ProgramNumber, TypedRequest, clock, disk, keyboard, log, pci, screen,
    terminal,
};
use runtime::either::Either;
use runtime::server::{Call, Context, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network, Node, Reachable, StandIn};
use runtime::start::PANICKED;

use crate::rules;

const PAGE: usize = 4096;
/// The number of `init`.
const INIT: u64 = 1;
/// The number that these tests use to look at the programs.
const VISITOR: u64 = 2;
/// How many Pages `init` has.
const LIMIT: u64 = 60_000;
/// The number of the boot disk, and what stands for it on the start page. This is the example
/// in `process-server.md`.
pub const BOOT_DISK: [u64; 2] = [0x4000_0000_5d1c_0a2e, 0x80];
pub const BOOT_WORD: &str = "boot-disk=5d1c0a2e-0000-4000-8000-000000000000";
pub const PARTITION: &str = "1b4e28ba-2fa1-41d2-883f-0016d3cca427";

/// What a driver does after `after` thousandths of a second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Act {
    pub after: u64,
    /// Whether it offers its service then.
    pub serves: bool,
    /// How long after that it ends, and with which code. Without this, it goes on for ever.
    pub ends: Option<(u64, u64)>,
}

pub const HANGS: Act = Act {
    after: 0,
    serves: false,
    ends: None,
};

pub const SERVES: Act = Act {
    after: 0,
    serves: true,
    ends: None,
};

pub const fn exits(code: u64) -> Act {
    Act {
        after: 0,
        serves: false,
        ends: Some((0, code)),
    }
}

pub const CRASHES: Act = exits(PANICKED);

impl Act {
    pub const fn late(self, after: u64) -> Self {
        Self { after, ..self }
    }

    /// Does the same, and ends so many thousandths of a second later.
    pub const fn then(self, after: u64, code: u64) -> Self {
        Self {
            ends: Some((after, code)),
            ..self
        }
    }
}

/// What the drivers do at one disk. The first run gets the first act of its list, and so on.
/// The last act counts for all further runs.
#[derive(Clone, Debug)]
pub struct Disk {
    pub is_virtio: bool,
    pub look: Vec<Act>,
    pub serve: Vec<Act>,
    pub reset: Vec<Act>,
}

impl Disk {
    /// The disk with the partition that is meant.
    pub fn right() -> Self {
        Self {
            is_virtio: false,
            look: vec![exits(0)],
            serve: vec![SERVES],
            reset: vec![exits(0)],
        }
    }

    /// The disk of another system.
    pub fn other() -> Self {
        Self::right().look(exits(2)).serve(exits(2))
    }

    /// A disk that never answers. Its driver notices that, also at the reset.
    pub fn dead() -> Self {
        let disk = Self::right().look(exits(1).late(25_000));
        let disk = disk.serve(exits(1).late(25_000));
        disk.reset(exits(1).late(25_000))
    }

    /// A disk at which every driver hangs.
    pub fn stuck() -> Self {
        Self::right().look(HANGS).serve(HANGS).reset(HANGS)
    }

    pub fn virtio() -> Self {
        Self {
            is_virtio: true,
            // No driver for these knows `look=yes`. If one ran, it would offer its service.
            look: vec![SERVES],
            ..Self::right()
        }
    }

    pub fn look(mut self, act: Act) -> Self {
        self.look = vec![act];
        self
    }

    pub fn serve(self, act: Act) -> Self {
        self.serves(&[act])
    }

    pub fn serves(mut self, acts: &[Act]) -> Self {
        self.serve = acts.to_vec();
        self
    }

    pub fn reset(self, act: Act) -> Self {
        self.resets(&[act])
    }

    pub fn resets(mut self, acts: &[Act]) -> Self {
        self.reset = acts.to_vec();
        self
    }

    fn act(&self, how: How, run: usize) -> Act {
        let acts = match how {
            How::Look => &self.look,
            How::Serve => &self.serve,
            How::Reset => &self.reset,
        };
        *acts.get(run).or(acts.last()).unwrap()
    }
}

/// What a driver was started for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum How {
    Look,
    Serve,
    Reset,
}

/// What a new file server does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilesAct {
    Works,
    /// It crashes before it offers its service.
    Crashes,
    /// It never offers its service.
    Hangs,
    /// The driver ends with this code while it looks for its file system.
    DriverEnds(u64),
    /// It crashes at the request of `init` with this number, counted from 0.
    CrashesAt(usize),
}

/// What `system.conf` says about the partition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Conf {
    /// There is no such file.
    Missing,
    /// It names [`PARTITION`].
    Names(String),
    /// There is a mistake in `disk.partition`.
    Mistake(String),
    /// The file cannot be read as a whole.
    Unreadable(Vec<u8>),
    /// It says something else.
    Silent(String),
}

impl Conf {
    pub fn partition() -> Self {
        Self::Names(format!("disk.partition = {PARTITION}\n"))
    }

    fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Missing => None,
            Self::Names(text) | Self::Mistake(text) | Self::Silent(text) => Some(text.as_bytes()),
            Self::Unreadable(bytes) => Some(bytes),
        }
    }
}

/// A program that ends at one moment.
#[derive(Clone, Copy, Debug)]
pub struct Fault {
    pub moment: usize,
    /// Its name. `driver` is the driver of any disk.
    pub who: &'static str,
    pub code: u64,
}

/// What a computer is like.
#[derive(Clone, Debug)]
pub struct Setup {
    pub disks: Vec<Disk>,
    /// What the bootloader says.
    pub boot_disk: [u64; 2],
    pub conf: Conf,
    /// Whether an IOMMU limits the disks.
    pub is_limited: bool,
    pub has_area: bool,
    /// What the first file servers do. All further ones work.
    pub files: Vec<FilesAct>,
    pub faults: Vec<Fault>,
    /// The disks, by their numbers, that `pci` hands over to nobody.
    pub not_handed_over: BTreeSet<usize>,
    /// The request of `init` with this number that the root program refuses, counted from 0.
    pub refused: Option<usize>,
    /// Devices that are no disks.
    pub others: Vec<pci::Device>,
}

impl Setup {
    /// A computer that has started from a disk, and that nothing limits.
    pub fn new(disks: &[Disk]) -> Self {
        Self {
            disks: disks.to_vec(),
            boot_disk: BOOT_DISK,
            conf: Conf::Missing,
            is_limited: false,
            has_area: true,
            files: Vec::new(),
            faults: Vec::new(),
            not_handed_over: BTreeSet::new(),
            refused: None,
            others: Vec::new(),
        }
    }

    pub fn files(mut self, acts: &[FilesAct]) -> Self {
        self.files = acts.to_vec();
        self
    }

    pub fn conf(mut self, conf: Conf) -> Self {
        self.conf = conf;
        self
    }

    pub fn limited(mut self, is_limited: bool) -> Self {
        self.is_limited = is_limited;
        self
    }

    pub fn fault(mut self, moment: usize, who: &'static str, code: u64) -> Self {
        self.faults.push(Fault { moment, who, code });
        self
    }

    pub fn start(self) -> Started {
        Started::new(self)
    }
}

/// Where the disk with this number is, counted from 1. The numbers have the order of the
/// places.
pub fn place_of(number: usize) -> pci::Place {
    pci::Place(u16::try_from(number * 0x100).unwrap())
}

/// The other way round.
pub fn number_of(place: pci::Place) -> usize {
    usize::from(place.0 / 0x100)
}

/// Where the registers of a disk are.
fn registers(place: pci::Place) -> u64 {
    0xf000_0000 + u64::from(place.0) * 0x1_0000
}

/// What happens, apart from the requests to the root program.
#[derive(Clone, Debug)]
pub enum Event {
    PciRuns,
    HandOver(pci::Place, ProgramNumber),
    TakeBack(pci::Place),
    DriverRuns {
        place: pci::Place,
        program: ProgramNumber,
        how: How,
        words: Vec<String>,
    },
    FilesRuns {
        has_disk: bool,
    },
    /// `init` has asked `files` for something.
    FilesAsked,
    Time(u64),
}

/// What the servers on paper have heard.
pub struct Notes {
    pub setup: Setup,
    /// What is in the log.
    pub log: String,
    /// What has happened, each time with how many requests the root program had got by then.
    pub events: Vec<(usize, Event)>,
    /// How many moments have passed.
    pub moments: usize,
    /// Who has which disk.
    owners: BTreeMap<pci::Place, ProgramNumber>,
    /// How often a driver has run at each disk.
    runs: BTreeMap<(usize, How), usize>,
    /// The file servers that come next.
    files: VecDeque<FilesAct>,
    /// What drivers do later.
    timers: Vec<(u64, ProgramNumber, Timer)>,
    /// Who has ended by itself.
    dead: BTreeSet<ProgramNumber>,
    /// Drivers that end with this code as soon as they run.
    doomed: BTreeMap<ProgramNumber, u64>,
    /// Whether somebody has ended since `init` has begun its last step.
    has_signal: bool,
}

#[derive(Clone, Copy, Debug)]
enum Timer {
    Begin(Act),
    End(u64),
}

type Files = FileServer<NoClock, Node<'static, 'static>>;

/// A clock that stands still.
pub struct NoClock;

impl files::Clock for NoClock {
    fn seconds(&mut self) -> u64 {
        0
    }
}

/// The programs that run, by name.
pub type Running = Rc<BTreeMap<String, ProgramNumber>>;

/// The computer. Everything in it exists until the tests end.
#[derive(Clone)]
pub struct Computer {
    pub root: &'static StandIn<RootStandIn>,
    network: &'static Network<'static>,
    pub notes: Rc<RefCell<Notes>>,
    time: Rc<Cell<u64>>,
    file_servers: Rc<RefCell<Vec<&'static StandIn<FilesOnPaper>>>>,
    /// The programs that have begun to run.
    awake: Rc<RefCell<BTreeSet<ProgramNumber>>>,
    /// What [`Self::running`] has found, and how many requests there were then.
    known: Rc<RefCell<(usize, Running)>>,
}

/// The servers that need no code of their own.
enum Simple {
    Log,
    Clock,
    Disk,
    Keyboard,
    Screen,
    Terminal,
}

/// A server that ends when its program does. The network would let it answer until `init` waits.
struct Mortal<S>(S, ProgramNumber, Computer);

impl<S: Server> Server for Mortal<S> {
    type Request = S::Request;

    fn request(
        &mut self,
        request: S::Request,
        call: &mut Call<'_, S::Request>,
    ) -> Result<Outcome<<S::Request as TypedRequest>::Answer>, Error> {
        if self.2.is_dead(self.1) {
            return Err(Error::Gone);
        }
        self.0.request(request, call)
    }

    fn signal(&mut self, bits: u64, context: &mut Context<'_, S::Request>) {
        self.0.signal(bits, context);
    }

    fn given_up(&mut self, client: ProgramNumber) {
        self.0.given_up(client);
    }
}

/// Defines a server on paper with a few answers. It refuses everything else.
macro_rules! server {
    ($name:ident, $protocol:ident, $($request:pat => $answer:expr),* $(,)?) => {
        struct $name;

        impl Server for $name {
            type Request = $protocol::Request;

            fn request(
                &mut self,
                request: $protocol::Request,
                _call: &mut Call<'_, $protocol::Request>,
            ) -> Result<Outcome<$protocol::Answer>, Error> {
                let answer = match request {
                    $protocol::Request::Describe => $protocol::Answer::Describe {
                        version: $protocol::VERSION,
                    },
                    $($request => $answer,)*
                    _ => return Err(Error::NotAllowed),
                };
                Ok(Outcome::Answer(answer))
            }
        }
    };
}

server!(ClockOnPaper, clock, clock::Request::SetZone(_) => clock::Answer::SetZone);
server!(DiskOnPaper, disk,);
server!(KeyboardOnPaper, keyboard,);
server!(ScreenOnPaper, screen, screen::Request::Give { .. } => screen::Answer::Give);
server!(TerminalOnPaper, terminal, terminal::Request::Control { .. } => terminal::Answer::Control);

/// The log server.
struct LogOnPaper(Computer);

impl Server for LogOnPaper {
    type Request = log::Request;

    fn request(
        &mut self,
        request: log::Request,
        _call: &mut Call<'_, log::Request>,
    ) -> Result<Outcome<log::Answer>, Error> {
        Ok(Outcome::Answer(match request {
            log::Request::Describe => log::Answer::Describe {
                version: log::VERSION,
            },
            log::Request::Write { text } => {
                self.0.notes.borrow_mut().log.push_str(text.as_str());
                log::Answer::Write
            }
            _ => return Err(Error::NotAllowed),
        }))
    }
}

/// The server that knows the devices.
struct PciOnPaper(Computer, ProgramNumber);

impl Server for PciOnPaper {
    type Request = pci::Request;

    fn request(
        &mut self,
        request: pci::Request,
        call: &mut Call<'_, pci::Request>,
    ) -> Result<Outcome<pci::Answer>, Error> {
        assert_eq!(call.client(), ProgramNumber::INIT);
        self.0.moment();
        if self.0.is_dead(self.1) {
            return Err(Error::Gone);
        }
        let mut notes = self.0.notes.borrow_mut();
        let devices = notes.setup.devices();
        let check = |place| {
            let is_there = devices.iter().any(|device| device.place == place);
            if is_there {
                Ok(())
            } else {
                Err(Error::NotFound)
            }
        };
        let answer = match request {
            pci::Request::Describe => pci::Answer::Describe {
                version: pci::VERSION,
            },
            pci::Request::NextDevice { from } => {
                let mut devices = devices.iter();
                pci::Answer::NextDevice(devices.find(|device| device.place >= from).copied())
            }
            pci::Request::Area { place, number } => {
                check(place)?;
                let (address, size) = match number {
                    0 => (registers(place), 0x4000),
                    _ => (0, 0),
                };
                pci::Answer::Area { address, size }
            }
            pci::Request::HandOver { place, program } => {
                check(place)?;
                if notes.setup.not_handed_over.contains(&number_of(place)) {
                    return Err(Error::LimitReached);
                }
                let has_one = notes.owners.values().any(|owner| *owner == program);
                if has_one || notes.owners.contains_key(&place) {
                    return Err(Error::AlreadyExists);
                }
                notes.owners.insert(place, program);
                drop(notes);
                self.0.note(Event::HandOver(place, program));
                pci::Answer::HandOver
            }
            pci::Request::TakeBack { place } => {
                check(place)?;
                notes.owners.remove(&place);
                drop(notes);
                self.0.note(Event::TakeBack(place));
                pci::Answer::TakeBack
            }
            _ => return Err(Error::InvalidArgument(Argument::Word1)),
        };
        Ok(Outcome::Answer(answer))
    }
}

/// The real file server, which can crash at a request of `init`.
struct FilesOnPaper {
    /// It is there until the test ends.
    server: Option<Files>,
    computer: Computer,
    number: ProgramNumber,
    crashes_at: Option<usize>,
    /// How often `init` has asked it for something.
    asked: usize,
}

impl Server for FilesOnPaper {
    type Request = <Files as Server>::Request;

    fn request(
        &mut self,
        request: Self::Request,
        call: &mut Call<'_, Self::Request>,
    ) -> Result<Outcome<<Self::Request as TypedRequest>::Answer>, Error> {
        if call.client() == ProgramNumber::INIT {
            self.computer.note(Event::FilesAsked);
            if self.crashes_at == Some(self.asked) {
                self.computer.end(self.number, PANICKED);
            }
            self.asked += 1;
            self.computer.moment();
        }
        match &mut self.server {
            Some(server) if !self.computer.is_dead(self.number) => server.request(request, call),
            _ => Err(Error::Gone),
        }
    }

    fn signal(&mut self, bits: u64, context: &mut Context<'_, Self::Request>) {
        if let Some(server) = &mut self.server {
            server.signal(bits, context);
        }
    }

    fn given_up(&mut self, client: ProgramNumber) {
        if let Some(server) = &mut self.server {
            server.given_up(client);
        }
    }
}

impl Setup {
    /// What `pci` finds, in the order of the places.
    fn devices(&self) -> Vec<pci::Device> {
        let mut devices = vec![pci::Device {
            place: pci::Place(0),
            maker: 0x8086,
            model: 0x29c0,
            class: 0x06_0000,
        }];
        devices.extend(&self.others);
        for (number, disk) in (1..).zip(&self.disks) {
            let (maker, model, class) = if disk.is_virtio {
                (0x1af4, 0x1042, 0x01_0000)
            } else {
                (0x144d, 0xa808, 0x01_0802)
            };
            let place = place_of(number);
            devices.push(pci::Device {
                place,
                maker,
                model,
                class,
            });
        }
        devices.sort_by_key(|device| device.place);
        devices
    }
}

impl Computer {
    fn new(setup: Setup) -> Self {
        let root: &'static StandIn<RootStandIn> = Box::leak(Box::new(StandIn::root()));
        root.client(INIT).ask(programs::Request::Describe).unwrap();
        let mut server = root.server();
        server.set_screen(Some(screen_on_paper()));
        let limit = protocol::memory::Limit::new(LIMIT).unwrap();
        server.set_limit(ProgramNumber::INIT, limit);
        let area = PciArea::from_words([0xb000_0000, 0, 256]);
        server.set_pci_area(area.filter(|_| setup.has_area));
        server.limit_devices(setup.is_limited);
        server.set_boot_disk(setup.boot_disk);
        if let Some(count) = setup.refused {
            server.refuse_program_after(ProgramNumber::INIT, count, Error::OutOfMemory);
        }
        drop(server);
        let notes = Notes {
            files: setup.files.iter().copied().collect(),
            setup,
            log: String::new(),
            events: Vec::new(),
            moments: 0,
            owners: BTreeMap::new(),
            runs: BTreeMap::new(),
            timers: Vec::new(),
            dead: BTreeSet::new(),
            doomed: BTreeMap::new(),
            has_signal: false,
        };
        Self {
            root,
            network: Box::leak(Box::new(Network::new(root))),
            notes: Rc::new(RefCell::new(notes)),
            time: Rc::default(),
            file_servers: Rc::default(),
            awake: Rc::default(),
            known: Rc::default(),
        }
    }

    pub fn now(&self) -> u64 {
        self.time.get()
    }

    fn note(&self, event: Event) {
        let count = self.root.server().requests().len();
        self.notes.borrow_mut().events.push((count, event));
    }

    fn is_dead(&self, program: ProgramNumber) -> bool {
        self.notes.borrow().dead.contains(&program)
    }

    /// Ends a program. The network hears of it when `init` waits, because a server can be in the
    /// middle of a request now.
    fn end(&self, program: ProgramNumber, code: u64) {
        let mut notes = self.notes.borrow_mut();
        if notes.dead.insert(program) {
            notes.has_signal = true;
            drop(notes);
            let request = programs::Request::Exit { code };
            self.root.client(program.get()).begin(request);
        }
    }

    /// Ends a program by its name, if it runs.
    pub fn end_name(&self, who: &str, code: u64) -> bool {
        let running = self.running();
        let number = match who {
            "driver" => running.get("nvme").or(running.get("disk")),
            _ => running.get(who),
        };
        let Some(number) = number.copied() else {
            return false;
        };
        if who == "driver" && !self.awake.borrow().contains(&number) {
            // It ends as soon as it runs, so that the list of events has it.
            self.notes.borrow_mut().doomed.insert(number, code);
        } else {
            self.end(number, code);
        }
        true
    }

    /// Lets those programs end whose moment has come.
    fn moment(&self) {
        let mut notes = self.notes.borrow_mut();
        let now = notes.moments;
        notes.moments += 1;
        let faults = &notes.setup.faults;
        let due: Vec<_> = faults
            .iter()
            .filter(|fault| fault.moment == now)
            .copied()
            .collect();
        drop(notes);
        for fault in due {
            self.end_name(fault.who, fault.code);
        }
    }

    /// The programs that run, without `init`.
    ///
    /// The root program notes all requests, and `init` can wait for minutes in steps of 10 ms.
    /// So this looks again only if something else than a question has come.
    pub fn running(&self) -> Running {
        let (count, known) = self.known.borrow().clone();
        let is_question = |request: &Either<_, programs::Request>| {
            use programs::Request::{Connect, NextGone};
            matches!(request, Either::Second(NextGone | Connect { .. }))
        };
        let (is_same, length) = {
            let root = self.root.server();
            let mut new = root.requests().iter().skip(count);
            let is_same = count > 0 && new.all(|(_, request)| is_question(request));
            (is_same, root.requests().len())
        };
        if is_same {
            self.known.borrow_mut().0 = length;
            return known;
        }
        let root = self.network.root(VISITOR);
        let mut found = BTreeMap::new();
        let mut last = 0;
        while let Some(note) = root.next_program(last).unwrap() {
            last = note.program.get();
            if ![INIT, VISITOR].contains(&last)
                && note.state == ProgramState::Running
                && let Some(name) = root.name_of(note.program).unwrap()
            {
                let earlier = found.insert(name.as_str().to_owned(), note.program);
                assert_eq!(earlier, None, "{name:?} runs twice");
            }
        }
        let count = self.root.server().requests().len();
        let found = Rc::new(found);
        *self.known.borrow_mut() = (count, found.clone());
        found
    }

    /// The words on the start page of a program.
    pub fn words(&self, number: ProgramNumber) -> Vec<String> {
        let root = self.root.server();
        let requests = root.requests().iter().rev();
        let argument = requests.into_iter().find_map(|(_, request)| match request {
            Either::Second(programs::Request::Begin {
                program, argument, ..
            }) if *program == number.get() => Some(*argument),
            _ => None,
        });
        let (bytes, _) = root.page(number, argument.unwrap()).unwrap();
        let size = StartPage::used_size(bytes.first_chunk().unwrap()).unwrap();
        let page = StartPage::read(&bytes[..size]).unwrap();
        page.words().map(str::to_owned).collect()
    }

    fn add(&self, number: ProgramNumber, service: &str, kind: &Simple) {
        fn mortal<S: Server + 'static>(
            server: S,
            number: ProgramNumber,
            computer: &Computer,
        ) -> &'static dyn Reachable {
            let server = Mortal(server, number, computer.clone());
            Box::leak(Box::new(StandIn::<_, 8>::new(server)))
        }
        let server = match kind {
            Simple::Log => mortal(LogOnPaper(self.clone()), number, self),
            Simple::Clock => mortal(ClockOnPaper, number, self),
            Simple::Disk => mortal(DiskOnPaper, number, self),
            Simple::Keyboard => mortal(KeyboardOnPaper, number, self),
            Simple::Screen => mortal(ScreenOnPaper, number, self),
            Simple::Terminal => mortal(TerminalOnPaper, number, self),
        };
        self.offer(number, service, server);
    }

    fn offer(&self, number: ProgramNumber, service: &str, server: &'static dyn Reachable) {
        let service = Name::new(service).unwrap();
        self.network.add(number.get(), service, server).unwrap();
    }

    /// Lets a program run for the first time.
    fn wake(&self, name: &str, number: ProgramNumber) {
        match name {
            "log" => self.add(number, name, &Simple::Log),
            "clock" => self.add(number, name, &Simple::Clock),
            "keyboard" => self.add(number, name, &Simple::Keyboard),
            "screen" => self.add(number, name, &Simple::Screen),
            "pci" => {
                self.notes.borrow_mut().owners.clear();
                self.note(Event::PciRuns);
                let server = PciOnPaper(self.clone(), number);
                self.offer(
                    number,
                    name,
                    Box::leak(Box::new(StandIn::<_, 8>::new(server))),
                );
            }
            "disk" | "nvme" => self.wake_driver(number),
            "files" => self.wake_files(number),
            _ if name.starts_with("terminal/") => self.add(number, name, &Simple::Terminal),
            _ => {}
        }
    }

    fn wake_driver(&self, program: ProgramNumber) {
        let words = self.words(program);
        let has = |word: &str| words.iter().any(|other| other == word);
        // `docs/spec/disk.md`: `look` counts only if `reset` is `no`.
        let how = if has("reset=yes") {
            How::Reset
        } else if has("look=yes") {
            How::Look
        } else {
            How::Serve
        };
        let mut notes = self.notes.borrow_mut();
        let owner = notes.owners.iter().find(|(_, owner)| **owner == program);
        // A driver without a device cannot do anything. If `pci` has ended meanwhile, `init`
        // stops it soon.
        let Some((&place, _)) = owner else {
            return;
        };
        let number = number_of(place);
        let run = notes.runs.entry((number, how)).or_default();
        let run = std::mem::replace(run, *run + 1);
        let act = notes.setup.disks[number - 1].act(how, run);
        drop(notes);
        let registers = protocol::memory::Address::new(registers(place)).unwrap();
        let has_them = {
            let root = self.root.server();
            let mut devices = root.devices(program).iter();
            devices.any(|range| range.address().get() == registers.get())
        };
        assert!(has_them, "it has the registers of another disk");
        self.note(Event::DriverRuns {
            place,
            program,
            how,
            words,
        });
        let doomed = self.notes.borrow().doomed.get(&program).copied();
        if let Some(code) = doomed {
            return self.end(program, code);
        }
        let now = self.time.get();
        self.later(now + act.after, program, Timer::Begin(act));
    }

    /// Does something now or later.
    fn later(&self, time: u64, program: ProgramNumber, timer: Timer) {
        if time > self.time.get() {
            return self.notes.borrow_mut().timers.push((time, program, timer));
        }
        match timer {
            Timer::Begin(act) => {
                if act.serves {
                    self.add(program, "disk", &Simple::Disk);
                }
                if let Some((after, code)) = act.ends {
                    self.later(time + after, program, Timer::End(code));
                }
            }
            Timer::End(code) => self.end(program, code),
        }
    }

    fn wake_files(&self, number: ProgramNumber) {
        let has_disk = self.words(number).contains(&"disk=yes".to_owned());
        self.note(Event::FilesRuns { has_disk });
        let act = self.notes.borrow_mut().files.pop_front();
        let act = act.unwrap_or(FilesAct::Works);
        match act {
            FilesAct::Crashes => return self.end(number, PANICKED),
            FilesAct::Hangs => return,
            FilesAct::DriverEnds(code) => {
                self.end_name("driver", code);
            }
            FilesAct::Works | FilesAct::CrashesAt(_) => {}
        }
        let root = self.network.root(number.get());
        let server = FileServer::new(root, self.root.notification(), NoClock, 1_000).unwrap();
        let crashes_at = match act {
            FilesAct::CrashesAt(request) => Some(request),
            _ => None,
        };
        let server = FilesOnPaper {
            server: Some(server),
            computer: self.clone(),
            number,
            crashes_at,
            asked: 0,
        };
        let server: &'static _ = Box::leak(Box::new(StandIn::<_, 8>::new(server)));
        self.file_servers.borrow_mut().push(server);
        self.offer(number, "files", server);
    }

    /// Lets the timers go off that are due, and forgets those of programs that are gone.
    fn run_timers(&self) {
        let now = self.time.get();
        if self.notes.borrow().timers.is_empty() {
            return;
        }
        let running = self.running();
        let mut notes = self.notes.borrow_mut();
        let timers = std::mem::take(&mut notes.timers);
        let is_there = |program| running.values().any(|other| *other == program);
        let (mut due, rest): (Vec<_>, Vec<_>) = timers
            .into_iter()
            .filter(|(_, program, _)| is_there(*program))
            .partition(|(time, _, _)| *time <= now);
        notes.timers = rest;
        drop(notes);
        due.sort_by_key(|(time, _, _)| *time);
        for (time, program, timer) in due {
            if !self.is_dead(program) {
                self.later(time, program, timer);
            }
        }
    }
}

impl System for Computer {
    fn milliseconds(&mut self) -> u64 {
        self.time.get()
    }

    fn settle(&mut self, priority: u64) {
        self.moment();
        self.run_timers();
        let running = self.running();
        let awake = self.awake.borrow().clone();
        for number in &awake {
            if !running.values().any(|other| other == number) {
                self.network.end(number.get());
            }
        }
        let is_there = |number: &ProgramNumber| running.values().any(|other| other == number);
        self.awake.borrow_mut().retain(is_there);
        for (name, number) in in_order(&running) {
            // Somebody who has only now begun can have ended this one.
            if priority_of(&name) >= priority && !awake.contains(&number) && !self.is_dead(number) {
                self.awake.borrow_mut().insert(number);
                self.wake(&name, number);
            }
        }
    }

    fn pause(&mut self, milliseconds: u64, priority: u64) {
        self.time.set(self.time.get() + milliseconds);
        self.note(Event::Time(self.time.get()));
        self.settle(priority);
    }
}

/// The programs that run, those with the highest priority first.
fn in_order(running: &Running) -> Vec<(String, ProgramNumber)> {
    let mut programs: Vec<_> = running
        .iter()
        .map(|(name, number)| (name.clone(), *number))
        .collect();
    programs.sort_by_key(|(name, _)| std::cmp::Reverse(priority_of(name)));
    programs
}

/// The priority that is built in.
fn priority_of(name: &str) -> u64 {
    static TABLE: OnceLock<BTreeMap<String, u64>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let table = built_in(1_280);
        let entries = table
            .iter()
            .map(|entry| (entry.name.to_owned(), entry.priority));
        entries.collect()
    });
    let file = name.split('/').next().unwrap();
    table[if file == "nvme" { "disk" } else { file }]
}

fn screen_on_paper() -> Screen {
    let colour = |shift| Colour { shift, size: 8 };
    Screen {
        address: 0x8000_0000,
        width: 1280,
        height: 800,
        row_size: 5120,
        bits_per_pixel: 32,
        red: colour(16),
        green: colour(8),
        blue: colour(0),
    }
}

/// The smallest program: one segment with one byte.
fn elf() -> Vec<u8> {
    let mut file = vec![0; PAGE + 1];
    file[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    file[16] = 2;
    file[18] = 62;
    file[20] = 1;
    file[32] = 64;
    file[54] = 56;
    file[56] = 1;
    let mut put = |at: usize, number: u64| {
        file[at..at + 8].copy_from_slice(&number.to_le_bytes());
    };
    put(24, 0x40_0000);
    // Read and execute.
    put(64, 1 | (5 << 32));
    for (at, number) in [(8, PAGE as u64), (16, 0x40_0000), (32, 1), (40, 1)] {
        put(64 + at, number);
    }
    file
}

/// An archive with all programs, at a multiple of 4,096.
fn build_archive(system: Option<&[u8]>) -> &'static [u8] {
    let program = elf();
    let names = [
        "log", "clock", "pci", "disk", "files", "pipes", "power", "keyboard", "screen", "terminal",
        "shell", "nvme",
    ];
    let mut files: Vec<(&str, &[u8])> = names.map(|name| (name, &*program)).to_vec();
    files.push(("bin/ls", b"list"));
    files.push(("bin/cat", b"concatenate"));
    files.extend(system.map(|bytes| ("system.conf", bytes)));
    let size = archive::size(&files).unwrap();
    let room = Box::leak(vec![0; size + PAGE].into_boxed_slice());
    let start = room.as_ptr().align_offset(PAGE);
    let room = &mut room[start..start + size];
    archive::write(&files, room).unwrap();
    room
}

fn archive(conf: &Conf) -> Archive<'static> {
    static PLAIN: OnceLock<&'static [u8]> = OnceLock::new();
    let bytes = match conf.bytes() {
        None => PLAIN.get_or_init(|| build_archive(None)),
        system => build_archive(system),
    };
    Archive::new(bytes).unwrap()
}

/// `init` in a computer. Whenever it has nothing to do, the [rules](rules::check) are checked.
pub struct Started {
    pub computer: Computer,
    init: Init<'static, Computer, Node<'static, 'static>>,
}

/// The computer itself stays, because its parts refer to each other. But what takes most of the
/// memory goes:the files of all programs, the list of requests, and the file servers.
impl Drop for Started {
    fn drop(&mut self) {
        // After a failure, somebody can still be in the middle of something.
        if !std::thread::panicking() {
            drop(std::mem::take(&mut *self.computer.root.server()));
            self.computer.notes.borrow_mut().events = Vec::new();
            for server in self.computer.file_servers.take() {
                server.server().server = None;
            }
        }
    }
}

impl Started {
    fn new(setup: Setup) -> Self {
        let computer = Computer::new(setup);
        let archive = archive(&computer.notes.borrow().setup.conf);
        let root = computer.network.root(INIT);
        let notification = computer.root.notification();
        let init = Init::new(root, notification, computer.clone(), archive).unwrap();
        let mut started = Self { computer, init };
        started.go_on();
        started
    }

    /// Lets `init` do everything that there is to do, and checks the rules.
    pub fn go_on(&mut self) {
        self.step();
        self.computer.note(Event::Time(self.computer.now()));
        rules::check(&self.computer);
        let number = self.init.number(Program::Disk);
        assert_eq!(number, self.driver(), "{}", self.report());
    }

    /// Does what the program around `init` does: one step after each signal.
    fn step(&mut self) {
        for _ in 0..200 {
            self.computer.notes.borrow_mut().has_signal = false;
            self.init.step();
            self.computer.settle(1);
            if !self.computer.notes.borrow().has_signal {
                return;
            }
        }
        panic!("`init` is never done\n{}", self.report());
    }

    /// Lets a program end at a moment that is still to come.
    pub fn add_fault(&self, moment: usize, who: &'static str, code: u64) {
        let fault = Fault { moment, who, code };
        self.computer.notes.borrow_mut().setup.faults.push(fault);
    }

    /// Forgets what a test has planned for the start and has not happened there.
    pub fn forget_plans(&mut self) {
        let mut notes = self.computer.notes.borrow_mut();
        notes.setup.faults.clear();
        notes.files.clear();
    }

    /// Lets time pass in which `init` only waits.
    pub fn pass(&mut self, milliseconds: u64) {
        self.sleep(milliseconds);
        self.go_on();
    }

    fn sleep(&mut self, milliseconds: u64) {
        self.computer.pause(milliseconds, 1);
        if self.computer.notes.borrow().has_signal {
            self.step();
        }
    }

    /// Does the same in small steps, so that `init` hears at once of everything that happens
    /// meanwhile.
    pub fn wait(&mut self, milliseconds: u64) {
        for _ in 0..milliseconds / 500 {
            self.sleep(500);
        }
        self.go_on();
    }

    /// Ends one program, a minute after everything else. So these ends are never too many.
    pub fn end(&mut self, who: &str, code: u64) {
        self.pass(60_000);
        self.end_now(&[(who, code)]);
    }

    /// Ends several programs at once.
    pub fn end_now(&mut self, programs: &[(&str, u64)]) {
        for (who, code) in programs {
            assert!(self.computer.end_name(who, *code), "{who} does not run");
        }
        self.go_on();
    }

    /// The driver that runs.
    pub fn driver(&self) -> Option<ProgramNumber> {
        let running = self.computer.running();
        running.get("nvme").or(running.get("disk")).copied()
    }

    pub fn runs(&self, name: &str) -> bool {
        self.computer.running().contains_key(name)
    }

    pub fn number(&self, name: &str) -> ProgramNumber {
        self.computer.running()[name]
    }

    /// The number of the disk that `files` uses.
    pub fn used(&self) -> Option<usize> {
        let words = self.computer.words(self.number("files"));
        let notes = self.computer.notes.borrow();
        let has_disk = words.contains(&"disk=yes".to_owned());
        assert_ne!(has_disk, words.contains(&"disk=no".to_owned()), "{words:?}");
        has_disk.then(|| {
            let mut events = notes.events.iter().rev();
            let last = events.find_map(|(_, event)| match event {
                Event::DriverRuns {
                    place,
                    how: How::Serve,
                    ..
                } => Some(number_of(*place)),
                _ => None,
            });
            last.unwrap()
        })
    }

    pub fn log(&self) -> String {
        self.computer.notes.borrow().log.clone()
    }

    pub fn story(&self) -> Vec<String> {
        rules::story(&self.computer)
    }

    /// The numbers of those requests of `init` that fit, as [`Setup::refused`] counts them.
    pub fn requests(&self, fits: impl Fn(&programs::Request) -> bool) -> Vec<usize> {
        let root = self.computer.root.server();
        let requests = root.requests().iter();
        // The first one comes from the computer.
        let own = requests
            .filter(|(client, _)| *client == ProgramNumber::INIT)
            .skip(1);
        let own = own.enumerate().filter(|(_, (_, request))| match request {
            Either::First(_) => false,
            Either::Second(request) => fits(request),
        });
        own.map(|(number, _)| number).collect()
    }

    /// Only what the drivers were started for, such as `look 2`.
    pub fn drivers(&self) -> Vec<String> {
        let is_run = |line: &String| {
            ["look ", "serve ", "reset "]
                .iter()
                .any(|how| line.starts_with(how))
        };
        self.story().into_iter().filter(is_run).collect()
    }

    /// What helps to understand a failure.
    pub fn report(&self) -> String {
        rules::report(&self.computer)
    }

    /// Checks which disk `files` uses, and that nobody has to do without a shell.
    #[track_caller]
    pub fn check_used(&self, number: Option<usize>) {
        assert_eq!(self.used(), number, "{}", self.report());
        if number.is_some() {
            assert!(self.driver().is_some(), "{}", self.report());
        } else {
            let log = self.log();
            let mut lines = log.lines().filter(|line| line.starts_with("init: "));
            assert!(
                lines.any(|line| line.contains("disk") || line.contains("RAM")),
                "no reason: {}",
                self.report()
            );
        }
    }
}
