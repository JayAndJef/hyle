//! Tests of the process server against `docs/spec/process-server.md`.
//!
//! [`World`] plays the loop of the root program. It names all programs by their numbers,
//! and sees only answers and what the kernel has. After every message and every step,
//! [`World::check`] looks whether something is left of a program that should be gone.
//!
//! **Only `library.rs` knows the names and signatures of the real process server.**

mod becoming;
mod connecting;
mod copies;
mod copy_model;
mod copy_sequences;
mod creating;
mod device_pages;
mod devices;
mod ending;
mod families;
mod hearing;
mod interrupts;
mod kernel_facts;
mod library;
mod limits;
mod looking;
mod messages;
mod mistakes;
mod model;
mod more_ports;
mod ports;
mod sequences;
mod sharing;
mod signals;
mod steps;
mod subject;
mod time;
mod tiny;
mod trust;

use std::boxed::Box;
use std::collections::{BTreeMap, BTreeSet};
use std::vec::Vec;

use protocol::memory::{
    Access, Address, DeviceAccess, DeviceAddress, DeviceRange, Limit, PAGE_SIZE, Pages, Range,
};
use protocol::memory::{PIECE_PAGES, Place, Request as MemoryRequest};
use protocol::programs::{
    Amount, Answer, ClockRate, Colour, Ending, Interrupt, LAST_SLOT, ObjectKind, PciArea,
    Permission, PortRange, PowerOff, Priority, Recipients, Request, Screen, Signal, SignalSet,
    StartAddress,
};
use protocol::{
    Badge, Error, Failure, Message, Name, ProgramNumber, ThreadNumber, TypedAnswer, TypedRequest,
    pci,
};

use subject::{Arrived, Computer, Event, Given, Seen, Subject};

/// The root program with everything around it.
#[derive(Debug)]
struct World<'a> {
    subject: Box<dyn Subject + 'a>,
    computer: Computer,
    /// The programs with a request that has no answer yet.
    open: BTreeSet<u64>,
    /// The answers of the last message or step, by program, with what came along.
    last: BTreeMap<u64, (Message, Option<Given>)>,
    /// What has happened with the last message or step.
    events: Vec<Event>,
    /// Whether endings are finished after every message. Otherwise a test calls
    /// [`step`](Self::step) itself.
    is_patient: bool,
    /// Whether [`check`](Self::check) does something. Without it, tests with many programs
    /// are faster.
    is_checked: bool,
    next_notification: u64,
}

/// The size of the archive in all tests: 3 Pages, the last one not full.
const ARCHIVE: u64 = 0x2001;

/// What counts for `init` alone: 80, the archive, and three PageTables for it.
const INIT_PAGES: u64 = 80 + 3 + 6;

/// Where programs start in all tests.
const START: u64 = 0x40_1000;

/// RAM for about 40 programs, and places for 64. The notes about each place take about
/// 13 KiB, and those of single tests are never freed.
const COMPUTER: Computer = Computer {
    places: 64,
    ..computer(3600, 128 * 80 + 79)
};

/// The screen of the example of `screen`.
const SCREEN: Screen = Screen {
    address: 0x8000_0000,
    width: 1280,
    height: 800,
    row_size: 5120,
    bits_per_pixel: 32,
    red: Colour { shift: 16, size: 8 },
    green: Colour { shift: 8, size: 8 },
    blue: Colour { shift: 0, size: 8 },
};

const CLOCK: ClockRate = ClockRate {
    per_second: 3_000_000_000,
    is_steady: true,
};

/// The settings of the PCI devices: 64 buses, from bus 2 on.
const PCI: PciArea = PciArea {
    address: DeviceAddress::new(0xb000_0000).unwrap(),
    first_bus: 2,
    bus_count: 64,
};

/// How the computer switches off. All six numbers differ.
const POWER_OFF: PowerOff = PowerOff {
    control_a: 0x1804,
    kind_a: 7,
    control_b: 0x1904,
    kind_b: 5,
    command: 0xb2,
    enable: 0xf0,
};

/// The disk from which Hyle has started. All 16 bytes differ.
const BOOT_DISK: [u64; 2] = [0x1716_1514_1312_1110, 0x2726_2524_2322_2120];

/// What the kernel has written: 1,003 different bytes in a row, so the last part is short.
const TEXT: &[u8] = &{
    let mut text = [0; 1_003];
    let mut index = 0;
    while index < text.len() {
        // From `!` to `y`. No two parts of 24 bytes are the same.
        text[index] = b'!' + ((index + index / 89) % 89) as u8;
        index += 1;
    }
    text
};

/// The device memory of all tests: small Untypeds and a hole in the first MiB, a large one
/// with the screen, and one at the end of all addresses.
const DEVICES: &[(u64, u64)] = &[
    (0xa_0000, 17),
    (0xc_0000, 12),
    (0xc_2000, 13),
    (0xe_0000, 17),
    (0x10_0000, 20),
    (0x8000_0000, 28),
    ((1 << 47) - (1 << 30), 30),
];

/// Returns a computer on which the programs can use so many Pages together, and the kernel
/// has given so many to the root program.
const fn computer(pages: u64, given: u64) -> Computer {
    let places = if given / 80 < 4096 { given / 80 } else { 4096 };
    Computer {
        pages,
        given,
        places,
        avx512: false,
        protects: true,
        devices: DEVICES,
        screen: Some(SCREEN),
        clock: CLOCK,
        pci: Some(PCI),
        power_off: Some(POWER_OFF),
        boot_disk: BOOT_DISK,
        kernel_text: TEXT,
        iommu: None,
    }
}

fn number(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

fn create(limit: u64, priority: u64) -> Request {
    Request::Create {
        limit: Limit::new(limit).unwrap(),
        priority: Priority::new(priority).unwrap(),
        avx512: false,
    }
}

fn allow(program: u64, permission: Permission, text: &str) -> Request {
    Request::Allow {
        program: ProgramNumber::new(program),
        permission,
        name: name(text),
    }
}

fn begin(program: u64) -> Request {
    Request::Begin {
        program,
        start: StartAddress::new(START).unwrap(),
        argument: 7,
    }
}

fn stop(program: u64) -> Request {
    Request::Stop { program }
}

fn wait(program: u64) -> Request {
    Request::Wait {
        program: core::num::NonZeroU64::new(program),
    }
}

fn watch(program: u64) -> Request {
    Request::Watch { program }
}

fn unwatch(program: u64) -> Request {
    Request::Unwatch { program }
}

fn give_ports(program: u64, first: u64, count: u64) -> Request {
    Request::GivePorts {
        program,
        ports: PortRange::new(first, count).unwrap(),
    }
}

fn give_more_ports(program: u64, first: u64, count: u64) -> Request {
    Request::GiveMorePorts {
        program,
        ports: PortRange::new(first, count).unwrap(),
    }
}

fn give_interrupt(program: u64, interrupt: u64) -> Request {
    Request::GiveInterrupt {
        program,
        interrupt: Interrupt::new(interrupt).unwrap(),
    }
}

fn give_share(program: u64, amount: u64) -> Request {
    Request::GiveShare {
        program,
        amount: Amount::new(amount).unwrap(),
    }
}

fn device_range(address: u64, pages: u64) -> DeviceRange {
    DeviceRange::new(DeviceAddress::new(address).unwrap(), pages).unwrap()
}

fn give_memory(program: u64, address: u64, pages: u64) -> Request {
    Request::GiveMemory {
        program,
        range: device_range(address, pages),
    }
}

/// Asks for device memory at an address, or at any if that is 0.
fn map_device(physical: u64, pages: u64, access: DeviceAccess, address: u64) -> MemoryRequest {
    let pages = Pages::new(pages).unwrap();
    MemoryRequest::MapDevice {
        device: DeviceAddress::new(physical).unwrap(),
        access,
        place: match address {
            0 => Place::Any(pages),
            _ => Place::At(Range::new(Address::new(address).unwrap(), pages).unwrap()),
        },
    }
}

fn unmap(address: u64, pages: u64) -> MemoryRequest {
    let (address, pages) = (Address::new(address).unwrap(), Pages::new(pages).unwrap());
    MemoryRequest::Unmap {
        range: Range::new(address, pages).unwrap(),
    }
}

/// Asks for RAM for a device at an address, or at any if that is 0.
fn device_pages(pages: u64, address: u64) -> MemoryRequest {
    let pages = Pages::new(pages).unwrap();
    MemoryRequest::DevicePages {
        place: match address {
            0 => Place::Any(pages),
            _ => Place::At(Range::new(Address::new(address).unwrap(), pages).unwrap()),
        },
    }
}

/// Makes a program the driver of a device that nobody else gets in these tests.
fn give_device(program: u64) -> Request {
    give_device_at(program, 0x100 + u16::try_from(program).unwrap())
}

fn give_device_at(program: u64, device: u16) -> Request {
    Request::GiveDevice {
        program,
        place: pci::Place(device),
    }
}

fn device_is_off(program: u64) -> Request {
    Request::DeviceIsOff { program }
}

fn set_name(program: u64, text: &str) -> Request {
    Request::SetName {
        program,
        name: name(text),
    }
}

fn allow_inspect(program: u64) -> Request {
    Request::AllowInspect { program }
}

fn offer(text: &str) -> Request {
    Request::Offer { name: name(text) }
}

fn connect(text: &str) -> Request {
    Request::Connect { name: name(text) }
}

fn connect_later(text: &str) -> Request {
    Request::ConnectLater { name: name(text) }
}

fn allow_copies(program: u64) -> Request {
    Request::AllowCopies { program }
}

fn mark_untrusted(program: u64) -> Request {
    Request::MarkUntrusted { program }
}

fn create_here(priority: u64) -> Request {
    Request::CreateHere {
        priority: Priority::new(priority).unwrap(),
        avx512: false,
    }
}

/// Goes on with a copy, at the address from the last answer.
fn copy_on(copy: u64, next: u64) -> Request {
    Request::Copy {
        begun: Some((core::num::NonZeroU64::new(copy).unwrap(), next)),
    }
}

/// Asks for `become`, with the same start and argument as [`begin`].
fn become_new(program: u64, signals: &[u64]) -> Request {
    Request::Become {
        program,
        start: StartAddress::new(START).unwrap(),
        argument: 7,
        signals: set_of(signals),
    }
}

fn wait_now(program: u64) -> Request {
    Request::WaitNow {
        program: core::num::NonZeroU64::new(program),
        keep: false,
    }
}

/// Returns the set of signals with these numbers.
fn set_of(signals: &[u64]) -> SignalSet {
    let signals = signals.iter().map(|signal| Signal::new(*signal).unwrap());
    signals.fold(SignalSet::EMPTY, SignalSet::with)
}

/// Says which signals a new program handles, or for 0 the caller.
fn handle(program: u64, signals: &[u64]) -> Request {
    Request::Handle {
        signals: set_of(signals),
        program: core::num::NonZeroU64::new(program),
    }
}

/// Sends a signal, or for 0 none.
fn send_signal(to: Recipients, signal: u64) -> Request {
    Request::SendSignal {
        to,
        signal: Signal::new(signal),
    }
}

fn next_signal(of: &[u64]) -> Request {
    Request::NextSignal { of: set_of(of) }
}

fn set_group(program: u64, group: u64) -> Request {
    Request::SetGroup {
        program: core::num::NonZeroU64::new(program),
        group: core::num::NonZeroU64::new(group),
    }
}

fn group_of(program: u64) -> Request {
    Request::GroupOf {
        program: core::num::NonZeroU64::new(program),
    }
}

fn map(pages: u64) -> MemoryRequest {
    MemoryRequest::Map {
        place: Place::Any(Pages::new(pages).unwrap()),
        access: Access::ReadWrite,
    }
}

fn map_at(address: u64, pages: u64, access: Access) -> MemoryRequest {
    let (address, pages) = (Address::new(address).unwrap(), Pages::new(pages).unwrap());
    MemoryRequest::Map {
        place: Place::At(Range::new(address, pages).unwrap()),
        access,
    }
}

/// Begins a copy of the caller.
const COPY: Request = Request::Copy { begun: None };

const NOTIFICATION: Request = Request::Make {
    kind: ObjectKind::Notification,
};

const LISTEN: Request = Request::Listen {
    notification: LAST_SLOT,
};

const EXIT: Request = Request::Exit { code: 0 };

impl World<'static> {
    /// Starts the root program without `init`.
    fn empty(computer: Computer) -> Self {
        Self::around(library::start(computer), computer)
    }

    /// Starts `init` too.
    fn on(computer: Computer) -> Self {
        let mut world = Self::empty(computer);
        world.boot();
        world
    }

    /// Starts `init` on [`COMPUTER`].
    fn new() -> Self {
        Self::on(COMPUTER)
    }

    /// The same as [`new`](Self::new), but the test does the steps.
    fn in_steps() -> Self {
        Self::in_steps_on(COMPUTER)
    }

    /// The same, on another computer.
    fn in_steps_on(computer: Computer) -> Self {
        let mut world = Self::on(computer);
        world.is_patient = false;
        world
    }
}

impl<'a> World<'a> {
    fn around(subject: Box<dyn Subject + 'a>, computer: Computer) -> Self {
        Self {
            subject,
            computer,
            open: BTreeSet::new(),
            last: BTreeMap::new(),
            events: Vec::new(),
            is_patient: true,
            is_checked: true,
            next_notification: 0,
        }
    }

    fn boot(&mut self) {
        let given = self.computer.given;
        self.subject.create_init(given, ARCHIVE).unwrap();
        self.subject.begin_init(START, ARCHIVE).unwrap();
        self.subject.events();
        self.check(true);
    }

    /// Passes one message to the process server, as the loop does. A patient world also
    /// does all steps after it.
    fn handle(&mut self, badge: Badge, message: Message, arrived: Option<Arrived>) {
        self.start_over();
        self.pass(badge, message, arrived);
        if self.is_patient {
            self.finish_steps();
        }
    }

    fn start_over(&mut self) {
        self.last.clear();
        self.events.clear();
    }

    fn pass(&mut self, badge: Badge, mut message: Message, arrived: Option<Arrived>) {
        message.capability = arrived.map(|_| LAST_SLOT);
        if let Badge::Request(program) = badge {
            // If an older one was kept, nobody waits for that any more.
            self.open.insert(program.get());
        }
        self.subject.handle(badge, &message, arrived);
        self.take_events();
        self.check(false);
    }

    /// Does one step, and returns whether there may be more.
    fn step(&mut self) -> bool {
        self.start_over();
        self.step_on()
    }

    /// Does one step, and keeps what has happened before.
    fn step_on(&mut self) -> bool {
        let has_more = self.subject.step();
        self.take_events();
        self.check(!has_more);
        has_more
    }

    /// Does steps until none is left. Returns how many there were.
    fn settle(&mut self) -> u64 {
        self.start_over();
        self.finish_steps()
    }

    fn finish_steps(&mut self) -> u64 {
        let mut count = 1;
        while self.step_on() {
            count += 1;
            assert!(count < 1_000_000, "the steps never end");
        }
        count
    }

    /// Sorts what has happened.
    fn take_events(&mut self) {
        for event in self.subject.events() {
            if let Event::Answer(program, answer, given) = event {
                assert!(self.open.remove(&program), "{program} does not wait");
                assert_eq!(answer.capability, None, "the library knows no slots");
                let older = self.last.insert(program, (answer, given));
                assert_eq!(older, None, "{program} gets two answers");
            }
            self.events.push(event);
        }
    }

    fn seen(&self) -> Seen {
        self.subject.seen()
    }

    /// Which Notifications were signalled, in this order.
    fn signals(&self) -> Vec<u64> {
        let events = self.events.iter();
        let signals = events.filter_map(|event| match event {
            Event::Signal { notification, .. } => Some(*notification),
            _ => None,
        });
        signals.collect()
    }

    /// Which Threads continue after a fault.
    fn resumed(&self) -> Vec<u64> {
        let events = self.events.iter();
        let resumed = events.filter_map(|event| match event {
            Event::Resume(program) => Some(*program),
            _ => None,
        });
        resumed.collect()
    }

    /// Which Threads were destroyed, in this order.
    fn stopped(&self) -> Vec<u64> {
        let events = self.events.iter();
        let stopped = events.filter_map(|event| match event {
            Event::StopThread(program) => Some(*program),
            _ => None,
        });
        stopped.collect()
    }

    /// Returns the answer that this program has got to `request` with the last message, or
    /// `None` if it has got none.
    fn answer_to(&self, program: u64, request: &Request) -> Option<Result<Answer, Error>> {
        let (mut message, given) = *self.last.get(&program)?;
        message.capability = given.map(|_| LAST_SLOT);
        Some(match Answer::decode(request, &message) {
            Ok(answer) => Ok(answer),
            Err(Failure::Error(error)) => Err(error),
            Err(Failure::Malformed) => panic!("{message:?} is no answer to {request:?}"),
        })
    }

    /// Returns what this program has got along with its last answer.
    fn given(&self, program: u64) -> Option<Given> {
        self.last.get(&program)?.1
    }

    /// Sends a request without a capability. Returns its answer, if one comes at once.
    fn ask(&mut self, program: u64, request: Request) -> Option<Result<Answer, Error>> {
        self.handle(Badge::Request(number(program)), request.encode(), None);
        self.answer_to(program, &request)
    }

    /// Sends a request that has to fail.
    fn refused(&mut self, program: u64, request: Request) -> Error {
        let before = (self.subject.notes(), self.seen());
        let error = self.ask(program, request).expect("an answer").unwrap_err();
        let after = (self.subject.notes(), self.seen());
        assert_eq!(before, after, "a request that fails changes nothing");
        assert_eq!(self.events.len(), 1, "only the answer");
        error
    }

    /// Sends a request that has to succeed at once.
    fn ok(&mut self, program: u64, request: Request) -> Answer {
        self.ask(program, request).expect("an answer").unwrap()
    }

    /// Sends a request that has to wait.
    fn kept(&mut self, program: u64, request: Request) {
        assert_eq!(self.ask(program, request), None);
        assert!(self.last.is_empty());
    }

    /// Sends any words with any label, and returns the answer.
    fn send(&mut self, program: u64, label: u64, words: [u64; 4]) -> Message {
        let message = Message {
            label,
            words,
            capability: None,
        };
        self.handle(Badge::Request(number(program)), message, None);
        self.last[&program].0
    }

    /// Sends a request to the memory server, and returns the words of the answer.
    fn memory(&mut self, program: u64, request: MemoryRequest) -> Result<[u64; 4], Error> {
        let message = request.encode();
        let answer = self.send(program, message.label, message.words);
        match Error::decode(&answer) {
            Some(error) => Err(error),
            None => Ok(answer.words),
        }
    }

    /// How many Pages count for a program, and how many of them for programs that it has
    /// created.
    fn usage(&mut self, program: u64) -> (u64, u64) {
        let [used, limit, given, zero] = self.memory(program, MemoryRequest::Usage).unwrap();
        assert!(80 + given <= used && used <= limit && zero == 0);
        (used, given)
    }

    /// Makes a new program with this limit and priority 10, and returns its number.
    fn child_with(&mut self, creator: u64, limit: u64) -> u64 {
        match self.ok(creator, create(limit, 10)) {
            Answer::Create { program } => program.get(),
            other => panic!("{other:?}"),
        }
    }

    /// The same, and starts it.
    fn spawn_with(&mut self, creator: u64, limit: u64) -> u64 {
        let program = self.child_with(creator, limit);
        self.ok(creator, begin(program));
        program
    }

    /// Sends `listen` with a new Notification that belongs to `owner`.
    fn listen_with(&mut self, program: u64, owner: u64) -> u64 {
        self.next_notification += 1;
        let notification = self.next_notification;
        self.subject.own(notification, owner);
        self.listen(program, Some(Arrived::Notification(notification)))
            .unwrap();
        notification
    }

    fn listen(&mut self, program: u64, arrived: Option<Arrived>) -> Result<Answer, Error> {
        self.handle(Badge::Request(number(program)), LISTEN.encode(), arrived);
        self.answer_to(program, &LISTEN).unwrap()
    }

    /// Lets a program cause a fault, with the four words of the kernel's message.
    fn fault(&mut self, program: u64, words: [u64; 4]) {
        let badge = Badge::Fault {
            program: number(program),
            thread: ThreadNumber::default(),
        };
        let message = Message {
            label: 0xfa17,
            words,
            capability: None,
        };
        self.handle(badge, message, None);
    }

    /// Lets a program crash in a way that nobody can repair.
    fn crash(&mut self, program: u64) {
        self.fault(program, [6, 0, 0, START]);
    }

    /// Lets a program end by itself.
    fn exit(&mut self, program: u64, code: u64) {
        let answer = self.ask(program, Request::Exit { code });
        // Nobody but a borrower of the capability can see it.
        assert_eq!(answer, Some(Err(Error::Gone)));
    }

    /// The same, with 100 Pages.
    fn child(&mut self, creator: u64) -> u64 {
        self.child_with(creator, 100)
    }

    /// Makes a program that may do this, and starts it.
    fn spawn(&mut self, creator: u64, names: &[(Permission, &str)]) -> u64 {
        self.spawn_large(creator, 100, names)
    }

    /// The same, with this limit.
    fn spawn_large(&mut self, creator: u64, limit: u64, names: &[(Permission, &str)]) -> u64 {
        let program = self.child_with(creator, limit);
        for (permission, text) in names {
            self.ok(creator, allow(program, *permission, text));
        }
        self.ok(creator, begin(program));
        program
    }

    /// Makes a server that offers `text`, and returns its number.
    fn server(&mut self, text: &str) -> u64 {
        let server = self.spawn(1, &[(Permission::Offer, text)]);
        self.ok(server, offer(text));
        server
    }

    /// Makes a client that is connected to `text`, and returns its number.
    fn client(&mut self, text: &str) -> u64 {
        let client = self.spawn(1, &[(Permission::Connect, text)]);
        self.ok(client, connect(text));
        client
    }

    /// Makes a program of `init` that may copy itself, and starts it.
    fn unix(&mut self, limit: u64) -> u64 {
        self.unix_with(limit, &[])
    }

    /// The same, for one that may do this too.
    fn unix_with(&mut self, limit: u64, names: &[(Permission, &str)]) -> u64 {
        let program = self.child_with(1, limit);
        for (permission, text) in names {
            self.ok(1, allow(program, *permission, text));
        }
        self.ok(1, allow_copies(program));
        self.ok(1, begin(program));
        program
    }

    /// Sends one `copy`, and returns the number of the copy and the next address, or 0.
    fn copy_part(&mut self, program: u64, request: Request) -> (u64, u64) {
        match self.ok(program, request) {
            Answer::Copy { program, next } => {
                (program.get(), next.map_or(0, core::num::NonZero::get))
            }
            other => panic!("{other:?}"),
        }
    }

    /// Makes a whole copy of a program, which does not run yet.
    fn copy(&mut self, program: u64) -> u64 {
        let (copy, mut next) = self.copy_part(program, COPY);
        while next != 0 {
            let (same, after) = self.copy_part(program, copy_on(copy, next));
            assert_eq!(same, copy);
            assert!(after == 0 || after > next, "it goes back");
            next = after;
        }
        copy
    }

    /// The same, and starts it.
    fn fork(&mut self, program: u64) -> u64 {
        let copy = self.copy(program);
        self.ok(program, begin(copy));
        copy
    }

    /// Makes an empty program in the pot of the caller.
    fn here(&mut self, program: u64) -> u64 {
        match self.ok(program, create_here(0)) {
            Answer::CreateHere { program } => program.get(),
            other => panic!("{other:?}"),
        }
    }

    /// Asks for `become`, which has to succeed. A patient world also does all of its steps.
    fn replace(&mut self, program: u64, new: u64, signals: &[u64]) {
        let answer = self.ask(program, become_new(new, signals));
        // Nobody but a borrower of the capability can see it.
        assert_eq!(answer, Some(Err(Error::Gone)));
    }

    /// Lets a program map so many Pages, and returns where.
    fn map(&mut self, program: u64, pages: u64) -> u64 {
        self.memory(program, map(pages)).unwrap()[0]
    }

    /// Lets a program use an address, with a fault if it needs one. Returns whether it goes on.
    fn reach(&mut self, program: u64, address: u64, access: Access) -> bool {
        if self.subject.can_reach(program, address, access) {
            return true;
        }
        let code = match access {
            Access::Read => 4,
            Access::ReadWrite => 6,
            Access::ReadExecute => 0x14,
        };
        self.fault(program, [14, address, code, START]);
        let goes_on = self.resumed() == [program];
        assert_eq!(goes_on, self.subject.can_reach(program, address, access));
        goes_on
    }

    /// Lets a program write to the start of a Page.
    fn put(&mut self, program: u64, address: u64, value: u64) {
        assert!(self.reach(program, address, Access::ReadWrite));
        assert!(self.subject.write(program, address, value));
    }

    /// What a program finds at the start of a Page.
    fn get(&mut self, program: u64, address: u64) -> u64 {
        assert!(self.reach(program, address, Access::Read));
        self.subject.read(program, address).unwrap()
    }

    /// The state and the Pages of a program, and its creator, as `next_program` says. `None` if
    /// there is no such program.
    fn note(&mut self, program: u64) -> Option<[u64; 3]> {
        let [found, state, pages, creator] = self.send(1, 0x2_0026, [program - 1, 0, 0, 0]).words;
        (found == program).then_some([state, pages, creator])
    }

    /// Whether a program is untrusted. The kernel and the answer have to agree.
    fn is_marked(&mut self, program: u64) -> bool {
        let answer = self.send(1, 0x2_0033, [program, 0, 0, 0]);
        assert_eq!(answer.label, 0, "{program}");
        let is_marked = answer.words == [1, 0, 0, 0];
        if let Some(thread) = self.seen().threads.get(&program) {
            assert_eq!(thread.is_untrusted, is_marked, "{program}");
        }
        is_marked
    }

    /// Sends a signal to one program, which has to be there.
    fn signal_to(&mut self, from: u64, to: u64, signal: u64) {
        let answer = self.ok(from, send_signal(Recipients::Program(to), signal));
        assert_eq!(answer, Answer::SendSignal { programs: 1 });
    }

    /// Returns all signals that wait for a program, without taking any.
    fn waiting(&mut self, program: u64) -> SignalSet {
        match self.ok(program, next_signal(&[])) {
            Answer::NextSignal {
                signal: None,
                others,
            } => others,
            other => panic!("{other:?}"),
        }
    }

    /// Returns the group of a program, and the first program of its pot.
    fn group(&mut self, who: u64, program: u64) -> (u64, u64) {
        match self.ok(who, group_of(program)) {
            Answer::GroupOf { group, first } => (group.get(), first.get()),
            other => panic!("{other:?}"),
        }
    }

    /// Takes the result of a program that has ended, with `wait_now`.
    fn how(&mut self, creator: u64, program: u64) -> Ending {
        match self.ok(creator, wait_now(program)) {
            Answer::WaitNow {
                program: found,
                ending,
            } => {
                assert_eq!(found.get(), program);
                ending
            }
            other => panic!("{other:?}"),
        }
    }

    /// Takes the answer to `wait` apart.
    fn result(&self, program: u64, request: &Request) -> (u64, Ending) {
        match self.answer_to(program, request) {
            Some(Ok(Answer::Wait { program, ending })) => (program.get(), ending),
            other => panic!("{other:?}"),
        }
    }

    /// Asks for all news.
    fn news(&mut self, program: u64) -> Vec<u64> {
        let mut news = Vec::new();
        while let Answer::NextGone {
            program: Some(ended),
        } = self.ok(program, Request::NextGone)
        {
            assert!(news.len() < 256, "a program is returned twice");
            news.push(ended.get());
        }
        news
    }

    /// Checks everything that has to hold between two messages. `is_settled` is whether no
    /// step is left.
    fn check(&self, is_settled: bool) {
        if !self.is_checked {
            return;
        }
        self.subject.check(is_settled);
        let seen = self.seen();
        // What a program has goes in this order.
        let threads: BTreeSet<u64> = seen.threads.keys().copied().collect();
        assert!(threads.is_subset(&seen.roots), "{seen:?}");
        assert!(seen.roots.is_subset(&seen.endpoints), "{seen:?}");
        assert!(seen.endpoints.is_subset(&seen.memory), "{seen:?}");
        for (client, server) in &seen.connections {
            assert!(seen.endpoints.contains(client) && seen.endpoints.contains(server));
        }
        let small = seen.objects.keys().chain(seen.kept.keys());
        for number in small.chain(seen.ports.keys()).chain(seen.interrupts.keys()) {
            assert!(seen.endpoints.contains(number), "{number} is gone");
        }
        for (number, more) in &seen.more_ports {
            assert!(seen.endpoints.contains(number), "{number} is gone");
            assert!((1..=3).contains(&more.len()), "{number} has {more:?}");
        }
        // No Page of a device is mapped twice, and what is mapped belongs to somebody.
        let pages = seen.devices.values().flatten();
        let physical: BTreeSet<u64> = pages.clone().map(|(_, physical, _)| *physical).collect();
        assert_eq!(physical.len(), pages.count(), "a Page is mapped twice");
        let owners: BTreeSet<u64> = seen.devices.keys().copied().collect();
        assert!(owners.is_subset(&seen.memory), "{owners:?}");
        let pieces = physical.iter().map(|at| at / (PIECE_PAGES * PAGE_SIZE));
        let pieces = pieces.collect::<BTreeSet<_>>().len();
        assert_eq!(seen.device_pieces, u64::try_from(pieces).unwrap());
        // A kept request gets its answer as soon as the Thread is gone.
        assert!(self.open.is_subset(&threads), "somebody waits for ever");
        if is_settled {
            assert_eq!(threads, seen.memory, "somebody is only half gone");
            // Nobody is left after the end of `init`.
            let is_over = self.subject.init_ending().is_some();
            assert!(!is_over || seen.memory.is_empty());
        }
        assert!(seen.free <= self.computer.pages);
    }
}
