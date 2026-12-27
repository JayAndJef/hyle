//! Tests of `init` from the outside, with the root program on paper and the real file server.
//! The other servers only write down what they are asked. The file server keeps all files in
//! RAM here, also if `init` tells it to use the disk.
//!
//! A new program does nothing until `init` settles for its priority. So these tests notice if
//! `init` asks a server that may not be ready yet. A server can also be [late](Notes::late), as
//! if its share of the processor's time were used up.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod disk;
mod home_stick;
mod kernel;
mod memory;
mod network;
mod nvme;
mod search;
mod settings;
mod stick;
mod usb;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Mutex;

use archive::Archive;
use files::FileServer;
use init::plan::{Program, built_in};
use init::{Init, System};
use proptest::prelude::*;
use protocol::files::{self as files_service, Create, EntryKind, How};
use protocol::programs::{self, Colour, PciArea, PortRange, Priority, ProgramState, Screen};
use protocol::start_page::StartPage;
use protocol::terminal::TerminalNumber;
use protocol::{
    Argument, Error, Failure, Name, ProgramNumber, TypedRequest, clock, disk as disk_service,
    keyboard, log, pci, screen, terminal,
};
use runtime::either::Either;
use runtime::files::Files;
use runtime::links::{Links, MAX_LINKS};
use runtime::server::{Call, Context, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network, Node, Reachable, StandIn};
use runtime::start::PANICKED;

const PAGE: usize = 4096;
/// The number of `init`.
const INIT: u64 = 1;
/// The number that these tests use to look at the programs.
const VISITOR: u64 = 2;
/// The files of the archive that go to `/bin`.
const TOOLS: [(&str, &[u8]); 2] = [("ls", b"list"), ("cat", &[7; 300_000])];
/// How many Pages `init` has in these tests.
const LIMIT: u64 = 60_000;

/// What the servers on paper have heard, and which programs run.
#[derive(Default)]
struct Notes {
    /// What is in the log, apart from the line that there is no network card. Most computers here have
    /// none, and their tests are about something else.
    log: String,
    /// How often that line came.
    lacks_card: u32,
    /// The root program, if a test wants to know [`created`](Self::created).
    root: Option<&'static StandIn<RootStandIn>>,
    /// How many programs `init` had made when each piece of text came to the log.
    created: Vec<usize>,
    /// Which program draws which terminal, at the present screen server.
    given: BTreeMap<u64, ProgramNumber>,
    /// Who controls the terminal server with this number as a program.
    controls: BTreeMap<u64, ProgramNumber>,
    /// Programs that panic as soon as they run, by name, and how often.
    broken: BTreeMap<String, u32>,
    /// The devices that `pci` finds.
    devices: Vec<pci::Device>,
    /// What `init` has asked `pci`, apart from questions.
    orders: Vec<pci::Request>,
    /// Who has which device.
    drivers: BTreeMap<pci::Place, ProgramNumber>,
    /// What `nvme` does at each NVMe disk.
    nvme: BTreeMap<pci::Place, nvme::Behaviour>,
    /// Each run of `nvme`: at which disk, with which words, and which number it had.
    runs: Vec<nvme::Run>,
    /// What the driver of each USB controller does.
    usb: BTreeMap<pci::Place, usb::Behaviour>,
    /// Each run of such a driver.
    usb_runs: Vec<usb::Run>,
    /// This program ends when the next USB controller is reset. The reset itself hangs then.
    ends_at_usb_reset: Option<&'static str>,
    /// This one ends when the next USB controller is reset, and the reset works all the same.
    ends_with_usb_reset: Option<&'static str>,
    /// `pci` refuses the next few questions for the first device from this place on.
    refused_questions: Option<(pci::Place, u32)>,
    /// How many of these questions it answers before that.
    answered_questions: u32,
    /// It does not refuse them, but ends. The next one takes a while to offer its service.
    ends_when_asked: bool,
    /// `pci` ends when `nvme` runs for the time with this number, counted from 0.
    pci_ends_at_run: Option<usize>,
    /// `pci` ends each time when `nvme` runs for the disk in this place.
    pci_ends_at_disk: Option<pci::Place>,
    /// The devices that `pci` hands over to nobody.
    not_handed_over: Vec<pci::Place>,
    /// The code with which a driver ends that only resets the disk.
    reset: u64,
    /// Whether such a driver does nothing instead, for ever.
    reset_hangs: bool,
    /// The driver ends as soon as `init` looks for `/home`.
    ends_at_home: bool,
    /// What `stick-disk` does.
    stick_disk: home_stick::Behaviour,
    /// When the first file server began.
    files_began: Option<u64>,
    /// How many thousandths of a second `pci` needs to hand over a device.
    hand_over_takes: u64,
    /// Each run of `stick-disk`.
    stick_runs: Vec<home_stick::Run>,
    /// Programs that end while `stick-disk` runs: after how many thousandths of a second, which
    /// one, and with which code.
    ends_in_search: Vec<(u64, String, u64)>,
    /// What the driver of the network card does.
    card: network::Behaviour,
    /// Each run of it.
    card_runs: Vec<network::Run>,
    /// Programs that end as soon as they run: which one, and with which code.
    ends_at_once: Vec<(String, u64)>,
    /// Programs that end while the network card is reset: after how many thousandths of a second,
    /// which one, and with which code.
    ends_in_reset: Vec<(u64, String, u64)>,
    /// This one ends right after the next reset of the network card.
    ends_after_card_reset: Option<&'static str>,
    /// When each program was there for the first time.
    seen: BTreeMap<ProgramNumber, u64>,
    /// The time zone of the present clock server.
    zone: Option<i16>,
    /// The file with the settings of the user, for each new file server.
    settings: Option<Vec<u8>>,
    /// How often the driver of the disk ends while `files` looks for its file system.
    ends_early: u32,
    /// With which code it does so, if it does not panic.
    early_code: Option<u64>,
    /// Programs that do nothing the first few times when `init` settles, by name, and how often.
    late: BTreeMap<String, u32>,
    /// A late server and another program, which ends while `init` waits for the first one.
    ends_meanwhile: Option<(String, String)>,
    /// Whether one of the servers never offers its service.
    hangs: bool,
    /// The present keyboard server, as soon as it offers its service.
    keyboard: Option<ProgramNumber>,
    /// How many of the next file servers never offer their service.
    silent: u32,
    /// What `init` finds at `/home`. The file server in RAM always has a folder there, but a disk
    /// need not have one.
    home: Home,
    /// Whether the file server may run without a driver of the disk.
    may_lack_disk: bool,
    /// Whether the file server crashes when `init` opens the settings of the user, unless it does
    /// without the disk.
    crashes_at_settings: bool,
}

/// What is at `/home`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Home {
    #[default]
    Folder,
    /// Nothing, but there can be a folder.
    Nothing,
    /// Nothing, and the disk is full.
    Full,
    File,
}

/// The disk in the place 00:03.0, as in the example on the page.
const DISK: pci::Device = pci::Device {
    place: pci::Place(0x18),
    maker: 0x1af4,
    model: 0x1042,
    class: 0x01_0000,
};

/// A bridge to the processor.
const BRIDGE: pci::Device = pci::Device {
    place: pci::Place(0),
    maker: 0x8086,
    model: 0x29c0,
    class: 0x06_0000,
};

type Shared = Rc<RefCell<Notes>>;

/// The log server.
struct LogOnPaper(Shared);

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
                let mut notes = self.0.borrow_mut();
                if text.as_str() == "init: there is no network card\n" {
                    notes.lacks_card += 1;
                    return Ok(Outcome::Answer(log::Answer::Write));
                }
                notes.log.push_str(text.as_str());
                if let Some(root) = notes.root {
                    let root = root.server();
                    let is_create = |request: &&(ProgramNumber, Either<_, programs::Request>)| {
                        matches!(request.1, Either::Second(programs::Request::Create { .. }))
                    };
                    let created = root.requests().iter().filter(is_create).count();
                    notes.created.push(created);
                }
                log::Answer::Write
            }
            // `init` only writes.
            log::Request::Buffer | log::Request::Read { .. } => {
                return Err(Error::NotAllowed);
            }
        }))
    }
}

/// The screen server.
struct ScreenOnPaper(Shared);

impl Server for ScreenOnPaper {
    type Request = screen::Request;

    fn request(
        &mut self,
        request: screen::Request,
        _call: &mut Call<'_, screen::Request>,
    ) -> Result<Outcome<screen::Answer>, Error> {
        match request {
            screen::Request::Describe => Ok(Outcome::Answer(screen::Answer::Describe {
                version: screen::VERSION,
            })),
            screen::Request::Give { terminal, program } => {
                self.0.borrow_mut().given.insert(terminal.get(), program);
                Ok(Outcome::Answer(screen::Answer::Give))
            }
            _ => Err(Error::NotAllowed),
        }
    }
}

/// A terminal server, with its number as a program.
struct TerminalOnPaper(Shared, u64);

impl Server for TerminalOnPaper {
    type Request = terminal::Request;

    fn request(
        &mut self,
        request: terminal::Request,
        _call: &mut Call<'_, terminal::Request>,
    ) -> Result<Outcome<terminal::Answer>, Error> {
        match request {
            terminal::Request::Describe => Ok(Outcome::Answer(terminal::Answer::Describe {
                version: terminal::VERSION,
            })),
            terminal::Request::Control { program } => {
                self.0.borrow_mut().controls.insert(self.1, program);
                Ok(Outcome::Answer(terminal::Answer::Control))
            }
            _ => Err(Error::NotAllowed),
        }
    }
}

/// The clock server.
struct ClockOnPaper(Shared);

impl Server for ClockOnPaper {
    type Request = clock::Request;

    fn request(
        &mut self,
        request: clock::Request,
        call: &mut Call<'_, clock::Request>,
    ) -> Result<Outcome<clock::Answer>, Error> {
        match request {
            clock::Request::Describe => Ok(Outcome::Answer(clock::Answer::Describe {
                version: clock::VERSION,
            })),
            clock::Request::SetZone(zone) if call.client() == ProgramNumber::INIT => {
                self.0.borrow_mut().zone = Some(zone.minutes());
                Ok(Outcome::Answer(clock::Answer::SetZone))
            }
            _ => Err(Error::NotAllowed),
        }
    }
}

/// The keyboard server.
struct KeyboardOnPaper;

impl Server for KeyboardOnPaper {
    type Request = keyboard::Request;

    fn request(
        &mut self,
        request: keyboard::Request,
        _call: &mut Call<'_, keyboard::Request>,
    ) -> Result<Outcome<keyboard::Answer>, Error> {
        match request {
            keyboard::Request::Describe => Ok(Outcome::Answer(keyboard::Answer::Describe {
                version: keyboard::VERSION,
            })),
            _ => Err(Error::NotAllowed),
        }
    }
}

/// The server that knows the devices.
struct PciOnPaper(Shared, World);

impl Server for PciOnPaper {
    type Request = pci::Request;

    fn request(
        &mut self,
        request: pci::Request,
        call: &mut Call<'_, pci::Request>,
    ) -> Result<Outcome<pci::Answer>, Error> {
        assert_eq!(call.client(), ProgramNumber::INIT);
        let mut notes = self.0.borrow_mut();
        let answer = match request {
            pci::Request::Describe => pci::Answer::Describe {
                version: pci::VERSION,
            },
            pci::Request::NextDevice { from } => {
                let Notes {
                    refused_questions: refused,
                    answered_questions: answered,
                    ..
                } = &mut *notes;
                if refused.is_some_and(|(place, _)| place == from) && *answered > 0 {
                    *answered -= 1;
                } else if let Some((place, left)) = refused
                    && *place == from
                    && *left > 0
                {
                    *left -= 1;
                    if !notes.ends_when_asked {
                        return Err(Error::OutOfMemory);
                    }
                    notes.late.insert("pci".to_owned(), 20);
                    drop(notes);
                    let number = self.1.running()["pci"];
                    let exit = programs::Request::Exit { code: PANICKED };
                    self.1.root.client(number.get()).begin(exit);
                    return Err(Error::Gone);
                }
                let mut devices = notes.devices.iter();
                let device = devices.find(|device| device.place >= from);
                pci::Answer::NextDevice(device.copied())
            }
            pci::Request::Area { place, number } => {
                assert!(notes.devices.iter().any(|device| device.place == place));
                assert!(!notes.drivers.contains_key(&place), "a driver uses it");
                let own = usb::area(&notes.devices, place, number)
                    .or_else(|| network::area(&notes.devices, place, number));
                if let Some((address, size)) = own {
                    return Ok(Outcome::Answer(pci::Answer::Area { address, size }));
                }
                // Areas 0 and 2 lie in one Page, and area 4 ends in the middle of one.
                let (address, size) = match number {
                    0 => (0xfebd_1080, 0x80),
                    2 => (0xfebd_1000, 0x80),
                    4 => (0xc000_0000, 0x3001),
                    _ => (0, 0),
                };
                pci::Answer::Area { address, size }
            }
            pci::Request::HandOver { place, program } => {
                assert!(notes.devices.iter().any(|device| device.place == place));
                if notes.not_handed_over.contains(&place) {
                    return Err(Error::LimitReached);
                }
                if notes.drivers.contains_key(&place) {
                    return Err(Error::AlreadyExists);
                }
                notes.drivers.insert(place, program);
                notes.orders.push(request);
                self.1.time.set(self.1.time.get() + notes.hand_over_takes);
                pci::Answer::HandOver
            }
            pci::Request::TakeBack { place } => {
                assert!(notes.devices.iter().any(|device| device.place == place));
                notes.drivers.remove(&place);
                notes.orders.push(request);
                pci::Answer::TakeBack
            }
            _ => return Err(Error::InvalidArgument(Argument::Word1)),
        };
        Ok(Outcome::Answer(answer))
    }
}

/// The driver of the disk.
struct DiskOnPaper;

impl Server for DiskOnPaper {
    type Request = disk_service::Request;

    fn request(
        &mut self,
        request: disk_service::Request,
        _call: &mut Call<'_, disk_service::Request>,
    ) -> Result<Outcome<disk_service::Answer>, Error> {
        match request {
            disk_service::Request::Describe => {
                Ok(Outcome::Answer(disk_service::Answer::Describe {
                    version: disk_service::VERSION,
                }))
            }
            _ => Err(Error::NotAllowed),
        }
    }
}

/// The real file server. It also checks that `init` asks for nothing while the driver of the disk
/// is missing, because the two could wait for each other then.
struct CheckedFiles(
    FileServer<Fixed<fn() -> u64>, Node<'static, 'static>>,
    World,
);

impl Server for CheckedFiles {
    type Request = <FileServer<Fixed<fn() -> u64>, Node<'static, 'static>> as Server>::Request;

    fn request(
        &mut self,
        request: Self::Request,
        call: &mut Call<'_, Self::Request>,
    ) -> Result<Outcome<<Self::Request as TypedRequest>::Answer>, Error> {
        if call.client() == ProgramNumber::INIT {
            let reads = matches!(
                request,
                Either::First(files_service::Request::Open { how: How::Read, .. })
            );
            if reads && self.1.notes.borrow().crashes_at_settings {
                let has_disk = self.1.words("files").0.contains(&"disk=yes".to_owned());
                if has_disk && let Some(number) = self.1.running().get("files") {
                    let exit = programs::Request::Exit { code: PANICKED };
                    self.1.root.client(number.get()).begin(exit);
                    return Err(Error::Gone);
                }
            }
            if !self.1.notes.borrow().may_lack_disk {
                let running = self.1.running();
                let mut drivers = ["disk", "nvme", "stick-disk"].into_iter();
                let has_driver = drivers.any(|name| running.contains_key(name));
                assert!(has_driver, "{request:?}");
            }
            let is_look = matches!(
                request,
                Either::First(files_service::Request::LookUp { .. })
            );
            if is_look && std::mem::take(&mut self.1.notes.borrow_mut().ends_at_home) {
                let running = self.1.running();
                let driver = running[&name_in(&running, Program::Disk)];
                let exit = programs::Request::Exit { code: PANICKED };
                self.1.root.client(driver.get()).begin(exit);
                return Err(files_service::DISK_FAILED);
            }
            // `init` uses these two for `/home` alone.
            let home = self.1.notes.borrow().home;
            match (request, home) {
                (Either::First(files_service::Request::LookUp { .. }), Home::File) => {
                    return Ok(Outcome::Answer(Either::First(
                        files_service::Answer::LookUp {
                            kind: EntryKind::File,
                            size: 9,
                            time: 0,
                            number: 7.try_into().unwrap(),
                        },
                    )));
                }
                (
                    Either::First(files_service::Request::LookUp { .. }),
                    Home::Nothing | Home::Full,
                ) => return Err(Error::NotFound),
                (Either::First(files_service::Request::MakeFolder { .. }), Home::Nothing) => {
                    self.1.notes.borrow_mut().home = Home::Folder;
                    return Ok(Outcome::Answer(Either::First(
                        files_service::Answer::MakeFolder,
                    )));
                }
                (Either::First(files_service::Request::MakeFolder { .. }), Home::Full) => {
                    return Err(files_service::FULL);
                }
                _ => {}
            }
        }
        self.0.request(request, call)
    }

    fn signal(&mut self, bits: u64, context: &mut Context<'_, Self::Request>) {
        self.0.signal(bits, context);
    }

    fn given_up(&mut self, client: ProgramNumber) {
        self.0.given_up(client);
    }
}

/// The computer. Everything in it exists until the tests end.
#[derive(Clone)]
struct World {
    root: &'static StandIn<RootStandIn>,
    network: &'static Network<'static>,
    notes: Shared,
    time: Rc<Cell<u64>>,
    /// The programs that have begun to run.
    awake: Rc<RefCell<BTreeSet<ProgramNumber>>>,
    /// What [`World::running`] has found, and how many requests there were then.
    known: Rc<RefCell<(usize, BTreeMap<String, ProgramNumber>)>>,
}

impl World {
    fn new(screen: Option<Screen>) -> Self {
        let root: &'static StandIn<RootStandIn> = Box::leak(Box::new(StandIn::root()));
        root.client(INIT).ask(programs::Request::Describe).unwrap();
        root.server().set_screen(screen);
        let limit = protocol::memory::Limit::new(LIMIT).unwrap();
        root.server().set_limit(ProgramNumber::INIT, limit);
        root.server().set_pci_area(Some(area()));
        // Otherwise `init` writes a warning to the log.
        root.server().limit_devices(true);
        let notes = Notes {
            devices: vec![BRIDGE, DISK],
            ..Notes::default()
        };
        Self {
            root,
            network: Box::leak(Box::new(Network::new(root))),
            notes: Rc::new(RefCell::new(notes)),
            time: Rc::default(),
            awake: Rc::default(),
            known: Rc::default(),
        }
    }

    fn init(&self, archive: Archive<'static>) -> Init<'static, Self, Node<'static, 'static>> {
        let root = self.network.root(INIT);
        Init::new(root, self.root.notification(), self.clone(), archive).unwrap()
    }

    /// All requests to the process server.
    fn requests(&self) -> Vec<programs::Request> {
        let root = self.root.server();
        let requests = root.requests().iter();
        let requests = requests.filter_map(|(_, request)| match request {
            Either::First(_) => None,
            Either::Second(request) => Some(*request),
        });
        requests.collect()
    }

    /// The programs that run, by name, without `init`.
    ///
    /// The root program notes all requests, and `init` can wait for 30 seconds in steps of 10 ms.
    /// So this asks again only if something else than a question has reached the root program.
    fn running(&self) -> BTreeMap<String, ProgramNumber> {
        let (count, known) = self.known.borrow().clone();
        let is_same = {
            let root = self.root.server();
            let mut new = root.requests().iter().skip(count);
            count > 0
                && new.all(|(_, request)| {
                    matches!(
                        request,
                        Either::Second(
                            programs::Request::NextGone | programs::Request::Connect { .. }
                        )
                    )
                })
        };
        if is_same {
            return known;
        }
        let root = self.network.root(VISITOR);
        let mut found = BTreeMap::new();
        let mut last = 0;
        while let Some(note) = root.next_program(last).unwrap() {
            last = note.program.get();
            if ![INIT, VISITOR].contains(&note.program.get())
                && note.state == ProgramState::Running
                && let Some(name) = root.name_of(note.program).unwrap()
            {
                let earlier = found.insert(name.as_str().to_owned(), note.program);
                assert_eq!(earlier, None, "{name:?} runs twice");
            }
        }
        let count = self.root.server().requests().len();
        *self.known.borrow_mut() = (count, found.clone());
        found
    }

    /// Ends a program with a code.
    fn end(&self, name: &str, code: u64) {
        let number = self.running()[name].get();
        let request = programs::Request::Exit { code };
        self.root.client(number).begin(request);
        self.network.end(number);
    }

    /// The words and streams in the start page of a program.
    fn words(&self, name: &str) -> (Vec<String>, bool) {
        let number = self.running()[name];
        let argument = self.requests().iter().find_map(|request| match request {
            programs::Request::Begin {
                program, argument, ..
            } if *program == number.get() => Some(*argument),
            _ => None,
        });
        let root = self.root.server();
        let (bytes, _) = root.page(number, argument.unwrap()).unwrap();
        let size = StartPage::used_size(bytes.first_chunk().unwrap()).unwrap();
        let page = StartPage::read(&bytes[..size]).unwrap();
        let words = page.words().map(str::to_owned).collect();
        (words, page.streams().stdout.is_some())
    }

    /// Returns whether a program does nothing yet. Each call brings it closer to its first step.
    fn is_late(&self, name: &str) -> bool {
        let mut notes = self.notes.borrow_mut();
        let Some(left) = notes.late.get_mut(name).filter(|left| **left > 0) else {
            return false;
        };
        *left -= 1;
        let is_middle = *left == 10;
        let other = notes.ends_meanwhile.clone();
        drop(notes);
        if let Some((late, other)) = other
            && is_middle
            && late == name
            && self.running().contains_key(&other)
        {
            self.end(&other, PANICKED);
        }
        true
    }

    /// Lets a program run for the first time.
    fn wake(&self, name: &str, number: ProgramNumber) {
        let is_broken = {
            let mut notes = self.notes.borrow_mut();
            let left = notes.broken.get_mut(name).filter(|left| **left > 0);
            left.map(|left| *left -= 1).is_some()
        };
        if is_broken {
            return self.end(name, PANICKED);
        }
        let code = {
            let mut notes = self.notes.borrow_mut();
            let index = notes.ends_at_once.iter().position(|(one, _)| one == name);
            index.map(|index| notes.ends_at_once.remove(index).1)
        };
        if let Some(code) = code {
            return self.end(name, code);
        }
        let notes = self.notes.clone();
        if name == "disk" && self.words("disk").0.contains(&"reset=yes".to_owned()) {
            if notes.borrow().reset_hangs {
                return;
            }
            let code = notes.borrow().reset;
            return self.end(name, code);
        }
        let server: Box<dyn Reachable> = match name {
            "log" => Box::new(StandIn::new(LogOnPaper(notes))),
            "clock" => {
                notes.borrow_mut().zone = None;
                Box::new(StandIn::new(ClockOnPaper(notes)))
            }
            "pci" => {
                notes.borrow_mut().drivers.clear();
                Box::new(StandIn::new(PciOnPaper(notes, self.clone())))
            }
            "disk" => Box::new(StandIn::new(DiskOnPaper)),
            "nvme" => {
                if !self.run_nvme(number) {
                    return;
                }
                Box::new(StandIn::new(DiskOnPaper))
            }
            "stick-disk" => return self.run_stick_disk(number),
            "keyboard" => {
                notes.borrow_mut().keyboard = Some(number);
                Box::new(StandIn::new(KeyboardOnPaper))
            }
            "screen" => {
                // The real one asks for signals at once, and never tries again.
                let keyboard = self.running().get("keyboard").copied();
                assert!(notes.borrow().hangs || notes.borrow().keyboard == keyboard);
                notes.borrow_mut().given.clear();
                Box::new(StandIn::new(ScreenOnPaper(notes)))
            }
            "files" => {
                {
                    let mut notes = notes.borrow_mut();
                    notes.files_began.get_or_insert(self.time.get());
                    if notes.silent > 0 {
                        notes.silent -= 1;
                        return;
                    }
                    if notes.ends_early > 0 {
                        notes.ends_early -= 1;
                        let code = notes.early_code.unwrap_or(PANICKED);
                        drop(notes);
                        self.end(&name_in(&self.running(), Program::Disk), code);
                    }
                }
                let root = self.network.root(number.get());
                let clock: fn() -> u64 = || 0;
                let server = FileServer::new(root, self.root.notification(), Fixed(clock), 1_000);
                Box::new(StandIn::new(CheckedFiles(server.unwrap(), self.clone())))
            }
            _ if name.starts_with("usb/") => return self.run_usb(name, number),
            "virtio-net" => return self.run_card(number),
            _ if name.starts_with("terminal/") => {
                Box::new(StandIn::new(TerminalOnPaper(notes, number.get())))
            }
            _ => return,
        };
        let service = Name::new(if name == "nvme" { "disk" } else { name }).unwrap();
        let server: &'static dyn Reachable = Box::leak(server);
        self.network.add(number.get(), service, server).unwrap();
        if name == "files" {
            let may_lack = std::mem::replace(&mut self.notes.borrow_mut().may_lack_disk, true);
            self.fill_disk();
            self.notes.borrow_mut().may_lack_disk = may_lack;
        }
    }

    /// Puts into a new file server what is on its disk. It does so as `init`, because nobody else
    /// may.
    fn fill_disk(&self) {
        let settings = self.notes.borrow().settings.clone();
        let mut links = Links::new(self.network.root(INIT));
        // `init` has links of its own, in the first slots. These must be in others.
        for unused in 1..MAX_LINKS {
            let name = format!("unused/{unused}");
            links.get(Name::new(&name).unwrap()).unwrap();
        }
        let files = Files::new(links.get(Name::new("files").unwrap()).unwrap());
        let write = |path: &str, contents: &[u8]| {
            let how = How::Write {
                also_read: false,
                append: false,
                create: Create::MustBeNew,
                empty: false,
            };
            let stream = files.open(path, how).unwrap().stream;
            stream.write(contents).unwrap();
            stream.close().unwrap();
        };
        if let Some(settings) = settings {
            write("/home/settings.conf", &settings);
        }
        // `init` maps the same buffer.
        links.reset(Name::new("files").unwrap());
    }

    /// Checks that `init` never gives away more time than there is. A program has its share until
    /// `init` has waited for its end. Before that, it may not be cleaned up yet.
    fn check_time(&self) {
        let mut shares = BTreeMap::new();
        for request in self.requests() {
            match request {
                programs::Request::GiveShare { program, amount } => {
                    // The root program has checked this one already.
                    shares.insert(program, amount.get());
                }
                programs::Request::Wait {
                    program: Some(program),
                } => {
                    shares.remove(&program.get());
                }
                _ => {}
            }
            assert!(shares.values().sum::<u64>() <= 920, "{shares:?}");
        }
        let running = self.running();
        let root = self.root.server();
        for program in running.values() {
            let time = root.time(*program).map(|time| time.get());
            assert_eq!(shares.remove(&program.get()), time);
        }
        assert!(shares.is_empty(), "{shares:?}");
    }

    /// Everything that must be true whenever `init` has nothing to do.
    fn check(&self, init: &Init<'static, Self, Node<'static, 'static>>) {
        let running = self.running();
        let end = "init: ERROR pipes crashes too often, and is not started again\n";
        let goes_without_pipes = self.notes.borrow().log.contains(end);
        for program in Program::ALL {
            let name = name_in(&running, program);
            assert_eq!(running.get(&name).copied(), init.number(program));
            for other in Program::ALL {
                let is_alone = init.number(program).is_some() && init.number(other).is_none();
                // It has no device.
                let is_stick_disk = program == Program::Disk && name == "stick-disk";
                if other == Program::Pipes && goes_without_pipes || is_stick_disk {
                    continue;
                }
                assert!(!(program.needs(other) && is_alone), "{program:?} {other:?}");
            }
        }
        self.check_time();
        self.check_usb();
        self.check_card();
        // Whoever draws a terminal or controls it is the right one.
        self.clone().settle(1);
        let notes = self.notes.borrow();
        for number in TerminalNumber::ALL {
            let Some(terminal) = init.number(Program::Terminal(number)) else {
                continue;
            };
            assert_eq!(notes.given[&number.get()], terminal);
            if let Some(shell) = init.number(Program::Shell(number)) {
                assert_eq!(notes.controls[&terminal.get()], shell);
            }
        }
    }
}

/// Where the settings of the devices are.
fn area() -> PciArea {
    PciArea::from_words([0xb000_0000, 0, 256]).unwrap()
}

/// A clock that stands still.
struct Fixed<F>(F);

impl<F: Fn() -> u64> files::Clock for Fixed<F> {
    fn seconds(&mut self) -> u64 {
        (self.0)()
    }
}

impl System for World {
    fn milliseconds(&mut self) -> u64 {
        self.time.get()
    }

    fn settle(&mut self, priority: u64) {
        let running = self.running();
        self.note_new(&running);
        // The network does not notice when the root program stops somebody.
        let mut awake = self.awake.borrow().clone();
        for number in &awake {
            if !running.values().any(|other| other == number) {
                self.network.end(number.get());
            }
        }
        awake.retain(|number| running.values().any(|other| other == number));
        for program in Program::ALL {
            let name = name_in(&running, program);
            // Both servers of the drivers for USB have the same.
            let is_stick_disk = name == "stick-disk";
            let entry = if is_stick_disk {
                Program::Stick
            } else {
                program
            };
            if priority_of(entry) >= priority
                && let Some(number) = running.get(&name)
                && !awake.contains(number)
            {
                // `init` waits for the end of this one, which here would not let it run.
                let resets = name.as_str() == "disk"
                    && self.words("disk").0.contains(&"reset=yes".to_owned());
                if !resets && self.is_late(name.as_str()) {
                    continue;
                }
                awake.insert(*number);
                self.wake(name.as_str(), *number);
            }
        }
        *self.awake.borrow_mut() = awake;
        if priority_of(Program::Stick) >= priority {
            self.go_on_with_stick_disk();
        }
        if priority_of(Program::VirtioNet) >= priority {
            self.go_on_with_card();
        }
    }

    fn pause(&mut self, milliseconds: u64, priority: u64) {
        self.time.set(self.time.get() + milliseconds);
        self.settle(priority);
    }
}

/// The name of a program in the list of those that run. There are three programs for disks.
fn name_in(running: &BTreeMap<String, ProgramNumber>, program: Program) -> String {
    for name in ["nvme", "stick-disk"] {
        if program == Program::Disk && running.contains_key(name) {
            return name.to_owned();
        }
    }
    program.name().unwrap().as_str().to_owned()
}

/// The priority that is built in.
fn priority_of(program: Program) -> u64 {
    let table = built_in(1_280);
    let entry = table.iter().find(|entry| entry.name == program.file());
    entry.unwrap().priority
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

/// An archive with all programs but `missing`, at a multiple of 4,096.
fn archive(missing: &str) -> Archive<'static> {
    archive_with(missing, None)
}

/// Does the same, with a file `system.conf`. Each archive stays in memory until all tests have ended,
/// so there is only one of each kind.
fn archive_with(missing: &str, system: Option<&str>) -> Archive<'static> {
    /// The missing file, and the contents of `system.conf`.
    type Kind = (String, Option<String>);
    static KNOWN: Mutex<BTreeMap<Kind, &[u8]>> = Mutex::new(BTreeMap::new());
    let kind = (missing.to_owned(), system.map(str::to_owned));
    let mut known = KNOWN.lock().unwrap();
    let bytes = known
        .entry(kind)
        .or_insert_with(|| archive_bytes(missing, system));
    Archive::new(bytes).unwrap()
}

fn archive_bytes(missing: &str, system: Option<&str>) -> &'static [u8] {
    let program = elf();
    let mut files: Vec<(String, &[u8])> = Vec::new();
    for name in [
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
        "usb",
        "stick",
        "stick-disk",
        "random",
        "net",
        "virtio-net",
    ] {
        if name != missing {
            files.push((name.to_owned(), &program));
        }
    }
    files.extend(TOOLS.map(|(name, contents)| (format!("bin/{name}"), contents)));
    files.extend(system.map(|text| ("system.conf".to_owned(), text.as_bytes())));
    let files: Vec<_> = files.iter().map(|(name, file)| (&**name, *file)).collect();
    let size = archive::size(&files).unwrap();
    let room = Box::leak(vec![0; size + PAGE].into_boxed_slice());
    let start = room.as_ptr().align_offset(PAGE);
    let room = &mut room[start..start + size];
    archive::write(&files, room).unwrap();
    room
}

fn screen() -> Screen {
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

type InitOnPaper = Init<'static, World, Node<'static, 'static>>;

/// `init` after the start, in a computer with a screen.
fn started() -> (World, InitOnPaper) {
    started_with(|_| {})
}

/// Does the same after a change of the computer.
fn started_with(change: impl FnOnce(&mut Notes)) -> (World, InitOnPaper) {
    let world = World::new(Some(screen()));
    change(&mut world.notes.borrow_mut());
    let mut init = world.init(archive(""));
    init.step();
    world.check(&init);
    (world, init)
}

const ALL: [&str; 17] = [
    "clock",
    "disk",
    "files",
    "keyboard",
    "log",
    "pci",
    "pipes",
    "power",
    "screen",
    "shell/1",
    "shell/2",
    "shell/3",
    "shell/4",
    "terminal/1",
    "terminal/2",
    "terminal/3",
    "terminal/4",
];

/// Which programs are others than before.
fn changed(before: &BTreeMap<String, ProgramNumber>, world: &World) -> Vec<String> {
    let after = world.running();
    assert!(after.keys().eq(before.keys()));
    let others = after
        .iter()
        .filter(|(name, number)| before[*name] != **number);
    others.map(|(name, _)| name.clone()).collect()
}

#[test]
fn everything_starts_in_the_order_of_the_page() {
    let (world, _init) = started();
    assert!(world.running().keys().eq(ALL.iter()));
    let requests = world.requests();
    let names = requests.iter().filter_map(|request| match request {
        programs::Request::SetName { name, .. } => Some(name.as_str().to_owned()),
        _ => None,
    });
    let order = [
        "log",
        "clock",
        "pci",
        "disk",
        "files",
        "pipes",
        "power",
        "keyboard",
        "screen",
        "terminal/1",
        "terminal/2",
        "terminal/3",
        "terminal/4",
        "shell/1",
        "shell/2",
        "shell/3",
        "shell/4",
    ];
    assert!(names.eq(order));
    let priorities = requests.iter().filter_map(|request| match request {
        programs::Request::Create { priority, .. } => Some(*priority),
        _ => None,
    });
    let expected = [
        58, 56, 57, 54, 52, 51, 53, 56, 54, 50, 50, 50, 50, 40, 40, 40, 40,
    ];
    assert!(priorities.eq(expected.map(|number| Priority::new(number).unwrap())));
    assert_eq!(world.notes.borrow().log, "");
}

/// The thousandths of the time that each running program has got.
fn times(world: &World) -> BTreeMap<String, u64> {
    let running = world.running().into_iter();
    let root = world.root.server();
    let time = |number| root.time(number).map_or(0, |time| time.get());
    running.map(|(name, number)| (name, time(number))).collect()
}

/// The column "Time" of the page.
#[test]
fn everybody_gets_a_share_of_the_time() {
    let (world, mut init) = started();
    let expected = ALL.map(|name| {
        let time = match name {
            "log" | "clock" | "keyboard" => 30,
            "pci" | "power" => 10,
            "disk" | "screen" => 60,
            "files" => 70,
            "pipes" => 20,
            _ if name.starts_with("terminal/") => 25,
            _ => 125,
        };
        (name.to_owned(), time)
    });
    let expected = BTreeMap::from(expected);
    assert_eq!(times(&world), expected);
    // Everything is given away, so the old programs must have given theirs back.
    for name in ALL {
        world.time.set(world.time.get() + 60_000);
        world.end(name, PANICKED);
        init.step();
        world.check(&init);
        assert_eq!(times(&world), expected, "{name}");
    }
}

/// A server whose share is used up offers its service only later, although it has a high
/// priority. Nobody notices but `init`, which has to wait.
#[test]
fn nobody_misses_a_server_that_takes_its_time() {
    for name in ALL {
        let late = |notes: &mut Notes| {
            notes.late.insert(name.to_owned(), 20);
        };
        let (world, mut init) = started_with(late);
        for _ in 0..2 {
            assert!(world.running().keys().eq(ALL.iter()), "{name}");
            let log = world.notes.borrow().log.clone();
            assert!(!log.contains("ERROR"), "{name}: {log}");
            assert_eq!(world.notes.borrow().zone, Some(0), "{name}");
            // The next one is late again.
            world.time.set(world.time.get() + 60_000);
            late(&mut world.notes.borrow_mut());
            world.end(name, PANICKED);
            init.step();
            world.check(&init);
            let line = format!("init: {name} has ended with 357\n");
            assert!(world.notes.borrow().log.contains(&line), "{name}");
        }
    }
}

/// `init` hears of it while it does something else, and may not forget it.
#[test]
fn whoever_ends_while_init_waits_starts_again() {
    for late in ALL {
        for other in ALL {
            let (world, mut init) = started_with(|notes| {
                notes.late.insert(late.to_owned(), 20);
                notes.ends_meanwhile = Some((late.to_owned(), other.to_owned()));
            });
            assert!(world.running().keys().eq(ALL.iter()), "{late}: {other}");
            // The same while it starts only one of them again.
            world.time.set(world.time.get() + 60_000);
            world.notes.borrow_mut().late.insert(late.to_owned(), 20);
            world.end(late, PANICKED);
            init.step();
            world.check(&init);
            assert!(world.running().keys().eq(ALL.iter()), "{late}: {other}");
        }
    }
}

/// It costs 30 seconds for each server, and not for each program that needs it.
#[test]
fn a_server_that_hangs_does_not_stop_init() {
    for name in ["log", "clock", "pci", "keyboard", "screen", "terminal/1"] {
        let world = World::new(Some(screen()));
        world
            .notes
            .borrow_mut()
            .late
            .insert(name.to_owned(), u32::MAX);
        world.notes.borrow_mut().may_lack_disk = name == "pci";
        world.notes.borrow_mut().hangs = true;
        let mut init = world.init(archive(""));
        init.step();
        assert_eq!(world.time.get(), 30_000, "{name}");
        assert!(world.running().contains_key("files"), "{name}");
        let has_shell = world.running().contains_key("shell/2");
        assert_eq!(has_shell, name != "screen", "{name}");
        let line = format!("init: ERROR {name} does not answer\n");
        let log = &world.notes.borrow().log;
        assert_eq!(log.contains(&line), name != "log", "{name}: {log}");
    }
}

#[test]
fn each_device_goes_to_its_driver() {
    let (world, _init) = started();
    let running = world.running();
    let root = world.root.server();
    for name in ALL {
        let number = running[name];
        let ports = match name {
            "log" => PortRange::new(0x3f8, 8),
            "clock" => PortRange::new(0x70, 2),
            "power" => PortRange::new(0xcf9, 1),
            "keyboard" => PortRange::new(0x60, 5),
            _ => None,
        };
        assert_eq!(root.ports(number), ports, "{name}");
        let interrupts: Vec<_> = root
            .interrupts(number)
            .iter()
            .map(|one| one.get())
            .collect();
        let expected: &[u64] = match name {
            "clock" => &[176],
            "disk" => &[128],
            "keyboard" => &[1],
            _ => &[],
        };
        assert_eq!(interrupts, expected, "{name}");
        let devices = root.devices(number).iter();
        let devices: Vec<_> = devices
            .map(|one| (one.address().get(), one.pages()))
            .collect();
        let expected: &[(u64, u64)] = match name {
            "pci" => &[(0xb000_0000, 65_536)],
            // Two areas in one Page, and one that is not a multiple of a Page.
            "disk" => &[(0xc000_0000, 4), (0xfebd_1000, 1)],
            "screen" => &[(0x8000_0000, 1000)],
            _ => &[],
        };
        assert_eq!(devices, expected, "{name}");
        assert_eq!(root.has_device(number), name == "disk", "{name}");
    }
    let drivers = world.notes.borrow().drivers.clone();
    assert_eq!(drivers, BTreeMap::from([(DISK.place, running["disk"])]));
}

#[test]
fn each_program_knows_what_it_is_for() {
    let (world, _init) = started();
    let words = |name| world.words(name).0;
    assert_eq!(words("screen")[0], "screen");
    let [a, b, c, d] = screen().words();
    assert_eq!(words("screen")[1], format!("screen={a},{b},{c},{d}"));
    assert_eq!(words("terminal/3"), ["terminal", "number=3"]);
    assert!(words("files")[1].starts_with("limit="));
    assert_eq!(words("files")[2], "disk=yes");
    assert_eq!(words("pci"), ["pci", "area=2952790016,0,256"]);
    assert_eq!(words("disk"), ["disk", "interrupt=128", "limited=yes"]);
    // Without a file with settings, all of these are built in.
    assert_eq!(words("keyboard"), ["keyboard", "layout=us"]);
    assert_eq!(words("screen")[2..], ["colours=dark"]);
    let shell = vec!["shell".to_owned(), "prompt={folder}$ ".to_owned()];
    assert_eq!(world.words("shell/2"), (shell, true));
    assert_eq!(world.notes.borrow().zone, Some(0));
}

#[test]
fn the_shells_see_all_files_and_the_tools_are_there() {
    let (world, _init) = started();
    let running = world.running();
    for number in 1..=4 {
        let shell = running[&format!("shell/{number}")];
        let links = Links::new(world.network.root(shell.get()));
        let files = Files::new(links.get(Name::new("files").unwrap()).unwrap());
        assert_eq!(files.folder().unwrap(), "/home");
        assert_eq!(files.look_up("/bin").unwrap().kind, EntryKind::Folder);
        files.make_folder(&format!("mine{number}")).unwrap();
        for (name, contents) in TOOLS {
            assert_eq!(files.read_all(&format!("/bin/{name}")).unwrap(), contents);
        }
    }
    // Nobody else may even connect.
    let links = Links::new(world.network.root(running["power"].get()));
    let files = Files::new(links.get(Name::new("files").unwrap()).unwrap());
    let refused = files.read_all("/bin/ls").unwrap_err();
    assert_eq!(refused, Failure::Error(Error::NotAllowed));
}

#[test]
fn each_ending_takes_those_along_who_depend_on_it() {
    let terminals = ["terminal/1", "terminal/2", "terminal/3", "terminal/4"];
    let shells = ["shell/1", "shell/2", "shell/3", "shell/4"];
    for name in ALL {
        let (world, mut init) = started();
        let before = world.running();
        world.end(name, PANICKED);
        init.step();
        world.check(&init);
        let mut expected = vec![name];
        match name {
            "files" | "pipes" => expected.extend(shells),
            "pci" => expected.push("disk"),
            "keyboard" => {
                expected.push("screen");
                expected.extend(terminals);
                expected.extend(shells);
            }
            "screen" => {
                expected.extend(terminals);
                expected.extend(shells);
            }
            "terminal/1" => expected.push("shell/1"),
            "terminal/2" => expected.push("shell/2"),
            "terminal/3" => expected.push("shell/3"),
            "terminal/4" => expected.push("shell/4"),
            _ => {}
        }
        expected.sort_unstable();
        assert_eq!(changed(&before, &world), expected, "{name}");
        let log = &world.notes.borrow().log;
        assert!(
            log.contains(&format!("init: {name} has ended with 357\n")),
            "{log}"
        );
        for other in expected.iter().filter(|other| **other != name) {
            let line = format!("init: {other} was stopped, because it needs {name}\n");
            assert!(log.contains(&line), "{log}");
        }
    }
}

#[test]
fn after_a_crash_of_files_the_tools_are_there_again() {
    let (world, mut init) = started();
    for _ in 0..3 {
        world.end("files", PANICKED);
        init.step();
        world.check(&init);
        let shell = world.running()["shell/4"];
        let links = Links::new(world.network.root(shell.get()));
        let files = Files::new(links.get(Name::new("files").unwrap()).unwrap());
        assert_eq!(files.read_all("/bin/cat").unwrap(), TOOLS[1].1);
    }
}

#[test]
fn five_crashes_within_a_minute_are_the_end() {
    let (world, mut init) = started();
    for crash in 1..=5 {
        world.time.set(world.time.get() + 14_000);
        world.end("terminal/2", PANICKED);
        init.step();
        world.check(&init);
        assert_eq!(world.running().contains_key("terminal/2"), crash < 5);
        assert_eq!(world.running().contains_key("shell/2"), crash < 5);
    }
    assert_eq!(world.running().len(), 15);
    let end = "init: ERROR terminal/2 crashes too often, and is not started again\n";
    assert!(world.notes.borrow().log.contains(end));

    // The others are still looked after.
    world.end("shell/1", PANICKED);
    init.step();
    assert_eq!(world.running().len(), 15);
}

#[test]
fn shells_go_on_without_pipes() {
    let (world, mut init) = started();
    for crash in 1..=5 {
        let before = world.running();
        world.end("pipes", PANICKED);
        init.step();
        world.check(&init);
        let after = world.running();
        assert_eq!(after.contains_key("pipes"), crash < 5);
        for shell in ["shell/1", "shell/2", "shell/3", "shell/4"] {
            assert_ne!(
                before[shell], after[shell],
                "the old one has lost its pipes"
            );
        }
    }
    assert_eq!(world.running().len(), 16);

    // That stays so if they have to start again for another reason.
    world.end("files", PANICKED);
    init.step();
    world.check(&init);
    assert_eq!(world.running().len(), 16);
}

#[test]
fn slow_crashes_and_a_shell_that_wants_to_end_do_not_count() {
    let (world, mut init) = started();
    for _ in 0..20 {
        world.end("shell/3", 0);
        init.step();
        world.end("shell/3", 7);
        init.step();
        // What `exit 101` gives, or `exit` after a tool that has panicked.
        world.end("shell/3", 101);
        init.step();
        world.time.set(world.time.get() + 15_000);
        world.end("clock", PANICKED);
        init.step();
        world.check(&init);
        assert_eq!(world.running().len(), 17);
    }
}

#[test]
fn a_program_that_crashes_at_once_does_not_keep_init_busy() {
    for name in ALL {
        let world = World::new(Some(screen()));
        {
            let mut notes = world.notes.borrow_mut();
            notes.broken.insert(name.to_owned(), u32::MAX);
            notes.may_lack_disk = ["disk", "pci"].contains(&name);
        }
        let mut init = world.init(archive(""));
        for _ in 0..10 {
            init.step();
            // Those that have only been started can end now.
            world.clone().settle(1);
        }
        world.check(&init);
        let missing: &[&str] = match name {
            "files" => &["files", "shell/1", "shell/2", "shell/3", "shell/4"],
            "pci" => &["disk", "pci"],
            "keyboard" | "screen" => &[
                "screen",
                "shell/1",
                "shell/2",
                "shell/3",
                "shell/4",
                "terminal/1",
                "terminal/2",
                "terminal/3",
                "terminal/4",
            ],
            "terminal/1" => &["shell/1", "terminal/1"],
            "terminal/2" => &["shell/2", "terminal/2"],
            "terminal/3" => &["shell/3", "terminal/3"],
            "terminal/4" => &["shell/4", "terminal/4"],
            other => &[other],
        };
        let running = world.running();
        for other in ALL {
            let is_missing = missing.contains(&other) || other == name;
            assert_eq!(running.contains_key(other), !is_missing, "{name}: {other}");
        }
    }
}

#[test]
fn a_program_that_fails_twice_at_first_runs_in_the_end() {
    for name in ALL {
        let world = World::new(Some(screen()));
        world.notes.borrow_mut().broken.insert(name.to_owned(), 2);
        let mut init = world.init(archive(""));
        for _ in 0..10 {
            init.step();
            // Those that have only been started can end now.
            world.clone().settle(1);
        }
        world.check(&init);
        assert!(world.running().keys().eq(ALL.iter()), "{name}");
    }
}

#[test]
fn without_a_screen_there_are_no_terminals() {
    let world = World::new(None);
    let mut init = world.init(archive(""));
    init.step();
    assert!(
        world
            .running()
            .keys()
            .eq(["clock", "disk", "files", "log", "pci", "pipes", "power"])
    );
    let line = "init: there is no screen, so there are no terminals\n";
    assert_eq!(world.notes.borrow().log, line);
}

#[test]
fn a_missing_file_is_in_the_log() {
    let world = World::new(Some(screen()));
    let mut init = world.init(archive("power"));
    init.step();
    world.check(&init);
    assert_eq!(world.running().len(), 16);
    let log = &world.notes.borrow().log;
    assert!(log.contains("init: ERROR cannot start power: its file is missing\n"));
    assert!(log.contains("power crashes too often"));
}

#[test]
fn nothing_is_left_of_a_program_that_cannot_be_prepared() {
    // How many requests a start takes.
    let world = World::new(Some(screen()));
    let mut init = world.init(archive(""));
    let first = world.root.server().requests().len();
    init.step();
    let count = world.root.server().requests().len() - first;
    for refused in 0..count {
        let world = World::new(Some(screen()));
        let mut init = world.init(archive(""));
        let mut root = world.root.server();
        root.refuse_program_after(ProgramNumber::INIT, refused, Error::OutOfMemory);
        drop(root);
        for _ in 0..3 {
            init.step();
        }
        world.check(&init);
        assert!(world.running().keys().eq(ALL.iter()), "{refused}");
        assert_eq!(world.root.server().created(), 17, "{refused}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(60))]

    /// Several programs end between two looks, at any time.
    #[test]
    fn whatever_ends_everything_runs_again(
        rounds in prop::collection::vec(prop::collection::vec(0..ALL.len(), 0..5), 1..12),
    ) {
        let (world, mut init) = started();
        for round in rounds {
            // Never often enough to give up.
            world.time.set(world.time.get() + 60_000);
            for index in round {
                if world.running().contains_key(ALL[index]) {
                    world.end(ALL[index], PANICKED);
                }
            }
            init.step();
            world.check(&init);
            prop_assert!(world.running().keys().eq(ALL.iter()));
            prop_assert_eq!(world.root.server().created(), 17);
        }
    }
}

/// The log server and another program end together, and the next log server ends at once.
#[test]
fn no_message_is_lost_when_the_log_server_ends_twice() {
    let (world, mut init) = started();
    world.notes.borrow_mut().broken.insert("log".to_owned(), 1);
    world.end("log", PANICKED);
    world.end("terminal/2", PANICKED);
    for _ in 0..5 {
        init.step();
        world.clone().settle(1);
    }
    world.check(&init);
    let log = &world.notes.borrow().log;
    assert!(log.contains("terminal/2 has ended with 357"), "{log}");
}

/// The file server keeps at most 64 admissions for `init`.
#[test]
fn a_failed_start_leaves_no_admission() {
    for refused in 2..40 {
        let (world, mut init) = started();
        for _ in 0..70 {
            world.time.set(world.time.get() + 60_000);
            world.end("shell/1", 0);
            let mut server = world.root.server();
            server.refuse_program_after(ProgramNumber::INIT, refused, Error::OutOfMemory);
            drop(server);
            init.step();
        }
        let log = &world.notes.borrow().log;
        assert!(world.running().contains_key("shell/1"), "{refused}: {log}");
    }
}
