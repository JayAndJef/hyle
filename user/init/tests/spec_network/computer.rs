//! A computer on paper. It has the root program, the real file server, a virtio disk, network
//! cards and USB controllers. What their drivers, `random` and `net` do is up to each test.
//!
//! As in Hyle, a new program does nothing before `init` waits. Each time `init` waits or asks a
//! server for something, a [moment](Notes::moments) passes. A test can let any program end at
//! any of them.
//!
//! It is made in the same way as the one of `tests/usb`, which has no network.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Mutex;

use archive::{Archive, Contents};
use files::FileServer;
use init::{Init, System};
use protocol::programs::{self, Colour, PciArea, ProgramState, Screen};
use protocol::start_page::StartPage;
use protocol::{
    Argument, Error, Name, ProgramNumber, TypedRequest, clock, disk, keyboard, log, network, pci,
    random, screen, stick, terminal, usb_devices,
};
use runtime::either::Either;
use runtime::files::Files as FilesClient;
use runtime::links::Links;
use runtime::server::{Call, Context, Outcome, Server};
use runtime::slots::FreeSlots;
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
pub const LIMIT: u64 = 60_000;
/// The files that every archive here has for `/bin`.
pub const TOOLS: [(&str, &[u8]); 2] = [("bin/ls", b"list"), ("bin/cat", b"concatenate")];
/// The class of a USB controller with xHCI.
pub const XHCI: u32 = 0x0c_0330;
/// Where the disk is.
pub const DISK: pci::Place = pci::Place(0x0280);
/// Where the USB controllers are.
pub const USB: [pci::Place; 2] = [pci::Place(0x00a0), pci::Place(0x0300)];
/// Where a card is that comes before the disk, and one that comes after it.
pub const EARLY: pci::Place = pci::Place(0x0018);
pub const LATE: pci::Place = pci::Place(0x0400);
/// The code of `random` without a good source, and of a driver that cannot use its device.
pub const USELESS: u64 = 2;
/// The files without which `init` uses no card.
pub const FILES: [&str; 3] = ["random", "net", "virtio-net"];

/// What a program does after `after` thousandths of a second.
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

/// A program that works.
pub const WORKS: Act = Act {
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
}

/// What the drivers do at one device. The first run gets the first act of its list, and so on.
/// The last act counts for all further runs.
#[derive(Clone, Debug)]
pub struct Device {
    pub serve: Vec<Act>,
    pub reset: Vec<Act>,
}

impl Device {
    /// Every driver works here.
    pub fn good() -> Self {
        Self {
            serve: vec![WORKS],
            reset: vec![exits(0)],
        }
    }

    pub fn serves(mut self, acts: &[Act]) -> Self {
        self.serve = acts.to_vec();
        self
    }

    pub fn resets(mut self, acts: &[Act]) -> Self {
        self.reset = acts.to_vec();
        self
    }

    fn act(&self, how: How, run: usize) -> Act {
        let acts = match how {
            How::Serve => &self.serve,
            How::Reset => &self.reset,
        };
        *acts.get(run).or(acts.last()).unwrap()
    }
}

/// What a driver was started for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum How {
    Serve,
    Reset,
}

/// A program that ends at one moment.
#[derive(Clone, Copy, Debug)]
pub struct Fault {
    pub moment: usize,
    pub who: &'static str,
    pub code: u64,
}

/// A network card.
#[derive(Clone, Debug)]
pub struct Card {
    pub place: pci::Place,
    pub model: u16,
    pub device: Device,
}

impl Card {
    pub fn at(place: pci::Place) -> Self {
        Self {
            place,
            model: 0x1041,
            device: Device::good(),
        }
    }
}

/// What is stored in the archive under a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A file with so many [bytes](bytes_of).
    File(usize),
    /// A link to this path.
    Link(String),
}

/// The bytes of a file with this name and size. No two files have the same ones, and no two
/// Pages of a file either.
pub fn bytes_of(name: &str, size: usize) -> Vec<u8> {
    let start = name.bytes().fold(7_usize, |sum, byte| {
        (sum * 31 + usize::from(byte)) % 1_000_003
    });
    let byte = |at: usize| ((start + at + at / 251 + at / PAGE * 13) % 256).try_into();
    (0..size).map(|at| byte(at).unwrap()).collect()
}

/// What a computer is like.
#[derive(Clone, Debug)]
pub struct Setup {
    /// The network cards, in any order.
    pub cards: Vec<Card>,
    /// What `random` and `net` do. The first run does the first of these, and so on.
    pub random: Vec<Act>,
    pub net: Vec<Act>,
    /// The USB controllers, at most two.
    pub controllers: Vec<Device>,
    /// The virtio disk, if there is one.
    pub disk: Option<Device>,
    /// What is in `system.conf`, if there is one.
    pub conf: Option<String>,
    /// The interrupt of the card, and whether `system.conf` permits it.
    pub interrupt: u64,
    pub says_no: bool,
    /// Whether an IOMMU limits the devices.
    pub is_limited: bool,
    pub has_area: bool,
    pub has_screen: bool,
    /// The files that the archive lacks.
    pub missing: Vec<&'static str>,
    pub faults: Vec<Fault>,
    /// The devices that `pci` hands over to nobody.
    pub not_handed_over: BTreeSet<pci::Place>,
    /// The request of `init` with this number that the root program refuses, counted from 0.
    pub refused: Option<usize>,
    /// Devices of other kinds.
    pub others: Vec<pci::Device>,
    /// What the archive has besides the programs and [`TOOLS`], by name.
    pub entries: BTreeMap<String, Kind>,
    /// How many Pages `init` has.
    pub pages: u64,
}

impl Setup {
    /// A computer without a card and without USB, and with a disk that works.
    pub fn without_card() -> Self {
        Self {
            cards: Vec::new(),
            random: vec![WORKS],
            net: vec![WORKS],
            controllers: Vec::new(),
            disk: Some(Device::good()),
            conf: None,
            interrupt: 137,
            says_no: false,
            is_limited: false,
            has_area: true,
            has_screen: true,
            missing: Vec::new(),
            faults: Vec::new(),
            not_handed_over: BTreeSet::new(),
            refused: None,
            others: Vec::new(),
            entries: BTreeMap::new(),
            pages: LIMIT,
        }
    }

    /// The same with a card that works.
    pub fn good() -> Self {
        Self::without_card().card(Card::at(LATE))
    }

    pub fn card(mut self, card: Card) -> Self {
        self.cards.push(card);
        self
    }

    /// What the driver of the first card does.
    pub fn driver(mut self, serve: &[Act], reset: &[Act]) -> Self {
        self.cards[0].device = Device::good().serves(serve).resets(reset);
        self
    }

    pub fn random(mut self, acts: &[Act]) -> Self {
        self.random = acts.to_vec();
        self
    }

    pub fn net(mut self, acts: &[Act]) -> Self {
        self.net = acts.to_vec();
        self
    }

    pub fn usb(mut self, count: usize) -> Self {
        self.controllers = vec![Device::good(); count];
        self
    }

    /// `system.conf` says this too.
    pub fn conf(mut self, text: &str) -> Self {
        self.conf = Some(self.conf.unwrap_or_default() + text + "\n");
        self
    }

    /// The archive also has this file, with so many bytes.
    pub fn file(mut self, name: &str, size: usize) -> Self {
        self.entries.insert(name.to_owned(), Kind::File(size));
        self
    }

    /// The archive also has a link with this name to `target`.
    pub fn link(mut self, name: &str, target: &str) -> Self {
        self.entries
            .insert(name.to_owned(), Kind::Link(target.to_owned()));
        self
    }

    /// The archive has a Unix program.
    pub fn unix(self) -> Self {
        self.file("usr/bin/awk", 5_000)
    }

    pub fn limited(mut self, is_limited: bool) -> Self {
        self.is_limited = is_limited;
        self
    }

    pub fn fault(mut self, moment: usize, who: &'static str, code: u64) -> Self {
        self.faults.push(Fault { moment, who, code });
        self
    }

    /// The place of the card that `init` uses. "It uses the first one […]. If `system.conf` has
    /// `network = no`, or the archive lacks one of the files `random`, `net` and `virtio-net`, it
    /// uses none", and "Without a screen, `init` […] starts […] nothing for the network."
    pub fn used(&self) -> Option<pci::Place> {
        let may_use = self.has_area
            && self.has_screen
            && !self.says_no
            && !self.missing.iter().any(|file| FILES.contains(file));
        let first = self.cards.iter().map(|card| card.place).min();
        first.filter(|_| may_use)
    }

    /// Whether the archive has something for `/usr`.
    pub fn has_unix(&self) -> bool {
        self.entries.keys().any(|name| name.starts_with("usr/"))
    }

    /// Whether `random` has to run. "`random`, if there is a network card or the archive has
    /// `usr/`", and "`random` also runs without a card, and with `network = no`, if the archive has
    /// `usr/`". Without a screen there is "nothing for the network", and nobody who could ask it.
    pub fn wants_random(&self) -> bool {
        let is_possible = self.has_screen && !self.missing.contains(&"random");
        is_possible && (self.used().is_some() || self.has_unix())
    }

    fn device(&self, place: pci::Place) -> &Device {
        if place == DISK {
            return self.disk.as_ref().unwrap();
        }
        let card = self.cards.iter().find(|card| card.place == place);
        card.map_or_else(
            || &self.controllers[USB.iter().position(|usb| *usb == place).unwrap()],
            |card| &card.device,
        )
    }

    pub fn start(self) -> Started {
        Started::new(self)
    }
}

/// The areas with registers of a device, by their numbers.
pub fn areas(place: pci::Place) -> [Option<(u64, u64)>; 6] {
    let first = 0xe000_0000 + u64::from(place.0) * 0x2_0000;
    let second = Some((first + 0x1_0000, 0x4000));
    if place == DISK || USB.contains(&place) {
        [Some((first, 0x1_0000)), None, None, None, None, None]
    } else {
        // As QEMU has them: a table of interrupts, and the registers.
        [None, Some((first, 0x1000)), None, None, second, None]
    }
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
        name: String,
        words: Vec<String>,
    },
    FilesRuns,
    Time(u64),
    /// `init` has nothing more to do.
    Quiet,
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
    /// Who has which device.
    owners: BTreeMap<pci::Place, ProgramNumber>,
    /// How often a driver has run at each device.
    runs: BTreeMap<(pci::Place, How), usize>,
    /// How often `random` and `net` have run.
    others: BTreeMap<String, usize>,
    /// What drivers do later.
    timers: Vec<(u64, ProgramNumber, Timer)>,
    /// Who has ended by itself.
    dead: BTreeSet<ProgramNumber>,
    /// Programs that end with this code as soon as they run.
    doomed: BTreeMap<ProgramNumber, u64>,
    /// Whether somebody has ended since `init` has begun its last step.
    has_signal: bool,
}

#[derive(Clone, Copy, Debug)]
enum Timer {
    Begin(Act),
    End(u64),
}

/// The settings `limit` and `tmp` of `files`, in Pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    pub limit: u64,
    pub tmp: u64,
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
    /// The links of the shells that [`Started::files`] has used.
    links: Rc<RefCell<BTreeMap<ProgramNumber, &'static Links<Node<'static, 'static>>>>>,
}

/// The servers that need no code of their own.
enum Simple {
    Log,
    Disk,
    Random,
    Net,
    Keyboard,
    Stick,
    Drivers,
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
server!(StickOnPaper, stick,);
server!(DriversOnPaper, usb_devices,);
server!(ScreenOnPaper, screen, screen::Request::Give { .. } => screen::Answer::Give);
server!(TerminalOnPaper, terminal, terminal::Request::Control { .. } => terminal::Answer::Control);
server!(NetOnPaper, network,);

/// The server for random numbers. The numbers mean nothing here.
struct RandomOnPaper;

impl Server for RandomOnPaper {
    type Request = random::Request;

    fn request(
        &mut self,
        request: random::Request,
        _call: &mut Call<'_, random::Request>,
    ) -> Result<Outcome<random::Answer>, Error> {
        Ok(Outcome::Answer(match request {
            random::Request::Describe => random::Answer::Describe {
                version: random::VERSION,
            },
            random::Request::Draw => random::Answer::Draw { words: [4; 4] },
        }))
    }
}

/// A server that lets a [moment](Notes::moments) pass before each request.
struct Slow<S>(S, Computer);

impl<S: Server> Server for Slow<S> {
    type Request = S::Request;

    fn request(
        &mut self,
        request: S::Request,
        call: &mut Call<'_, S::Request>,
    ) -> Result<Outcome<<S::Request as TypedRequest>::Answer>, Error> {
        self.1.moment();
        self.0.request(request, call)
    }
}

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
                self.0.moment();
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
                let (address, size) = areas(place)[usize::from(number)].unwrap_or_default();
                pci::Answer::Area { address, size }
            }
            pci::Request::HandOver { place, program } => {
                check(place)?;
                if notes.setup.not_handed_over.contains(&place) {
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

/// The real file server.
struct FilesOnPaper {
    /// It is there until the test ends.
    server: Option<Files>,
    computer: Computer,
    number: ProgramNumber,
}

impl Server for FilesOnPaper {
    type Request = <Files as Server>::Request;

    fn request(
        &mut self,
        request: Self::Request,
        call: &mut Call<'_, Self::Request>,
    ) -> Result<Outcome<<Self::Request as TypedRequest>::Answer>, Error> {
        if call.client() == ProgramNumber::INIT {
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
        let controllers = USB.iter().zip(&self.controllers);
        devices.extend(controllers.map(|(place, _)| pci::Device {
            place: *place,
            maker: 0x1b21,
            model: 0x2142,
            class: XHCI,
        }));
        devices.extend(self.cards.iter().map(|card| pci::Device {
            place: card.place,
            maker: 0x1af4,
            model: card.model,
            class: 0x02_0000,
        }));
        devices.extend(self.disk.as_ref().map(|_| pci::Device {
            place: DISK,
            maker: 0x1af4,
            model: 0x1042,
            class: 0x01_0000,
        }));
        devices.sort_by_key(|device| device.place);
        devices
    }
}

impl Computer {
    fn new(setup: Setup) -> Self {
        let root: &'static StandIn<RootStandIn> = Box::leak(Box::new(StandIn::root()));
        root.client(INIT).ask(programs::Request::Describe).unwrap();
        let mut server = root.server();
        server.set_screen(setup.has_screen.then(screen_on_paper));
        let limit = protocol::memory::Limit::new(setup.pages).unwrap();
        server.set_limit(ProgramNumber::INIT, limit);
        let area = PciArea::from_words([0xb000_0000, 0, 256]);
        server.set_pci_area(area.filter(|_| setup.has_area));
        server.limit_devices(setup.is_limited);
        if let Some(count) = setup.refused {
            server.refuse_program_after(ProgramNumber::INIT, count, Error::OutOfMemory);
        }
        drop(server);
        let notes = Notes {
            setup,
            log: String::new(),
            events: Vec::new(),
            moments: 0,
            owners: BTreeMap::new(),
            runs: BTreeMap::new(),
            others: BTreeMap::new(),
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
            links: Rc::default(),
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
        let Some(number) = running.get(who).copied() else {
            return false;
        };
        let is_ours = who == "disk" || who.starts_with("usb/") || FILES.contains(&who);
        if is_ours && !self.awake.borrow().contains(&number) {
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

    /// The state of every program that somebody has created.
    pub fn states(&self) -> Vec<ProgramState> {
        let root = self.network.root(VISITOR);
        let mut states = Vec::new();
        let mut last = 0;
        while let Some(note) = root.next_program(last).unwrap() {
            last = note.program.get();
            states.push(note.state);
        }
        states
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

    /// What `init` has told this file server.
    pub fn room(&self, number: ProgramNumber) -> Room {
        let words = self.words(number);
        let number = |name: &str| {
            let mut found = words.iter().filter_map(|word| word.strip_prefix(name));
            let value = found
                .next()
                .unwrap_or_else(|| panic!("no {name} {words:?}"));
            assert_eq!(found.next(), None, "{words:?}");
            value.parse().unwrap()
        };
        Room {
            limit: number("limit="),
            tmp: number("tmp="),
        }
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
            Simple::Disk => mortal(DiskOnPaper, number, self),
            Simple::Keyboard => mortal(KeyboardOnPaper, number, self),
            Simple::Stick => mortal(StickOnPaper, number, self),
            Simple::Drivers => mortal(DriversOnPaper, number, self),
            Simple::Random => mortal(RandomOnPaper, number, self),
            Simple::Net => mortal(NetOnPaper, number, self),
        };
        self.offer(number, service, server);
    }

    fn offer(&self, number: ProgramNumber, service: &str, server: &'static dyn Reachable) {
        let service = Name::new(service).unwrap();
        self.network.add(number.get(), service, server).unwrap();
    }

    /// Adds a server at which moments pass. A program that ends in one does not answer any more.
    fn add_slow<S: Server + 'static>(&self, number: ProgramNumber, service: &str, server: S) {
        let server = Slow(Mortal(server, number, self.clone()), self.clone());
        self.offer(
            number,
            service,
            Box::leak(Box::new(StandIn::<_, 8>::new(server))),
        );
    }

    /// Lets a program run for the first time.
    fn wake(&self, name: &str, number: ProgramNumber) {
        match name {
            "log" => self.add(number, name, &Simple::Log),
            "clock" => self.add_slow(number, name, ClockOnPaper),
            "keyboard" => self.add(number, name, &Simple::Keyboard),
            "screen" => self.add_slow(number, name, ScreenOnPaper),
            "stick" => {
                // One program with two services.
                self.add(number, name, &Simple::Stick);
                self.add(number, "usb-devices", &Simple::Drivers);
            }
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
            "disk" | "virtio-net" => self.wake_driver(name, number),
            "random" | "net" => self.wake_other(name, number),
            "files" => self.wake_files(number),
            _ if name.starts_with("usb/") => self.wake_driver(name, number),
            _ if name.starts_with("terminal/") => {
                self.add_slow(number, name, TerminalOnPaper);
            }
            _ => {}
        }
    }

    fn wake_driver(&self, name: &str, program: ProgramNumber) {
        let words = self.words(program);
        let is_reset = words.iter().any(|word| word == "reset=yes");
        let how = if is_reset { How::Reset } else { How::Serve };
        let mut notes = self.notes.borrow_mut();
        let owner = notes.owners.iter().find(|(_, owner)| **owner == program);
        // A driver without a device cannot do anything. If `pci` has ended meanwhile, `init`
        // stops it soon.
        let Some((&place, _)) = owner else {
            return;
        };
        let run = notes.runs.entry((place, how)).or_default();
        let run = std::mem::replace(run, *run + 1);
        let act = notes.setup.device(place).act(how, run);
        drop(notes);
        self.note(Event::DriverRuns {
            place,
            program,
            how,
            name: name.to_owned(),
            words,
        });
        self.act(program, act);
    }

    fn wake_other(&self, name: &str, program: ProgramNumber) {
        let mut notes = self.notes.borrow_mut();
        let run = notes.others.entry(name.to_owned()).or_default();
        let run = std::mem::replace(run, *run + 1);
        let acts = if name == "net" {
            &notes.setup.net
        } else {
            &notes.setup.random
        };
        let act = *acts.get(run).or(acts.last()).unwrap();
        drop(notes);
        self.act(program, act);
    }

    fn act(&self, program: ProgramNumber, act: Act) {
        let doomed = self.notes.borrow().doomed.get(&program).copied();
        if let Some(code) = doomed {
            return self.end(program, code);
        }
        let now = self.time.get();
        self.later(now + act.after, program, Timer::Begin(act));
    }

    /// The name of a program that runs.
    fn name(&self, program: ProgramNumber) -> String {
        let running = self.running();
        let found = running.iter().find(|(_, number)| **number == program);
        found.unwrap().0.clone()
    }

    /// Does something now or later.
    fn later(&self, time: u64, program: ProgramNumber, timer: Timer) {
        if time > self.time.get() {
            return self.notes.borrow_mut().timers.push((time, program, timer));
        }
        match timer {
            Timer::Begin(act) => {
                match self.name(program).as_str() {
                    _ if !act.serves => {}
                    "disk" => self.add(program, "disk", &Simple::Disk),
                    "random" => self.add(program, random::SERVICE, &Simple::Random),
                    "net" => {
                        // One program with three services.
                        for service in ["network", "network-listen", "network-cards"] {
                            self.add(program, service, &Simple::Net);
                        }
                    }
                    _ => {}
                }
                if let Some((after, code)) = act.ends {
                    self.later(time + after, program, Timer::End(code));
                }
            }
            Timer::End(code) => self.end(program, code),
        }
    }

    fn wake_files(&self, number: ProgramNumber) {
        self.note(Event::FilesRuns);
        let root = self.network.root(number.get());
        let Room { limit, tmp } = self.room(number);
        // The real one would use the disk instead.
        let limit = if self.words(number).contains(&"disk=yes".to_owned()) {
            1_000
        } else {
            limit
        };
        let server = FileServer::new(root, self.root.notification(), NoClock, limit).unwrap();
        let server = server.with_tmp(tmp);
        let server = FilesOnPaper {
            server: Some(server),
            computer: self.clone(),
            number,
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

/// The priority that is built in, from the table of the page.
fn priority_of(name: &str) -> u64 {
    match name.split('/').next().unwrap() {
        "log" => 58,
        "pci" | "random" => 57,
        "clock" | "keyboard" => 56,
        "stick" => 55,
        "usb" => 54,
        "disk" | "screen" => 54,
        "power" | "net" => 53,
        "files" | "virtio-net" => 52,
        "pipes" => 51,
        "terminal" => 50,
        "shell" => 40,
        _ => panic!("`init` has started {name:?}"),
    }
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
fn build_archive(setup: &Setup) -> &'static [u8] {
    let program = elf();
    let names = [
        "log",
        "clock",
        "pci",
        "disk",
        "files",
        "pipes",
        "power",
        "keyboard",
        "screen",
        "terminal",
        "shell",
        "nvme",
        "stick",
        "usb",
        "random",
        "net",
        "virtio-net",
    ];
    let names = names.iter().filter(|name| !setup.missing.contains(name));
    let mut files: Vec<(&str, Contents<'_>)> =
        names.map(|name| (*name, (&*program).into())).collect();
    files.extend(TOOLS.map(|(name, bytes)| (name, bytes.into())));
    let conf = setup.conf.as_ref();
    files.extend(conf.map(|text| ("system.conf", text.as_bytes().into())));
    let entries = setup.entries.iter();
    let sizes = entries.clone().map(|(name, kind)| match kind {
        Kind::File(size) => bytes_of(name, *size),
        Kind::Link(_) => Vec::new(),
    });
    let sizes: Vec<_> = sizes.collect();
    files.extend(entries.zip(&sizes).map(|((name, kind), bytes)| {
        let contents = match kind {
            Kind::File(_) => Contents::File(bytes),
            Kind::Link(target) => Contents::Link(target),
        };
        (&**name, contents)
    }));
    let size = archive::size(&files).unwrap();
    let room = Box::leak(vec![0; size + PAGE].into_boxed_slice());
    let start = room.as_ptr().align_offset(PAGE);
    let room = &mut room[start..start + size];
    archive::write(&files, room).unwrap();
    room
}

/// The archive of a computer. It stays in memory until all tests have ended, so there is only
/// one of each kind.
fn archive(setup: &Setup) -> Archive<'static> {
    /// `system.conf`, the missing files, and the entries.
    type Key = (
        Option<String>,
        Vec<&'static str>,
        Vec<(String, Option<usize>, String)>,
    );
    static KNOWN: Mutex<BTreeMap<Key, &'static [u8]>> = Mutex::new(BTreeMap::new());
    let entries = setup.entries.iter().map(|(name, kind)| match kind {
        Kind::File(size) => (name.clone(), Some(*size), String::new()),
        Kind::Link(target) => (name.clone(), None, target.clone()),
    });
    let key = (setup.conf.clone(), setup.missing.clone(), entries.collect());
    let mut known = KNOWN.lock().unwrap();
    let bytes = known.entry(key).or_insert_with(|| build_archive(setup));
    Archive::new(bytes).unwrap()
}

/// `init` in a computer. Whenever it has nothing to do, the [rules](rules::check) are checked.
pub struct Started {
    pub computer: Computer,
    init: Init<'static, Computer, Node<'static, 'static>>,
}

/// The computer itself stays, because its parts refer to each other. But what takes most of the
/// memory goes: the files and the memory of all programs, the list of requests, and the file
/// servers.
impl Drop for Started {
    fn drop(&mut self) {
        // After a failure, somebody can still be in the middle of something.
        if !std::thread::panicking() {
            // The next computer of this Thread gets the memory of the programs.
            std::mem::take(&mut *self.computer.root.server()).give_memory_back();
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
        let archive = archive(&computer.notes.borrow().setup);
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
        self.computer.note(Event::Quiet);
        rules::check(&self.computer);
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

    /// Sends a request of a program to the root program.
    pub fn ask(&self, who: &str, request: programs::Request) -> programs::Answer {
        self.computer
            .root
            .client(self.number(who).get())
            .ask(request)
            .unwrap()
    }

    /// The requests that the root program can refuse for want of something. Whoever stops a
    /// program or hears of an end needs nothing. So a refusal there never happens, and the
    /// stand-in would let `init` wait for ever.
    pub fn refusable(&self) -> Vec<usize> {
        use programs::Request::{DeviceIsOff, NextGone, Stop, Wait};
        self.requests(|request| {
            !matches!(
                request,
                DeviceIsOff { .. } | NextGone | Stop { .. } | Wait { .. }
            )
        })
    }

    /// Lets a program connect to a service that must be there.
    pub fn connect(&self, who: &str, service: &str) {
        let root = self.computer.network.root(self.number(who).get());
        let name = Name::new(service).unwrap();
        root.connect(name, &mut FreeSlots::new()).unwrap();
    }

    /// The numbers of all programs that run, by name.
    pub fn numbers(&self) -> BTreeMap<String, ProgramNumber> {
        (*self.computer.running()).clone()
    }

    pub fn runs(&self, name: &str) -> bool {
        self.computer.running().contains_key(name)
    }

    pub fn number(&self, name: &str) -> ProgramNumber {
        self.computer.running()[name]
    }

    /// The file server, as a shell sees it. A program has one buffer at each server, so each shell
    /// keeps its link.
    pub fn files(&self, shell: &str) -> FilesClient<'static, Node<'static, 'static>> {
        let number = self.number(shell);
        let mut links = self.computer.links.borrow_mut();
        let links = links.entry(number).or_insert_with(|| {
            Box::leak(Box::new(Links::new(
                self.computer.network.root(number.get()),
            )))
        });
        FilesClient::new(links.get(Name::new("files").unwrap()).unwrap())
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

    /// What helps to understand a failure.
    pub fn report(&self) -> String {
        rules::report(&self.computer)
    }
}
