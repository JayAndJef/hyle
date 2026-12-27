//! A computer on paper. It has the root program, the real file server, disks, and USB
//! controllers with sticks. `stick-disk` decides as `docs/spec/stick-disk.md` says, unless a test
//! wants something else.
//!
//! As in Hyle, a new program does nothing before `init` waits. Each time `init` waits or asks
//! `pci` or `files` for something, a [moment](Notes::moments) passes. A test can let any
//! program end at any of them, or at a certain time.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::sync::Mutex;

use archive::Archive;
use files::FileServer;
use init::{Init, System};
use protocol::programs::{self, Colour, PciArea, ProgramState, Screen};
use protocol::start_page::StartPage;
use protocol::{
    Argument, Error, Name, ProgramNumber, TypedRequest, clock, disk, keyboard, log, pci, screen,
    stick, terminal, usb_devices,
};
use runtime::either::Either;
use runtime::files::Files;
use runtime::links::Links;
use runtime::server::{Call, Context, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network, Node, Reachable, StandIn};
use runtime::start::PANICKED;

use crate::history::{self, History};
use crate::rules;

const PAGE: usize = 4096;
/// The number of `init`.
const INIT: u64 = 1;
/// The number that these tests use to look at the programs.
const VISITOR: u64 = 2;
/// How many Pages `init` has.
const LIMIT: u64 = 60_000;
/// The class of a USB controller with xHCI.
pub const XHCI: u32 = 0x0c_0330;
/// The number of the boot disk, and what stands for it on the start page. The first half is the
/// example in `process-server.md`.
pub const BOOT_DISK: [u64; 2] = [0x4000_0000_5d1c_0a2e, 0x80];
pub const BOOT_WORD: &str = "boot-disk=5d1c0a2e-0000-4000-8000-000000000000";
pub const PARTITION: &str = "1b4e28ba-2fa1-41d2-883f-0016d3cca427";
pub const PARTITION_WORD: &str = "partition=1b4e28ba-2fa1-41d2-883f-0016d3cca427";
/// `stick-disk.md`: "20 seconds after its start".
const GIVES_UP: u64 = 20_000;
/// The same page: "For each stick it has 5 seconds."
const PER_STICK: u64 = 5_000;

/// What the driver of a disk, or any driver with `reset=yes`, does after `after` ms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Act {
    pub after: u64,
    /// Whether it offers its service then.
    pub serves: bool,
    /// With which code it ends then. Without this, it goes on for ever.
    pub ends: Option<u64>,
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
        ends: Some(code),
    }
}

pub const CRASHES: Act = exits(PANICKED);

impl Act {
    pub const fn late(self, after: u64) -> Self {
        Self { after, ..self }
    }
}

/// A virtio or an NVMe disk.
#[derive(Clone, Debug)]
pub struct Disk {
    pub is_virtio: bool,
    pub look: Act,
    pub serve: Act,
    pub reset: Act,
}

impl Disk {
    /// The disk with the partition that is meant.
    pub const fn right() -> Self {
        Self {
            is_virtio: false,
            look: exits(0),
            serve: SERVES,
            reset: exits(0),
        }
    }

    /// The disk of another system.
    pub const fn other() -> Self {
        Self::right().look(exits(2)).serve(exits(2))
    }

    pub const fn virtio() -> Self {
        Self {
            is_virtio: true,
            ..Self::right()
        }
    }

    pub const fn look(self, look: Act) -> Self {
        Self { look, ..self }
    }

    pub const fn serve(self, serve: Act) -> Self {
        Self { serve, ..self }
    }

    pub const fn reset(self, reset: Act) -> Self {
        Self { reset, ..self }
    }
}

/// What `stick-disk` finds out about a stick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Holds {
    /// The partition that is meant.
    Home,
    /// It "does not fit".
    Other,
    /// Nobody can read it.
    Unknown,
}

/// A stick that is there at the start.
#[derive(Clone, Copy, Debug)]
pub struct Stick {
    pub holds: Holds,
    /// How long after its start the driver offers it.
    pub arrives: u64,
    /// How long `stick-disk` needs for it.
    pub takes: u64,
}

pub const fn stick(holds: Holds) -> Stick {
    Stick {
        holds,
        arrives: 300,
        takes: 50,
    }
}

/// A USB controller, and what its first driver does. All later ones work, and offer everything
/// to `stick`.
#[derive(Clone, Debug)]
pub struct Controller {
    pub sticks: Vec<Stick>,
    /// How long after its start the driver says that it has looked.
    pub looked: Option<u64>,
    /// How long after its start it ends, and with which code.
    pub ends: Option<(u64, u64)>,
    pub reset: Act,
}

impl Controller {
    /// A driver that works, with these sticks. It has looked after a second.
    pub fn new(sticks: &[Holds]) -> Self {
        Self {
            sticks: sticks.iter().copied().map(stick).collect(),
            looked: Some(1_000),
            ends: None,
            reset: exits(0),
        }
    }

    pub fn empty() -> Self {
        Self::new(&[])
    }

    pub fn home() -> Self {
        Self::new(&[Holds::Home])
    }

    pub fn looked(self, looked: Option<u64>) -> Self {
        Self { looked, ..self }
    }

    pub fn ends(self, after: u64, code: u64) -> Self {
        Self {
            ends: Some((after, code)),
            ..self
        }
    }
}

/// When `stick-disk` offers `disk`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decides {
    /// As its page says.
    ByThePage,
    /// Never, and it does not end either.
    Never,
    /// So long after its start, whatever the sticks hold.
    At(u64),
}

/// What `stick-disk` does. The times count from its start.
#[derive(Clone, Copy, Debug)]
pub struct StickDisk {
    /// When it offers `usb-disks`.
    pub offers: Option<u64>,
    pub decides: Decides,
    /// When it ends, and with which code, whatever it is doing.
    pub ends: Option<(u64, u64)>,
}

impl StickDisk {
    pub const GOOD: Self = Self {
        offers: Some(0),
        decides: Decides::ByThePage,
        ends: None,
    };

    pub const fn offers(self, offers: Option<u64>) -> Self {
        Self { offers, ..self }
    }

    pub const fn decides(self, decides: Decides) -> Self {
        Self { decides, ..self }
    }

    pub const fn ends(self, after: u64, code: u64) -> Self {
        Self {
            ends: Some((after, code)),
            ..self
        }
    }
}

/// What a new file server does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilesAct {
    Works,
    /// It crashes before it offers its service.
    Crashes,
    /// This program ends with this code while `files` looks for its file system.
    Ends(&'static str, u64),
}

/// What `system.conf` says about the partition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Conf {
    /// Nothing. There need not be such a file.
    Silent,
    /// It names [`PARTITION`].
    Names,
    /// There is a mistake in `disk.partition`.
    Mistake(&'static str),
    /// The file cannot be read as a whole.
    Unreadable,
}

/// When something happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Moment(usize),
    /// So many ms after the start of the computer.
    Time(u64),
}

/// A program that ends.
#[derive(Clone, Copy, Debug)]
pub struct Fault {
    pub when: When,
    pub who: &'static str,
    pub code: u64,
}

/// What a computer is like.
#[derive(Clone, Debug)]
pub struct Setup {
    pub disks: Vec<Disk>,
    pub controllers: Vec<Controller>,
    pub stick_disk: StickDisk,
    /// What the bootloader says.
    pub boot_disk: [u64; 2],
    pub conf: Conf,
    /// Other lines of `system.conf`.
    pub lines: String,
    /// How many interrupts `usb.interrupts` has there.
    pub interrupts: usize,
    /// Whether an IOMMU limits the devices.
    pub is_limited: bool,
    pub has_area: bool,
    pub has_screen: bool,
    /// The programs that the archive does not have.
    pub missing: Vec<&'static str>,
    /// Those that are no programs, so nobody can start them.
    pub broken: Vec<&'static str>,
    /// What the first file servers do. All further ones work.
    pub files: Vec<FilesAct>,
    pub faults: Vec<Fault>,
    /// The devices that `pci` hands over to nobody.
    pub not_handed_over: BTreeSet<pci::Place>,
    /// How long each `hand_over` takes.
    pub hand_over_takes: u64,
    /// The request of `init` with this number that the root program refuses, counted from 0.
    pub refused: Option<usize>,
    /// Devices of other kinds.
    pub others: Vec<pci::Device>,
}

impl Setup {
    /// A computer that has started from a stick, or at least not from a disk that it has.
    pub fn new(controllers: &[Controller]) -> Self {
        Self {
            disks: Vec::new(),
            controllers: controllers.to_vec(),
            stick_disk: StickDisk::GOOD,
            boot_disk: BOOT_DISK,
            conf: Conf::Silent,
            lines: String::new(),
            interrupts: 8,
            is_limited: false,
            has_area: true,
            has_screen: true,
            missing: Vec::new(),
            broken: Vec::new(),
            files: Vec::new(),
            faults: Vec::new(),
            not_handed_over: BTreeSet::new(),
            hand_over_takes: 0,
            refused: None,
            others: Vec::new(),
        }
    }

    /// One controller with the right stick.
    pub fn home() -> Self {
        Self::new(&[Controller::home()])
    }

    pub fn disks(mut self, disks: &[Disk]) -> Self {
        self.disks = disks.to_vec();
        self
    }

    pub fn conf(mut self, conf: Conf) -> Self {
        self.conf = conf;
        self
    }

    pub fn line(mut self, line: &str) -> Self {
        self.lines = self.lines + line + "\n";
        self
    }

    /// `usb.interrupts` has so many numbers, or is `none`.
    pub fn interrupts(self, count: usize) -> Self {
        let line = match count {
            0 => "usb.interrupts = none".to_owned(),
            _ => format!("usb.interrupts = 129-{}", 128 + count),
        };
        Self {
            interrupts: count,
            ..self.line(&line)
        }
    }

    pub fn stick_disk(mut self, act: StickDisk) -> Self {
        self.stick_disk = act;
        self
    }

    pub fn files(mut self, acts: &[FilesAct]) -> Self {
        self.files = acts.to_vec();
        self
    }

    pub fn fault(mut self, when: When, who: &'static str, code: u64) -> Self {
        self.faults.push(Fault { when, who, code });
        self
    }

    /// How many controllers `init` uses.
    pub fn used(&self) -> usize {
        // "If the file is too long or not UTF-8, all of it is ignored", also its interrupts.
        let interrupts = match self.conf {
            Conf::Unreadable => 8,
            _ => self.interrupts,
        };
        if self.has_area && self.has_screen && !self.missing.contains(&"usb") {
            self.controllers.len().min(interrupts)
        } else {
            0
        }
    }

    pub fn start(self) -> Started {
        Started::new(self)
    }

    fn system_conf(&self) -> Option<Vec<u8>> {
        let mut text = self.lines.clone();
        match &self.conf {
            Conf::Silent if text.is_empty() => return None,
            Conf::Silent => {}
            Conf::Names => text = text + "disk.partition = " + PARTITION + "\n",
            Conf::Mistake(line) => text = text + line + "\n",
            Conf::Unreadable => {
                let mut bytes = text.into_bytes();
                bytes.extend([0xff, b'\n']);
                return Some(bytes);
            }
        }
        Some(text.into_bytes())
    }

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
            devices.push(pci::Device {
                place: disk_place(number),
                maker,
                model,
                class,
            });
        }
        let controllers = 1..=self.controllers.len();
        devices.extend(controllers.map(|number| pci::Device {
            place: usb_place(number),
            maker: 0x1b21,
            model: 0x2142,
            class: XHCI,
        }));
        devices.sort_by_key(|device| device.place);
        devices
    }
}

/// Where the disk with this number is, counted from 1.
pub fn disk_place(number: usize) -> pci::Place {
    pci::Place(u16::try_from(0x1000 + number * 0x100).unwrap())
}

/// Where the controller with this number is, counted from 1. The numbers have the order of the
/// places. Some come before the disks, and some after them.
pub const fn usb_place(number: usize) -> pci::Place {
    const PLACES: [u16; 10] = [
        0x00a0, 0x00a3, 0x1180, 0x3c00, 0x3c08, 0x7f07, 0x8000, 0xff00, 0xfff8, 0xffff,
    ];
    pci::Place(PLACES[number - 1])
}

/// What is at a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    Disk(usize),
    Controller(usize),
}

/// The other way round.
pub fn at(place: pci::Place) -> At {
    match (1..=10).find(|number| usb_place(*number) == place) {
        Some(number) => At::Controller(number),
        None => At::Disk(usize::from((place.0 - 0x1000) / 0x100)),
    }
}

/// The areas with registers of a device, by their numbers. A controller has two.
fn areas(place: pci::Place) -> [Option<(u64, u64)>; 6] {
    let first = 0xe000_0000 + u64::from(place.0) * 0x2_0000;
    let second = matches!(at(place), At::Controller(_)).then_some((first + 0x1_0000, 0x1000));
    [Some((first, 0x1_0000)), None, second, None, None, None]
}

/// What happens, apart from the requests to the root program.
#[derive(Clone, Debug)]
pub enum Event {
    PciRuns,
    HandOver(pci::Place, ProgramNumber),
    TakeBack(pci::Place),
    /// `init` has asked `files` for something.
    FilesAsked,
    Log(String),
    Time(u64),
}

/// What `stick-disk` knows.
struct Knowledge {
    program: ProgramNumber,
    act: StickDisk,
    drivers: usize,
    has_offered: bool,
    is_over: bool,
    /// The drivers, and whether each one has said that it has looked.
    clients: BTreeMap<ProgramNumber, bool>,
    gone: BTreeSet<ProgramNumber>,
    queue: VecDeque<(ProgramNumber, Stick)>,
    results: Vec<(ProgramNumber, Holds)>,
}

/// What the servers on paper have heard.
pub struct Notes {
    pub setup: Setup,
    /// What has happened, each time with how many requests the root program had got by then.
    pub events: Vec<(usize, Event)>,
    /// How many moments have passed.
    pub moments: usize,
    /// How many faults have hit a program that ran.
    pub hits: usize,
    /// What the servers on paper have refused, or had to accept although it is wrong.
    pub problems: Vec<String>,
    /// Who has which device.
    owners: BTreeMap<pci::Place, ProgramNumber>,
    /// The controllers that have had a driver.
    driven: BTreeSet<usize>,
    /// The file servers that come next.
    files: VecDeque<FilesAct>,
    stick_disk: Option<Knowledge>,
    /// What programs do later.
    timers: Vec<(u64, ProgramNumber, Timer)>,
    /// Who has ended by itself.
    dead: BTreeSet<ProgramNumber>,
    /// Whether somebody has ended since `init` has begun its last step.
    has_signal: bool,
}

#[derive(Clone, Copy, Debug)]
enum Timer {
    Act(Act),
    End(u64),
    OfferUsbDisks,
    OfferDisk,
    GiveUp,
    Arrive(Stick),
    Looked,
    Result,
}

type FilesServer = FileServer<NoClock, Node<'static, 'static>>;

/// A clock that stands still.
pub struct NoClock;

impl files::Clock for NoClock {
    fn seconds(&mut self) -> u64 {
        0
    }
}

/// The programs that run, by name.
pub type Running = Rc<BTreeMap<String, ProgramNumber>>;

/// With what each program was created.
#[derive(Clone, Copy, Debug)]
pub struct Created {
    pub limit: u64,
    pub priority: u64,
}

#[derive(Default)]
struct Creations {
    seen: usize,
    pending: Option<Created>,
    all: BTreeMap<u64, Created>,
    /// How many requests [`Computer::remember`] has seen.
    read: usize,
    words: BTreeMap<ProgramNumber, Vec<String>>,
}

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
    creations: Rc<RefCell<Creations>>,
    /// The links of the shells to `files`.
    shells: Rc<RefCell<BTreeMap<ProgramNumber, Links<Node<'static, 'static>>>>>,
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
server!(DevicesOnPaper, usb_devices,);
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
                self.0.note(Event::Log(text.as_str().to_owned()));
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
        let devices = self.0.notes.borrow().setup.devices();
        let check = |place| {
            let is_there = devices.iter().any(|device| device.place == place);
            is_there.then_some(()).ok_or(Error::NotFound)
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
                self.hand_over(place, program)?;
                pci::Answer::HandOver
            }
            pci::Request::TakeBack { place } => {
                check(place)?;
                let owner = self.0.notes.borrow_mut().owners.remove(&place);
                if owner.is_some_and(|owner| self.0.runs(owner)) {
                    self.0
                        .problem("`take_back` for a device whose driver still runs");
                }
                self.0.note(Event::TakeBack(place));
                pci::Answer::TakeBack
            }
            _ => return Err(Error::InvalidArgument(Argument::Word1)),
        };
        Ok(Outcome::Answer(answer))
    }
}

impl PciOnPaper {
    fn hand_over(&self, place: pci::Place, program: ProgramNumber) -> Result<(), Error> {
        let takes = self.0.notes.borrow().setup.hand_over_takes;
        if takes > 0 {
            self.0.time.set(self.0.time.get() + takes);
            self.0.note(Event::Time(self.0.time.get()));
        }
        if !self.0.root.server().has_device(program) {
            self.0
                .problem("`pci` gets a driver that is none for the root program");
        }
        let mut notes = self.0.notes.borrow_mut();
        if notes.setup.not_handed_over.contains(&place) {
            return Err(Error::LimitReached);
        }
        let has_one = notes.owners.values().any(|owner| *owner == program);
        if has_one || notes.owners.contains_key(&place) {
            drop(notes);
            self.0.problem("two programs with the same device");
            return Err(Error::AlreadyExists);
        }
        notes.owners.insert(place, program);
        drop(notes);
        self.0.note(Event::HandOver(place, program));
        Ok(())
    }
}

/// The real file server.
struct FilesOnPaper {
    /// It is there until the test ends.
    server: Option<FilesServer>,
    computer: Computer,
    number: ProgramNumber,
}

impl Server for FilesOnPaper {
    type Request = <FilesServer as Server>::Request;

    fn request(
        &mut self,
        request: Self::Request,
        call: &mut Call<'_, Self::Request>,
    ) -> Result<Outcome<<Self::Request as TypedRequest>::Answer>, Error> {
        if call.client() == ProgramNumber::INIT {
            self.computer.note(Event::FilesAsked);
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

impl Computer {
    fn new(setup: Setup) -> Self {
        let root: &'static StandIn<RootStandIn> = Box::leak(Box::new(StandIn::root()));
        root.client(INIT).ask(programs::Request::Describe).unwrap();
        let mut server = root.server();
        server.set_screen(setup.has_screen.then(screen_on_paper));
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
            events: Vec::new(),
            moments: 0,
            hits: 0,
            problems: Vec::new(),
            owners: BTreeMap::new(),
            driven: BTreeSet::new(),
            stick_disk: None,
            timers: Vec::new(),
            dead: BTreeSet::new(),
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
            creations: Rc::default(),
            shells: Rc::default(),
        }
    }

    pub fn now(&self) -> u64 {
        self.time.get()
    }

    fn note(&self, event: Event) {
        let count = self.root.server().requests().len();
        self.notes.borrow_mut().events.push((count, event));
    }

    pub fn problem(&self, text: impl Into<String>) {
        let text = format!("at {} ms: {}", self.now(), text.into());
        self.notes.borrow_mut().problems.push(text);
    }

    fn is_dead(&self, program: ProgramNumber) -> bool {
        self.notes.borrow().dead.contains(&program)
    }

    fn runs(&self, program: ProgramNumber) -> bool {
        !self.is_dead(program) && self.running().values().any(|other| *other == program)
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
        let number = self.running().get(who).copied();
        let Some(number) = number.filter(|number| !self.is_dead(*number)) else {
            return false;
        };
        self.notes.borrow_mut().hits += 1;
        self.end(number, code);
        true
    }

    /// Lets those programs end whose moment has come.
    fn moment(&self) {
        self.remember();
        let mut notes = self.notes.borrow_mut();
        let moment = notes.moments;
        notes.moments += 1;
        let now = self.now();
        let is_due = |fault: &Fault| match fault.when {
            When::Moment(other) => other == moment,
            When::Time(time) => time <= now,
        };
        let faults = std::mem::take(&mut notes.setup.faults);
        let (due, rest): (Vec<_>, Vec<_>) = faults.into_iter().partition(is_due);
        notes.setup.faults = rest;
        drop(notes);
        for fault in due {
            self.end_name(fault.who, fault.code);
        }
    }

    /// The programs that run, without `init`.
    ///
    /// The root program notes all requests, and `init` can wait for long in steps of 10 ms. So
    /// this looks again only if something else than a question has come.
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
            // The clients of these tests have no name.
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

    /// The place of the request in the list of the root program that it has refused.
    pub fn refused(&self) -> Option<usize> {
        // The first request comes from the computer itself.
        let count = self.notes.borrow().setup.refused? + 1;
        let root = self.root.server();
        let own = root.requests().iter().enumerate();
        let mut own = own.filter(|(_, (client, _))| *client == ProgramNumber::INIT);
        own.nth(count).map(|(index, _)| index)
    }

    /// Keeps the words of every program that has begun, because the root program forgets them when
    /// it ends. Without settings, a program can have no start page.
    fn remember(&self) {
        let mut creations = self.creations.borrow_mut();
        let root = self.root.server();
        for (client, request) in root.requests().iter().skip(creations.read) {
            let Either::Second(programs::Request::Begin {
                program, argument, ..
            }) = request
            else {
                continue;
            };
            let number = ProgramNumber::new(*program).unwrap();
            if *client != ProgramNumber::INIT {
                continue;
            }
            let words = root.page(number, *argument).map(|(bytes, _)| {
                let size = StartPage::used_size(bytes.first_chunk().unwrap()).unwrap();
                let page = StartPage::read(&bytes[..size]).unwrap();
                page.words().map(str::to_owned).collect()
            });
            creations.words.insert(number, words.unwrap_or_default());
        }
        creations.read = root.requests().len();
    }

    /// The words on the start page of a program.
    pub fn words(&self, program: ProgramNumber) -> Vec<String> {
        self.remember();
        self.creations.borrow().words[&program].clone()
    }

    /// With what a program was created. The answers of the root program are not in its list, so
    /// this looks for the next request that names a new program.
    pub fn created(&self, program: ProgramNumber) -> Created {
        let mut creations = self.creations.borrow_mut();
        let root = self.root.server();
        for (client, request) in root.requests().iter().skip(creations.seen) {
            if *client != ProgramNumber::INIT {
                continue;
            }
            use programs::Request;
            let named = match request {
                Either::Second(Request::Create {
                    limit, priority, ..
                }) => {
                    creations.pending = Some(Created {
                        limit: limit.get(),
                        priority: priority.get(),
                    });
                    continue;
                }
                Either::Second(
                    Request::Fill { program, .. }
                    | Request::SetName { program, .. }
                    | Request::GiveShare { program, .. }
                    | Request::GiveDevice { program, .. }
                    | Request::Begin { program, .. },
                ) => *program,
                Either::Second(Request::Allow {
                    program: Some(program),
                    ..
                }) => program.get(),
                _ => continue,
            };
            if !creations.all.contains_key(&named)
                && let Some(created) = creations.pending.take()
            {
                creations.all.insert(named, created);
            }
        }
        creations.seen = root.requests().len();
        creations.all[&program.get()]
    }

    fn offer(&self, number: ProgramNumber, service: &str, server: &'static dyn Reachable) {
        let service = Name::new(service).unwrap();
        self.network.add(number.get(), service, server).unwrap();
    }

    fn add<S: Server + 'static>(&self, number: ProgramNumber, service: &str, server: S) {
        let server = Mortal(server, number, self.clone());
        let server = Box::leak(Box::new(StandIn::<_, 8>::new(server)));
        self.offer(number, service, server);
    }

    /// Lets a program run for the first time.
    fn wake(&self, name: &str, number: ProgramNumber) {
        let words = self.words(number);
        let problems = rules::rights(&self.root.server(), name, number, &words);
        for problem in problems {
            self.problem(format!("{name}: {problem}"));
        }
        match name {
            "log" => self.add(number, name, LogOnPaper(self.clone())),
            "clock" => self.add(number, name, ClockOnPaper),
            "keyboard" => self.add(number, name, KeyboardOnPaper),
            "screen" => self.add(number, name, ScreenOnPaper),
            "stick" => {
                // One program with two services.
                self.add(number, name, StickOnPaper);
                self.add(number, usb_devices::SERVICE, DevicesOnPaper);
            }
            "pci" => {
                self.notes.borrow_mut().owners.clear();
                self.note(Event::PciRuns);
                self.add(number, name, PciOnPaper(self.clone(), number));
            }
            "disk" | "nvme" => self.wake_driver(number, &words),
            "stick-disk" => self.wake_stick_disk(number, &words),
            "files" => self.wake_files(number),
            _ if name.starts_with("usb/") => self.wake_driver(number, &words),
            _ if name.starts_with("terminal/") => self.add(number, name, TerminalOnPaper),
            _ => {}
        }
    }

    /// The driver of a disk or of a USB controller.
    fn wake_driver(&self, program: ProgramNumber, words: &[String]) {
        let has = |word: &str| words.iter().any(|other| other == word);
        let mut notes = self.notes.borrow_mut();
        let owner = notes.owners.iter().find(|(_, owner)| **owner == program);
        // A driver without a device cannot do anything. If `pci` has ended meanwhile, `init`
        // stops it soon.
        let Some((&place, _)) = owner else {
            return;
        };
        let number = match at(place) {
            At::Controller(number) => number,
            At::Disk(number) => {
                let disk = &notes.setup.disks[number - 1];
                let act = if has("reset=yes") {
                    disk.reset
                } else if has("look=yes") && !disk.is_virtio {
                    disk.look
                } else {
                    disk.serve
                };
                drop(notes);
                return self.later(act.after, program, Timer::Act(act));
            }
        };
        let controller = notes.setup.controllers[number - 1].clone();
        if has("reset=yes") {
            drop(notes);
            let act = controller.reset;
            return self.later(act.after, program, Timer::Act(act));
        }
        let is_first = notes.driven.insert(number);
        drop(notes);
        if has("disks=yes") {
            self.meet(program);
        }
        if !is_first {
            return;
        }
        for stick in controller.sticks {
            self.later(stick.arrives, program, Timer::Arrive(stick));
        }
        if let Some(after) = controller.looked {
            self.later(after, program, Timer::Looked);
        }
        if let Some((after, code)) = controller.ends {
            self.later(after, program, Timer::End(code));
        }
    }

    /// A driver for USB connects to `usb-disks`. "`init` starts `stick-disk` before `usb`, so it
    /// cannot be late."
    fn meet(&self, driver: ProgramNumber) {
        let knowledge = self.notes.borrow_mut().stick_disk.take();
        let Some(mut knowledge) = knowledge else {
            return self.problem("`disks=yes` without `stick-disk`");
        };
        // If `stick-disk` has ended, the driver goes on without it.
        if self.runs(knowledge.program) {
            if knowledge.has_offered {
                knowledge.clients.insert(driver, false);
            } else {
                self.problem("a driver looks for `usb-disks` before it is there");
            }
        }
        self.notes.borrow_mut().stick_disk = Some(knowledge);
    }

    fn wake_stick_disk(&self, program: ProgramNumber, words: &[String]) {
        let drivers = words.iter().find_map(|word| word.strip_prefix("drivers="));
        let act = self.notes.borrow().setup.stick_disk;
        self.notes.borrow_mut().stick_disk = Some(Knowledge {
            program,
            act,
            drivers: drivers.and_then(|count| count.parse().ok()).unwrap_or(0),
            has_offered: false,
            is_over: false,
            clients: BTreeMap::new(),
            gone: BTreeSet::new(),
            queue: VecDeque::new(),
            results: Vec::new(),
        });
        if let Some((after, code)) = act.ends {
            self.later(after, program, Timer::End(code));
        }
        if let Some(after) = act.offers {
            self.later(after, program, Timer::OfferUsbDisks);
        }
        match act.decides {
            Decides::ByThePage => self.later(GIVES_UP, program, Timer::GiveUp),
            Decides::At(after) => self.later(after, program, Timer::OfferDisk),
            Decides::Never => {}
        }
    }

    /// Does something, now or so many ms later.
    fn later(&self, after: u64, program: ProgramNumber, timer: Timer) {
        if after > 0 {
            let time = self.now() + after;
            self.notes.borrow_mut().timers.push((time, program, timer));
        } else {
            self.go_off(program, timer);
        }
    }

    fn go_off(&self, program: ProgramNumber, timer: Timer) {
        if self.is_dead(program) {
            return;
        }
        match timer {
            Timer::Act(act) => {
                if act.serves {
                    self.add(program, disk::SERVICE, DiskOnPaper);
                }
                if let Some(code) = act.ends {
                    self.end(program, code);
                }
            }
            Timer::End(code) => self.end(program, code),
            Timer::OfferUsbDisks => {
                self.know(|knowledge| knowledge.has_offered = true);
                self.add(program, usb_devices::DISKS_SERVICE, DevicesOnPaper);
            }
            Timer::OfferDisk => {
                self.know(|knowledge| knowledge.is_over = true);
                self.add(program, disk::SERVICE, DiskOnPaper);
            }
            // "20 seconds after its start, a driver has not said that it has looked, or a stick
            // has no result".
            Timer::GiveUp => self.decide_against(program),
            Timer::Arrive(stick) => {
                let is_first = self.know(|knowledge| {
                    // It has no such client, or answers 0 after the decision.
                    if !knowledge.clients.contains_key(&program) || knowledge.is_over {
                        return false;
                    }
                    knowledge.queue.push_back((program, stick));
                    knowledge.queue.len() == 1
                });
                if is_first == Some(true) {
                    self.look_at_the_next();
                }
            }
            Timer::Looked => {
                self.know(|knowledge| {
                    if let Some(has_looked) = knowledge.clients.get_mut(&program) {
                        *has_looked = true;
                    }
                });
                self.decide();
            }
            Timer::Result => {
                self.know(|knowledge| {
                    let (driver, stick) = knowledge.queue.pop_front().unwrap();
                    let is_readable = stick.takes < PER_STICK && !knowledge.gone.contains(&driver);
                    let holds = if is_readable {
                        stick.holds
                    } else {
                        Holds::Unknown
                    };
                    knowledge.results.push((driver, holds));
                });
                self.look_at_the_next();
                self.decide();
            }
        }
    }

    /// Does something with what `stick-disk` knows, if it has ever run.
    fn know<T>(&self, change: impl FnOnce(&mut Knowledge) -> T) -> Option<T> {
        self.notes.borrow_mut().stick_disk.as_mut().map(change)
    }

    /// "It looks at each stick that arrives, one after another."
    fn look_at_the_next(&self) {
        let next = self.know(|knowledge| {
            let (_, stick) = knowledge.queue.front()?;
            Some((stick.takes.min(PER_STICK), knowledge.program))
        });
        if let Some((takes, program)) = next.flatten() {
            self.later(takes, program, Timer::Result);
        }
    }

    /// "It decides as soon as every driver has said that it has looked, and every stick has its
    /// result."
    fn decide(&self) {
        let decision = self.know(|knowledge| {
            let has_all = knowledge.clients.len() == knowledge.drivers
                && knowledge.clients.values().all(|has_looked| *has_looked)
                && knowledge.queue.is_empty();
            let is_mine = knowledge.act.decides == Decides::ByThePage;
            if !has_all || knowledge.is_over || !is_mine {
                return None;
            }
            let count = |wanted| {
                let results = knowledge.results.iter();
                results.filter(|(_, holds)| *holds == wanted).count()
            };
            let fits = count(Holds::Home) == 1 && count(Holds::Unknown) == 0;
            Some((knowledge.program, fits))
        });
        match decision.flatten() {
            Some((program, true)) => self.go_off(program, Timer::OfferDisk),
            Some((program, false)) => self.decide_against(program),
            None => {}
        }
    }

    fn decide_against(&self, program: ProgramNumber) {
        let was_over = self.know(|knowledge| std::mem::replace(&mut knowledge.is_over, true));
        if was_over == Some(false) {
            self.end(program, 2);
        }
    }

    /// Lets `stick-disk` notice that a driver has ended.
    fn notice_drivers(&self) {
        let clients = self.know(|knowledge| match knowledge.act.decides {
            Decides::ByThePage => knowledge.clients.clone(),
            _ => BTreeMap::new(),
        });
        for (driver, has_looked) in clients.unwrap_or_default() {
            if self.runs(driver) {
                continue;
            }
            let is_new = self.know(|knowledge| {
                let is_new = knowledge.gone.insert(driver);
                // "Keeps its result if that is 'does not fit'. Otherwise it counts as unknown."
                for (other, holds) in &mut knowledge.results {
                    if *other == driver && *holds == Holds::Home && !knowledge.is_over {
                        *holds = Holds::Unknown;
                    }
                }
                (is_new, knowledge.program)
            });
            // "A driver ends without having said that it has looked: the same, at once."
            if let Some((true, program)) = is_new
                && !has_looked
                && self.runs(program)
            {
                self.decide_against(program);
            }
        }
    }

    fn wake_files(&self, number: ProgramNumber) {
        let act = self.notes.borrow_mut().files.pop_front();
        match act.unwrap_or(FilesAct::Works) {
            FilesAct::Crashes => return self.end(number, PANICKED),
            FilesAct::Ends(who, code) => {
                self.end_name(who, code);
            }
            FilesAct::Works => {}
        }
        let root = self.network.root(number.get());
        let server = FileServer::new(root, self.root.notification(), NoClock, 1_000).unwrap();
        let server = FilesOnPaper {
            server: Some(server),
            computer: self.clone(),
            number,
        };
        let server: &'static _ = Box::leak(Box::new(StandIn::<_, 8>::new(server)));
        self.file_servers.borrow_mut().push(server);
        self.offer(number, "files", server);
    }

    /// Lets the timers go off that are due, one after another, and forgets those of programs
    /// that are gone.
    fn run_timers(&self) {
        loop {
            let now = self.now();
            let mut notes = self.notes.borrow_mut();
            let timers = notes.timers.iter().enumerate();
            let first = timers.min_by_key(|(_, (time, ..))| *time);
            let Some((index, _)) = first.filter(|(_, (time, ..))| *time <= now) else {
                return;
            };
            let (_, program, timer) = notes.timers.remove(index);
            drop(notes);
            if self.runs(program) {
                self.go_off(program, timer);
            }
        }
    }

    /// What a shell sees: its current folder, and what is in `/`.
    fn view(&self, shell: ProgramNumber) -> (String, Vec<String>) {
        let mut shells = self.shells.borrow_mut();
        // A program has one buffer at each server, so it keeps its link.
        let links = shells
            .entry(shell)
            .or_insert_with(|| Links::new(self.network.root(shell.get())));
        let files = Files::new(links.get(Name::new("files").unwrap()).unwrap());
        let folder = files.folder().unwrap();
        let names = files.list("/").unwrap();
        (folder, names.into_iter().map(|entry| entry.name).collect())
    }
}

impl System for Computer {
    fn milliseconds(&mut self) -> u64 {
        self.time.get()
    }

    fn settle(&mut self, priority: u64) {
        self.moment();
        self.notice_drivers();
        self.run_timers();
        let running = self.running();
        let awake = self.awake.borrow().clone();
        let is_there = |number: &ProgramNumber| running.values().any(|other| other == number);
        for number in awake.iter().filter(|number| !is_there(number)) {
            self.network.end(number.get());
        }
        self.awake.borrow_mut().retain(is_there);
        // Those with the highest priority first.
        let mut new: Vec<_> = running
            .iter()
            .filter(|(_, number)| !awake.contains(number))
            .map(|(name, number)| (self.created(*number).priority, name, *number))
            .collect();
        new.sort_by_key(|(priority, ..)| std::cmp::Reverse(*priority));
        for (own, name, number) in new {
            // Somebody who has only now begun can have ended this one.
            if own >= priority && !self.is_dead(number) {
                self.awake.borrow_mut().insert(number);
                self.wake(name, number);
            }
        }
    }

    fn pause(&mut self, milliseconds: u64, priority: u64) {
        self.time.set(self.time.get() + milliseconds);
        self.note(Event::Time(self.time.get()));
        self.settle(priority);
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
        "nvme",
        "stick-disk",
        "stick",
        "usb",
        "files",
        "pipes",
        "power",
        "keyboard",
        "screen",
        "terminal",
        "shell",
    ];
    let conf = setup.system_conf();
    let mut files: Vec<(&str, &[u8])> = Vec::new();
    for name in names {
        let is_broken = setup.broken.contains(&name);
        let bytes: &[u8] = if is_broken { b"no program" } else { &program };
        if !setup.missing.contains(&name) {
            files.push((name, bytes));
        }
    }
    files.push(("bin/ls", b"list"));
    files.push(("bin/cat", b"concatenate"));
    files.extend(conf.as_deref().map(|bytes| ("system.conf", bytes)));
    let size = archive::size(&files).unwrap();
    let room = Box::leak(vec![0; size + PAGE].into_boxed_slice());
    let start = room.as_ptr().align_offset(PAGE);
    let room = &mut room[start..start + size];
    archive::write(&files, room).unwrap();
    room
}

/// The archive of a computer. Many have the same one, and each stays in memory until the tests end.
fn archive(setup: &Setup) -> Archive<'static> {
    type Key = (Option<Vec<u8>>, Vec<&'static str>, Vec<&'static str>);
    static ARCHIVES: Mutex<BTreeMap<Key, &'static [u8]>> = Mutex::new(BTreeMap::new());
    let key = (
        setup.system_conf(),
        setup.missing.clone(),
        setup.broken.clone(),
    );
    let mut archives = ARCHIVES.lock().unwrap();
    let bytes = archives.entry(key).or_insert_with(|| build_archive(setup));
    Archive::new(bytes).unwrap()
}

/// `init` in a computer. Whenever it has nothing to do, the [rules](rules::check) are checked.
pub struct Started {
    pub computer: Computer,
    /// The setup as it was, with all faults.
    pub setup: Setup,
    init: Init<'static, Computer, Node<'static, 'static>>,
}

/// The computer itself stays, because its parts refer to each other. But what takes most of the
/// memory goes: the files of all programs, the list of requests, and the file servers.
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
        let computer = Computer::new(setup.clone());
        let archive = archive(&setup);
        let root = computer.network.root(INIT);
        let notification = computer.root.notification();
        let init = Init::new(root, notification, computer.clone(), archive).unwrap();
        let mut started = Self {
            computer,
            setup,
            init,
        };
        started.go_on();
        started
    }

    /// Lets `init` do everything that there is to do, and checks the rules.
    pub fn go_on(&mut self) {
        self.step();
        rules::check(self);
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

    /// Lets time pass in small steps, so that `init` hears at once of everything that happens
    /// meanwhile.
    pub fn wait(&mut self, milliseconds: u64) {
        for _ in 0..milliseconds.div_ceil(500) {
            self.computer.pause(500, 1);
            if self.computer.notes.borrow().has_signal {
                self.step();
            }
        }
        self.go_on();
    }

    /// Ends one program, a minute after everything else. So these ends are never too many.
    pub fn end(&mut self, who: &str, code: u64) {
        self.wait(61_000);
        self.end_now(&[(who, code)]);
    }

    /// Ends several programs at once.
    pub fn end_now(&mut self, programs: &[(&str, u64)]) {
        for (who, code) in programs {
            let runs = self.computer.end_name(who, *code);
            assert!(runs, "{who} does not run\n{}", self.report());
        }
        self.go_on();
    }

    /// Forgets the faults that have not happened.
    pub fn forget_plans(&mut self) {
        let mut notes = self.computer.notes.borrow_mut();
        notes.setup.faults.clear();
        notes.files.clear();
    }

    pub fn runs(&self, name: &str) -> bool {
        self.computer.running().contains_key(name)
    }

    pub fn number(&self, name: &str) -> ProgramNumber {
        let number = self.computer.running().get(name).copied();
        number.unwrap_or_else(|| panic!("{name} does not run\n{}", self.report()))
    }

    pub fn words(&self, name: &str) -> Vec<String> {
        self.computer.words(self.number(name))
    }

    pub fn history(&self) -> History {
        history::history(&self.computer)
    }

    /// The numbers of the requests of `init`, as [`Setup::refused`] counts them, from the first one
    /// after the last `begin` before `first` began, up to the `begin` of `last`.
    pub fn requests_between(&self, first: &str, last: &str) -> (usize, usize) {
        let running = self.computer.running();
        let (first, last) = (running[first].get(), running[last].get());
        let root = self.computer.root.server();
        // The first request comes from the computer.
        let own = root.requests().iter();
        let own = own
            .filter(|(client, _)| *client == ProgramNumber::INIT)
            .skip(1);
        let (mut start, mut from) = (0, None);
        for (number, (_, request)) in own.enumerate() {
            let Either::Second(programs::Request::Begin { program, .. }) = request else {
                continue;
            };
            if *program == first {
                from = Some(start);
            }
            if *program == last {
                return (from.unwrap(), number);
            }
            start = number + 1;
        }
        panic!("one of them has never begun");
    }

    /// Checks what each of the four shells sees.
    #[track_caller]
    pub fn check_shells(&self) {
        for number in 1..=4 {
            self.check_shell(number);
        }
    }

    /// Checks what one of them sees. This needs less memory.
    #[track_caller]
    pub fn check_shell(&self, number: usize) {
        let shell = self.number(&format!("shell/{number}"));
        let (folder, names) = self.computer.view(shell);
        assert_eq!(folder, "/home", "{}", self.report());
        // "At the start, it has all of these folders but `/usb`". This archive has nothing for `/usr`.
        assert_eq!(names, ["bin", "home", "tmp"], "{}", self.report());
    }

    /// What helps to understand a failure.
    pub fn report(&self) -> String {
        format!("{:?}\n{}", self.setup, self.history().text())
    }
}
