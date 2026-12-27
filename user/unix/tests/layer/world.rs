//! What is around the program under test: the servers, the time, and other programs.
//!
//! Everything stays until all tests are over, because the parts know each other.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::rc::Rc;

use ::terminal::{Display, TerminalServer};
use abi::SlotName;
use clock::{ClockServer, Device, TIMER};
use files::FileServer;
use pipes::PipeServer;
use protocol::files::{Create, How, Moment};
use protocol::keyboard::{Key, KeyCode};
use protocol::programs::{self, ClockRate, Recipients, Signal, StartAddress};
use protocol::screen::Cell as ScreenCell;
use protocol::terminal::{self, Size};
use protocol::{Error, Failure, Message, Name, ProgramNumber, memory};
use runtime::files::Files;
use runtime::kernel::Received;
use runtime::links::Links;
use runtime::root::Root;
use runtime::server::Server;
use runtime::slots::FreeSlots;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Network, Node, Reachable, StandIn};
use runtime::streams::Stream;
use unix::layer::{HandlerCall, Machine};
use unix::programs::Forked;

/// The number of the program under test.
pub const PROGRAM: u64 = 12;

/// The numbers of the servers `files`, `pipes`, `clock` and `terminal/1`.
const SERVERS: [u64; 4] = [2, 3, 4, 5];

/// The name of the terminal.
pub const TERMINAL: &str = "terminal/1";

/// Midnight on 28 June 2026, which the clock chip shows at the start, in seconds since 1970.
pub const START: u64 = 1_782_604_800;

/// What the counter of the processor shows at the start. It counts billionths of a second.
const FIRST: u64 = 77_000_000_000;

/// How many billionths of a second a thousandth has.
pub const MS: u64 = 1_000_000;

/// After so many waits, a test has gone round in circles.
const MOST_WAITS: usize = 20_000;

/// The same for steps of the program in one world.
const MOST_STEPS: usize = 1_000_000;

/// Something that happens while the program runs.
pub type Event = Box<dyn FnOnce()>;

/// The calls of a program.
pub type Calls = Node<'static, 'static>;

/// The calls of a server, which needs only the root program.
type Direct = Client<'static, RootStandIn>;

/// Keeps something until all tests are over.
pub fn keep<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

/// Returns a name of a service.
pub fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

/// Returns the number of a program.
pub fn number(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

/// The time on paper: the counter, and the timer of the kernel.
#[derive(Debug)]
pub struct Paper {
    /// What the counter shows.
    now: Cell<u64>,
    /// When the timer signals the clock server.
    end: Cell<Option<u64>>,
}

/// The way of the servers to the time.
#[derive(Clone, Copy, Debug)]
struct Chip(&'static Paper);

impl Device for Chip {
    fn read(&mut self, register: u8) -> u8 {
        // Digits of 4 bits, and 24 hours.
        match register {
            7 => 0x28,
            8 => 0x06,
            9 => 0x26,
            0x32 => 0x20,
            11 => 0x02,
            _ => 0,
        }
    }

    fn set_timer(&mut self, nanoseconds: u64) -> u64 {
        let now = self.0.now.get();
        self.0
            .end
            .set((nanoseconds > 0).then_some(now + nanoseconds));
        now
    }

    fn counter(&mut self) -> u64 {
        self.0.now.get()
    }
}

impl files::Clock for Chip {
    fn seconds(&mut self) -> u64 {
        self.now().seconds()
    }

    fn now(&mut self) -> Moment {
        let passed = self.0.now.get() - FIRST;
        let rest = u32::try_from(passed % 1_000_000_000).unwrap();
        Moment::new(START + passed / 1_000_000_000, rest).unwrap()
    }
}

/// The screen and the keyboard of the terminal. Nobody looks at the screen.
#[derive(Clone, Debug, Default)]
struct Desk(Rc<RefCell<VecDeque<Key>>>);

impl Display for Desk {
    fn size(&self) -> Size {
        Size {
            columns: 40,
            rows: 10,
        }
    }

    fn draw(&mut self, _: u64, _: u64, _: &[ScreenCell]) {}

    fn cursor(&mut self, _: u64, _: u64, _: bool) {}

    fn next_key(&mut self) -> Option<Key> {
        self.0.borrow_mut().pop_front()
    }
}

/// The way from a program to a server. It carries the Notification of the program over, and lets
/// events happen between two requests.
struct Door<S: 'static, const REPLIES: usize> {
    /// The server.
    server: &'static StandIn<S, REPLIES>,
    /// The world, once it is there.
    world: &'static Cell<Option<&'static World>>,
    /// Under which name the server knows the Notification of each program.
    notifications: RefCell<BTreeMap<u64, SlotName>>,
}

/// What the world needs of a [`Door`].
trait Way: Reachable {
    /// Returns how often the server has signalled a program.
    fn signals(&self, program: u64) -> u64;
}

impl<S: Server, const REPLIES: usize> Way for Door<S, REPLIES> {
    fn signals(&self, program: u64) -> u64 {
        let notifications = self.notifications.borrow();
        let known = notifications.get(&program);
        known.map_or(0, |known| self.server.signals(*known))
    }
}

impl<S: Server, const REPLIES: usize> Reachable for Door<S, REPLIES> {
    fn call(
        &self,
        client: ProgramNumber,
        mut request: Message,
        target: Option<SlotName>,
    ) -> Result<Received, abi::Error> {
        let world = self.world.get().filter(|_| client.get() == PROGRAM);
        if let Some(world) = world {
            world.step();
        }
        if request.capability.is_some() {
            // Each stand-in has its own capabilities.
            let mut notifications = self.notifications.borrow_mut();
            let own = notifications.entry(client.get());
            request.capability = Some(*own.or_insert_with(|| self.server.notification()));
        }
        let received = self.server.call(client, request, target);
        if let Some(world) = world {
            world.step();
        }
        received
    }

    fn tell_of_ends(&self) {
        self.server.tell_of_ends();
    }
}

/// What is known about the Notification of a program with a layer.
#[derive(Clone, Copy, Debug)]
struct Heard {
    /// Its capability at the root program.
    notification: SlotName,
    /// How many signals the program has used up.
    count: u64,
}

/// A handler for a signal.
type Handler = Rc<dyn Fn(&HandlerCall)>;

/// Everything around the program under test.
pub struct World {
    /// The root program.
    pub root: &'static StandIn<RootStandIn>,
    /// The way from each program to the servers.
    pub network: &'static Network<'static>,
    /// The ways to the servers.
    doors: RefCell<Vec<&'static dyn Way>>,
    /// The clock server, to pass on the signal of the timer.
    clock: Cell<&'static StandIn<ClockServer<Chip, Direct>>>,
    /// The terminal, to tell it of keys.
    terminal: &'static StandIn<TerminalServer<Desk, Direct>>,
    /// The keyboard.
    desk: Desk,
    /// The time.
    paper: &'static Paper,
    /// The connections of `init`.
    init: &'static Links<Calls>,
    /// The connections of all other programs without a layer.
    others: RefCell<BTreeMap<u64, &'static Links<Calls>>>,
    /// The lowest capability of the root program that can be a Notification of a program, and
    /// the first one that cannot.
    notifications: (u64, u64),
    /// The Notifications of programs with a layer.
    heard: RefCell<BTreeMap<u64, Heard>>,
    /// What happens later, with the time.
    later: RefCell<Vec<(u64, Event)>>,
    /// What happens after so many more steps of the program.
    at_step: RefCell<Option<(usize, Event)>>,
    /// How many steps there were.
    steps: Cell<usize>,
    /// Whether the program has waited before that.
    was_late: Cell<bool>,
    /// The handlers, by their addresses.
    handlers: RefCell<Vec<Handler>>,
    /// Which signals have been handled, in order.
    pub ran: RefCell<Vec<u64>>,
    /// How often the program has waited.
    pub waits: Cell<usize>,
    /// How long each look of the program at the counter takes, in billionths of a second.
    pub tick: Cell<u64>,
    /// Where the stack of the program seems to be.
    pub stack: Cell<u64>,
}

/// Leaves the program, because it has ended. Nobody in Hyle comes back from there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// It has called `exit` with this code.
    Exit(u64),
    /// The root program has ended it.
    Ended,
}

/// Leaves a handler as `longjmp` does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Jump;

/// Leaves all functions up to [`until_jump`], without running what comes behind them.
pub fn jump() -> ! {
    resume_unwind(Box::new(Jump))
}

/// Calls a function. Returns `None` if a handler has left it with [`jump`].
pub fn until_jump<T>(work: impl FnOnce() -> T) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(result) => Some(result),
        Err(payload) if payload.is::<Jump>() => None,
        Err(payload) => resume_unwind(payload),
    }
}

/// Calls a function in which the program has to end. Returns how.
pub fn until_end<T>(work: impl FnOnce() -> T) -> End {
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(_) => panic!("the program goes on"),
        Err(payload) => match payload.downcast::<End>() {
            Ok(end) => *end,
            Err(payload) => resume_unwind(payload),
        },
    }
}

impl World {
    /// Starts all servers, and makes the folders `/bin`, `/usr` and `/usr/bin`.
    pub fn new() -> &'static Self {
        let root = keep(StandIn::root());
        // The stand-in has made 400 capabilities before this one, and gives half of them away.
        let limit = root.notification().raw();
        let paper = keep(Paper {
            now: Cell::new(FIRST),
            end: Cell::new(None),
        });
        let [files, pipes, clock, terminal] =
            SERVERS.map(|server| Root::with_calls(root.client(server)));
        let files = FileServer::new(files, root.notification(), Chip(paper), 4_096).unwrap();
        let files = keep(StandIn::new(files));
        let pipes = PipeServer::new(pipes, root.notification()).unwrap();
        let pipes = keep(StandIn::<_, { pipes::REPLIES }>::with_replies(pipes));
        let rate = ClockRate {
            per_second: 1_000_000_000,
            is_steady: true,
        };
        let slots = FreeSlots::new();
        let clock = ClockServer::new(clock, root.notification(), slots, Chip(paper), rate);
        let clock = keep(StandIn::new(clock.unwrap()));
        let desk = Desk::default();
        let terminal = TerminalServer::new(terminal, root.notification(), desk.clone());
        let terminal = keep(StandIn::new(terminal.unwrap()));

        let known = keep(Cell::new(None));
        let doors: [&'static dyn Way; 4] = [
            door(files, known),
            door(pipes, known),
            door(clock, known),
            door(terminal, known),
        ];
        let network = keep(Network::new(root));
        for ((server, service), door) in SERVERS
            .into_iter()
            .zip(["files", "pipes", "clock", TERMINAL])
            .zip(doors)
        {
            network.add(server, name(service), door).unwrap();
        }
        let init = keep(Links::new(network.root(1)));
        let world = keep(Self {
            root,
            network,
            doors: RefCell::new(doors.into()),
            clock: Cell::new(clock),
            terminal,
            desk,
            paper,
            init,
            others: RefCell::default(),
            notifications: (limit - 400, limit),
            heard: RefCell::default(),
            later: RefCell::default(),
            at_step: RefCell::default(),
            steps: Cell::new(0),
            was_late: Cell::new(false),
            handlers: RefCell::default(),
            ran: RefCell::default(),
            waits: Cell::new(0),
            tick: Cell::new(0),
            stack: Cell::new(0x7000_0000),
        });
        known.set(Some(world));
        for folder in ["/bin", "/usr", "/usr/bin"] {
            // The first two can be there already.
            let _ = world.init_files().make_folder(folder);
        }
        world
    }

    /// Returns the files as `init` sees them, which may change everything.
    pub fn init_files(&self) -> Files<'static, Calls> {
        Files::new(self.init.get(name("files")).unwrap())
    }

    /// Puts a file into the tree, also into `/bin` or `/usr`.
    pub fn put(&self, path: &str, bytes: &[u8]) {
        let how = How::Write {
            also_read: false,
            append: false,
            create: Create::IfMissing,
            empty: true,
        };
        let opened = self.init_files().open(path, how).unwrap();
        opened.stream.write(bytes).unwrap();
        opened.stream.close().unwrap();
    }

    /// Lets a program see the whole tree, with `/home` as its current folder, and use both
    /// streams of the terminal.
    pub fn let_in(&self, program: u64) {
        let rights = protocol::files::Rights::ReadWrite;
        let files = self.init_files();
        files
            .let_into(number(program), "/", "/home", rights)
            .unwrap();
        let control = terminal::Request::Control {
            program: number(program),
        };
        self.init
            .get(name(TERMINAL))
            .unwrap()
            .ask(&control)
            .unwrap();
    }

    /// Notes which Notification belongs to a program that has a layer since a moment ago.
    pub fn note_program(&self, program: u64) {
        let (first, end) = self.notifications;
        let mut heard = self.heard.borrow_mut();
        // The root program holds it twice: to give it away, and to signal it.
        let mut held = (first..end).map(SlotName::from_raw).filter(|slot| {
            let is_known = heard.values().any(|heard| heard.notification == *slot);
            !is_known && self.root.held(*slot) == 2
        });
        let notification = held.next().unwrap();
        assert_eq!(held.next(), None, "two new Notifications");
        drop(held);
        let count = 0;
        heard.insert(
            program,
            Heard {
                notification,
                count,
            },
        );
    }

    /// Returns whether a program has heard of a signal since the last time.
    fn take_signals(&self, program: u64) -> bool {
        let mut heard = self.heard.borrow_mut();
        let heard = heard.get_mut(&program).unwrap();
        let doors = self.doors.borrow();
        let doors = doors.iter().map(|door| door.signals(program));
        let count = self.root.signals(heard.notification) + doors.sum::<u64>();
        let is_new = count != heard.count;
        heard.count = count;
        is_new
    }

    /// Notes a step of the program, and lets something happen if its turn has come.
    fn step(&self) {
        self.steps.set(self.steps.get() + 1);
        assert!(self.steps.get() < MOST_STEPS, "it asks again and again");
        let mut at_step = self.at_step.borrow_mut();
        let Some((left, event)) = at_step.take() else {
            return;
        };
        if left == 0 {
            // It can make steps itself.
            drop(at_step);
            event();
        } else {
            *at_step = Some((left - 1, event));
        }
    }

    /// Lets something happen after `count` more steps of the program: before or after a request to
    /// a server, or when it looks for signals. If it waits before that, it
    /// happens then.
    pub fn at_step(&self, count: usize, event: impl FnOnce() + 'static) {
        *self.at_step.borrow_mut() = Some((count, Box::new(event)));
    }

    /// Returns whether the program had to wait for the event of [`at_step`](Self::at_step).
    pub fn was_late(&self) -> bool {
        self.was_late.get()
    }

    /// Lets something happen in so many thousandths of a second, if the program waits then.
    pub fn after(&self, milliseconds: u64, event: impl FnOnce() + 'static) {
        let due = self.now() + milliseconds * MS;
        self.later.borrow_mut().push((due, Box::new(event)));
    }

    /// Returns the time since the start of the computer.
    pub fn now(&self) -> u64 {
        self.paper.now.get()
    }

    /// Lets time pass, as if the program had computed. The timer signals if its time comes.
    pub fn pass(&self, nanoseconds: u64) {
        let now = self.now() + nanoseconds;
        self.paper.now.set(now);
        if self.paper.end.get().is_some_and(|end| end <= now) {
            self.paper.end.set(None);
            self.clock.get().signal(TIMER);
        }
    }

    /// Goes on to the next thing that happens.
    fn go_on(&self) {
        let mut later = self.later.borrow_mut();
        let next = later.iter().map(|(due, _)| *due).min();
        let end = self.paper.end.get();
        let first = [next, end].into_iter().flatten().min();
        let Some(first) = first else {
            drop(later);
            panic!("the program waits for ever");
        };
        if next == Some(first) {
            let place = later.iter().position(|(due, _)| *due == first).unwrap();
            let (_, event) = later.remove(place);
            drop(later);
            self.pass(first.saturating_sub(self.now()));
            event();
        } else {
            drop(later);
            self.pass(first.saturating_sub(self.now()));
        }
    }

    /// Returns whether the root program has ended a program.
    pub fn has_ended(&self, program: u64) -> bool {
        let usage = self.root.client(program).ask(memory::Request::Usage);
        usage == Err(Failure::Error(Error::Gone))
    }

    /// Makes a handler. Returns its address.
    pub fn handler(&self, work: impl Fn(&HandlerCall) + 'static) -> u64 {
        let mut handlers = self.handlers.borrow_mut();
        handlers.push(Rc::new(work));
        // 0 and 1 have a meaning of their own.
        handlers.len() as u64 + 1
    }

    /// Returns another program, which talks to the servers without a layer.
    pub fn other(&'static self, program: u64) -> Other {
        let mut others = self.others.borrow_mut();
        let links = others.entry(program);
        let links = links.or_insert_with(|| keep(Links::new(self.network.root(program))));
        Other {
            world: self,
            number: program,
            links,
        }
    }

    /// Returns the signals that the program has handled since the last call, in order.
    pub fn take_ran(&self) -> Vec<u64> {
        std::mem::take(&mut *self.ran.borrow_mut())
    }

    /// Lets somebody press keys.
    pub fn press(&self, keys: impl IntoIterator<Item = KeyCode>) {
        self.desk
            .0
            .borrow_mut()
            .extend(keys.into_iter().map(Key::new));
        self.terminal.signal(1);
    }

    /// Lets somebody type a text. The character 10 is the key Enter.
    pub fn types(&self, text: &str) {
        self.press(text.chars().map(|one| match one {
            '\n' => KeyCode::Character('\n'),
            one => KeyCode::Character(one),
        }));
    }

    /// Ends a server, and starts no new one.
    pub fn end_server(&self, service: &str) {
        let place = ["files", "pipes", "clock", TERMINAL]
            .iter()
            .position(|one| *one == service);
        self.network.end(SERVERS[place.unwrap()]);
    }

    /// Starts a new clock server after the end of the first one.
    pub fn start_clock(&'static self) {
        /// The number of the new one.
        const NEW: u64 = 7;
        let root = Root::with_calls(self.root.client(NEW));
        let rate = ClockRate {
            per_second: 1_000_000_000,
            is_steady: true,
        };
        let notification = self.root.notification();
        let slots = FreeSlots::new();
        let clock = ClockServer::new(root, notification, slots, Chip(self.paper), rate);
        let clock = keep(StandIn::new(clock.unwrap()));
        self.clock.set(clock);
        self.add_door(NEW, "clock", door(clock, keep(Cell::new(None))));
    }

    /// Starts a new server for pipes after the end of the first one.
    pub fn start_pipes(&'static self) {
        /// The number of the new one.
        const NEW: u64 = 8;
        let root = Root::with_calls(self.root.client(NEW));
        let pipes = PipeServer::new(root, self.root.notification()).unwrap();
        let pipes = keep(StandIn::<_, { pipes::REPLIES }>::with_replies(pipes));
        self.add_door(NEW, "pipes", door(pipes, keep(Cell::new(None))));
        // The connections of the others to the old one are gone.
        self.others.borrow_mut().clear();
    }

    /// Lets all programs reach a new server.
    fn add_door<S: Server, const REPLIES: usize>(
        &self,
        number: u64,
        service: &str,
        door: &'static Door<S, REPLIES>,
    ) {
        self.network.add(number, name(service), door).unwrap();
        self.doors.borrow_mut().push(door);
    }

    /// Starts a new server for files after the end of the first one, and admits the program.
    pub fn start_files(&'static self) {
        /// The number of the new one.
        const NEW: u64 = 6;
        let root = Root::with_calls(self.root.client(NEW));
        let chip = Chip(self.paper);
        let files = FileServer::new(root, self.root.notification(), chip, 4_096).unwrap();
        let files = keep(StandIn::new(files));
        let door = door(files, keep(Cell::new(None)));
        self.network.add(NEW, name("files"), door).unwrap();
        let rights = protocol::files::Rights::ReadWrite;
        // The connection to the old one is gone.
        let links = keep(Links::new(self.network.root(1)));
        let files = Files::new(links.get(name("files")).unwrap());
        files
            .let_into(number(PROGRAM), "/", "/home", rights)
            .unwrap();
    }

    /// Sets how many Pages the file server may have. `None` means no more than it has. Returns what
    /// it was before.
    pub fn limit_files(&self, limit: Option<memory::Limit>) -> memory::Limit {
        let files = number(SERVERS[0]);
        let usage = self.root.client(files.get()).ask(memory::Request::Usage);
        let Ok(memory::Answer::Usage {
            used,
            limit: before,
            ..
        }) = usage
        else {
            panic!("{usage:?}");
        };
        let limit = limit.unwrap_or_else(|| memory::Limit::new(used).unwrap());
        self.root.server().set_limit(files, limit);
        before
    }

    /// Sets how many Pages the session of the program may have.
    pub fn set_pot(&self, pages: u64) {
        let limit = memory::Limit::new(pages).unwrap();
        self.root.server().set_limit(number(PROGRAM), limit);
    }

    /// Gives the memory of all programs to the next world. Nobody may use this one afterwards.
    pub fn finish(&self) {
        self.root.server().give_memory_back();
    }
}

/// Makes the way to a server.
fn door<S: Server, const REPLIES: usize>(
    server: &'static StandIn<S, REPLIES>,
    world: &'static Cell<Option<&'static World>>,
) -> &'static Door<S, REPLIES> {
    keep(Door {
        server,
        world,
        notifications: RefCell::default(),
    })
}

/// Another program, such as a child of the one under test.
#[derive(Clone, Copy)]
pub struct Other {
    /// Where it is.
    world: &'static World,
    /// Its number.
    pub number: u64,
    /// Its connections.
    links: &'static Links<Calls>,
}

impl Other {
    /// Returns a stream at `pipes`.
    fn pipe(&self, stream: u64) -> Stream<'static, Calls> {
        self.stream("pipes", stream)
    }

    /// Returns a stream at a server.
    pub fn stream(&self, service: &str, stream: u64) -> Stream<'static, Calls> {
        Stream::new(self.links.get(name(service)).unwrap(), stream)
    }

    /// Writes a short text into a pipe, which must have room for it.
    pub fn write(&self, stream: u64, bytes: &[u8]) {
        assert_eq!(self.pipe(stream).write_now(bytes), Ok(bytes.len()));
    }

    /// Reads what is in a pipe, but not more than this. `None` if there is nothing at the moment.
    pub fn read(&self, stream: u64, most: usize) -> Option<Vec<u8>> {
        let mut bytes = vec![0; most];
        match self.pipe(stream).read_now(&mut bytes) {
            Ok(count) => {
                bytes.truncate(count);
                Some(bytes)
            }
            Err(Failure::Error(Error::NotYet)) => None,
            Err(failure) => panic!("{failure:?}"),
        }
    }

    /// Makes so many pipes, or fewer if there is no room.
    pub fn make_pipes(&self, count: usize) {
        let link = self.links.get(name("pipes")).unwrap();
        for _ in 0..count {
            // Whether there was room shows later.
            let _ = link.ask(&protocol::pipes::Request::Make);
        }
    }

    /// Returns the size of a file, as this program sees it.
    pub fn size_of(&self, path: &str) -> Result<u64, Failure> {
        let files = Files::new(self.links.get(name("files")).unwrap());
        files.look_up(path).map(|found| found.size)
    }

    /// Ends with this code, and all servers hear of it.
    pub fn exit(&self, code: u64) {
        let client = self.world.root.client(self.number);
        client.begin(programs::Request::Exit { code });
        self.world.network.end(self.number);
    }

    /// Ends by a signal that it does not handle.
    pub fn end_by(&self, signal: u64) {
        self.send(self.number, signal);
        self.world.network.end(self.number);
    }

    /// Sends a signal.
    pub fn send(&self, to: u64, signal: u64) {
        let request = programs::Request::SendSignal {
            to: Recipients::Program(to),
            signal: Signal::new(signal),
        };
        // There is no answer if the program has ended itself.
        self.world.root.client(self.number).begin(request);
    }
}

/// The computer of a program with a layer.
#[derive(Clone, Copy)]
pub struct Computer {
    /// Where it is.
    pub world: &'static World,
    /// The number of the program.
    pub program: u64,
}

impl std::fmt::Debug for Computer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Computer({})", self.program)
    }
}

impl Computer {
    /// Stops here if the program has ended.
    fn check(self) {
        if self.world.has_ended(self.program) {
            resume_unwind(Box::new(End::Ended));
        }
    }
}

impl Machine for Computer {
    fn make_mark(&self, _: SlotName, _: SlotName) {}

    fn wait(&self, _: SlotName) {
        let world = self.world;
        world.waits.set(world.waits.get() + 1);
        assert!(world.waits.get() < MOST_WAITS, "it waits again and again");
        loop {
            self.check();
            if world.take_signals(self.program) {
                return;
            }
            let event = world.at_step.borrow_mut().take();
            match event {
                Some((_, event)) => {
                    world.was_late.set(true);
                    event();
                }
                None => world.go_on(),
            }
        }
    }

    fn has_signal(&self, _: SlotName, _: SlotName) -> bool {
        self.world.step();
        self.check();
        self.world.take_signals(self.program)
    }

    fn counter(&self) -> u64 {
        self.world.pass(self.world.tick.get());
        self.world.now()
    }

    fn run_handler(&self, call: &HandlerCall) {
        self.check();
        self.world.ran.borrow_mut().push(call.signal.get());
        let place = usize::try_from(call.handler - 2).unwrap();
        let handler = self.world.handlers.borrow()[place].clone();
        handler(call);
    }

    fn pass_time(&self) {
        self.world.pass(MS);
    }

    fn stack_pointer(&self) -> u64 {
        self.world.stack.get()
    }

    fn exit(&self, code: u64) -> ! {
        self.world
            .root
            .client(self.program)
            .begin(programs::Request::Exit { code });
        resume_unwind(Box::new(End::Exit(code)))
    }

    /// Goes on as the original. [`Other`] is the copy.
    fn fork(&self, work: &mut dyn FnMut() -> i64) -> Forked {
        Forked::Original(work())
    }

    fn start_of_copies(&self) -> Option<StartAddress> {
        StartAddress::new(0x40_0000)
    }
}
