//! Everything around the server: the kernel, the time, the log, and a small executor.
//!
//! The server never returns while it works. So the clients are `async` functions, which go on
//! whenever the server waits for a message. The time passes only when nobody has anything to do.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::future::poll_fn;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Condvar, Mutex};
use std::task::{Context, Poll, Waker};

use abi::SlotName;
use protocol::{Failure, Message, TypedAnswer, TypedRequest};
use runtime::calls::{Receiver, ServerCalls};
use runtime::kernel::Received;
use runtime::root::Root;
use runtime::server::Slots;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, StandIn};
use stick::{ALARM, Front, GONE, Listeners, Pump, Time, work};

use crate::device::MS;

/// The number of the server.
pub const SERVER: u64 = 40;

/// The slots of the server.
const ENDPOINT: SlotName = SlotName::own(10);
const REPLY: SlotName = SlotName::own(11);
const NOTIFICATION: SlotName = SlotName::own(12);
const TARGET: SlotName = SlotName::own(13);
const FIRST_LISTENER: u32 = 20;

/// The first capability of a client. A smaller number is one of the server's slots.
const FIRST_OBJECT: u32 = 500;

/// How often the server may ask for the time without waiting for a message. No job needs that
/// often, so more is a loop without an end.
const MOST_WORK: u32 = 20_000_000;

pub type Calls = Client<'static, RootStandIn>;

/// A message on its way, or its answer.
struct Sent {
    client: u64,
    message: Message,
    answer: Option<Message>,
}

struct Kernel {
    sent: BTreeMap<u64, Sent>,
    next: u64,
    /// The messages that the server has not taken yet.
    queue: VecDeque<u64>,
    /// Who waits for the answer.
    caller: Option<u64>,
    /// The signals for the server.
    bits: u64,
    /// The capabilities in the slots of the server.
    slots: BTreeMap<u64, u64>,
    /// How often each Notification of a client was signalled. Other objects are not here.
    bells: BTreeMap<u64, u64>,
    objects: u32,
}

struct Inner {
    now: Cell<u64>,
    alarm: Cell<Option<u64>>,
    /// Whether there is a clock that can wake the server.
    has_clock: Cell<bool>,
    /// What the clock says at the start, in seconds since 1970, and the time zone.
    date: Cell<(Option<u64>, i16)>,
    kernel: RefCell<Kernel>,
    sleepers: RefCell<BTreeMap<u64, u64>>,
    tasks: RefCell<Vec<Pin<Box<dyn Future<Output = ()>>>>>,
    lines: RefCell<Vec<(u64, String)>>,
    is_over: Cell<bool>,
    work: Cell<u32>,
    root: &'static StandIn<RootStandIn>,
    gone: SlotName,
    gone_signals: Cell<u64>,
}

/// The world. All copies are the same one.
#[derive(Clone)]
pub struct World(Rc<Inner>);

impl World {
    fn new() -> Self {
        // Nothing is freed after a test, which keeps the types simple.
        let root: &'static _ = Box::leak(Box::new(StandIn::root()));
        let gone = root.notification();
        let kernel = Kernel {
            sent: BTreeMap::new(),
            next: 0,
            queue: VecDeque::new(),
            caller: None,
            bits: 0,
            slots: BTreeMap::new(),
            bells: BTreeMap::new(),
            objects: FIRST_OBJECT,
        };
        Self(Rc::new(Inner {
            now: Cell::new(3 * MS),
            alarm: Cell::new(None),
            has_clock: Cell::new(true),
            // 2 January 2026, 03:04:06.
            date: Cell::new((Some(1_767_323_046), 0)),
            kernel: RefCell::new(kernel),
            sleepers: RefCell::new(BTreeMap::new()),
            tasks: RefCell::new(Vec::new()),
            lines: RefCell::new(Vec::new()),
            is_over: Cell::new(false),
            work: Cell::new(0),
            root,
            gone,
            gone_signals: Cell::new(0),
        }))
    }

    /// Returns the time in microseconds.
    pub fn now(&self) -> u64 {
        self.0.now.get()
    }

    pub fn set_clock(&self, has_clock: bool) {
        self.0.has_clock.set(has_clock);
        if !has_clock {
            self.0.alarm.set(None);
        }
    }

    /// Sets the date at this moment, and the minutes by which local time is ahead.
    pub fn set_date(&self, seconds: Option<u64>, zone: i16) {
        let seconds = seconds.map(|seconds| seconds - self.now() / (1_000 * MS));
        self.0.date.set((seconds, zone));
    }

    /// Returns the seconds since 1970.
    pub fn seconds(&self) -> Option<u64> {
        let (seconds, _) = self.0.date.get();
        Some(seconds? + self.now() / (1_000 * MS))
    }

    /// Returns the lines of the log, with their times.
    pub fn lines(&self) -> Vec<(u64, String)> {
        self.0.lines.borrow().clone()
    }

    /// Returns how many lines have this text.
    pub fn count_lines(&self, text: &str) -> usize {
        let lines = self.0.lines.borrow();
        lines.iter().filter(|(_, line)| line.contains(text)).count()
    }

    /// Returns what a program has as its root program.
    pub fn root(&self, program: u64) -> Root<Calls> {
        Root::with_calls(self.0.root.client(program))
    }

    /// Ends a program. Nobody waits for its answers any more.
    pub fn end(&self, program: u64) {
        self.0.root.end(program);
        let mut kernel = self.0.kernel.borrow_mut();
        let gone = kernel.sent.iter();
        let gone = gone.filter(|(_, sent)| sent.client == program);
        let gone: Vec<u64> = gone.map(|(number, _)| *number).collect();
        for number in gone {
            kernel.queue.retain(|queued| *queued != number);
            if kernel.caller == Some(number) {
                kernel.caller = None;
            }
            kernel.sent.remove(&number);
        }
    }

    /// Makes a Notification for a client.
    pub fn bell(&self) -> SlotName {
        let bell = self.object();
        self.0.kernel.borrow_mut().bells.insert(bell.raw(), 0);
        bell
    }

    /// Makes a capability for something else.
    pub fn object(&self) -> SlotName {
        let mut kernel = self.0.kernel.borrow_mut();
        kernel.objects += 1;
        SlotName::own(kernel.objects)
    }

    /// Takes a Notification away from everybody.
    pub fn destroy(&self, bell: SlotName) {
        self.0.kernel.borrow_mut().bells.remove(&bell.raw());
    }

    /// Returns how often a Notification was signalled.
    pub fn signals(&self, bell: SlotName) -> u64 {
        let kernel = self.0.kernel.borrow();
        kernel.bells.get(&bell.raw()).copied().unwrap_or(0)
    }

    /// Lets something else happen at the same time.
    pub fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        self.0.tasks.borrow_mut().push(Box::pin(task));
    }

    /// Waits for so many microseconds.
    pub async fn sleep(&self, time: u64) {
        let due = self.now() + time;
        self.until(Some(due), || false).await;
    }

    /// Waits until something holds, or until a moment. Returns whether it holds.
    pub async fn until(&self, due: Option<u64>, mut holds: impl FnMut() -> bool) -> bool {
        let number = {
            let mut kernel = self.0.kernel.borrow_mut();
            kernel.next += 1;
            kernel.next
        };
        if let Some(due) = due {
            self.0.sleepers.borrow_mut().insert(number, due);
        }
        let holds = poll_fn(|_| {
            if holds() {
                Poll::Ready(true)
            } else if due.is_some_and(|due| due <= self.now()) {
                Poll::Ready(false)
            } else {
                Poll::Pending
            }
        })
        .await;
        self.0.sleepers.borrow_mut().remove(&number);
        holds
    }

    /// Sends any message, and waits for the answer.
    pub async fn call_raw(&self, client: u64, message: Message) -> Message {
        let number = self.send(client, message);
        poll_fn(|_| {
            let mut kernel = self.0.kernel.borrow_mut();
            let answer = kernel.sent.get(&number).and_then(|sent| sent.answer);
            answer.map_or(Poll::Pending, |answer| {
                kernel.sent.remove(&number);
                Poll::Ready(answer)
            })
        })
        .await
    }

    fn send(&self, client: u64, message: Message) -> u64 {
        let mut kernel = self.0.kernel.borrow_mut();
        kernel.next += 1;
        let number = kernel.next;
        let sent = Sent {
            client,
            message,
            answer: None,
        };
        kernel.sent.insert(number, sent);
        kernel.queue.push_back(number);
        number
    }

    /// Sends a request, and returns the answer.
    pub async fn ask<R: TypedRequest>(
        &self,
        client: u64,
        request: R,
    ) -> Result<R::Answer, Failure> {
        let answer = self.call_raw(client, request.encode()).await;
        R::Answer::decode(&request, &answer)
    }

    /// Lets everybody go on who can. Returns whether the test has ended.
    fn go_on(&self) -> bool {
        let mut context = Context::from_waker(Waker::noop());
        loop {
            let before = {
                let kernel = self.0.kernel.borrow();
                (kernel.next, kernel.queue.len())
            };
            let mut tasks = std::mem::take(&mut *self.0.tasks.borrow_mut());
            tasks.retain_mut(|task| task.as_mut().poll(&mut context).is_pending());
            let mut all = self.0.tasks.borrow_mut();
            let has_new = !all.is_empty();
            // New ones come after those that were there.
            tasks.append(&mut all);
            *all = tasks;
            drop(all);
            let kernel = self.0.kernel.borrow();
            let after = (kernel.next, kernel.queue.len());
            if self.0.is_over.get() || !has_new && before == after {
                return self.0.is_over.get();
            }
        }
    }

    /// Lets the time pass until something happens.
    fn pass(&self) {
        let sleepers = self.0.sleepers.borrow();
        let due = sleepers.values().copied().chain(self.0.alarm.get()).min();
        let Some(due) = due else {
            panic!("everybody waits for ever: {:#?}", self.lines());
        };
        self.0.now.set(due.max(self.now()));
    }

    fn write(&self, line: fmt::Arguments<'_>) {
        let line = line.to_string();
        assert!(!line.contains('\n') && !line.contains('\x1b'), "{line:?}");
        assert!(!line.contains("EVIL"), "a text from the stick: {line:?}");
        self.0.lines.borrow_mut().push((self.now(), line));
    }
}

/// What the server calls.
struct PaperKernel(World);

impl PaperKernel {
    /// Returns the signals of the server, if there are any.
    fn bits(&self) -> u64 {
        let world = &self.0.0;
        let signals = world.root.signals(world.gone);
        let mut bits = std::mem::take(&mut world.kernel.borrow_mut().bits);
        if world.gone_signals.replace(signals) != signals {
            bits |= GONE;
        }
        if world.alarm.get().is_some_and(|due| due <= self.0.now()) {
            world.alarm.set(None);
            bits |= ALARM;
        }
        bits
    }
}

impl ServerCalls for PaperKernel {
    fn recv(&mut self, receiver: Receiver) -> Result<Received, abi::Error> {
        assert_eq!(receiver.endpoint, ENDPOINT);
        assert_eq!(receiver.reply, REPLY);
        assert_eq!(receiver.notification, Some(NOTIFICATION));
        let world = self.0.clone();
        world.0.work.set(0);
        loop {
            if world.go_on() {
                return Err(abi::Error::Cancelled);
            }
            let bits = self.bits();
            if bits != 0 {
                return Ok(Received {
                    badge: bits,
                    label: 0,
                    words: [0; 4],
                    has_capability: false,
                    is_signal: true,
                });
            }
            let mut kernel = world.0.kernel.borrow_mut();
            let Some(number) = kernel.queue.pop_front() else {
                drop(kernel);
                world.pass();
                continue;
            };
            assert_eq!(kernel.caller, None, "the last client has no answer");
            kernel.caller = Some(number);
            let sent = &kernel.sent[&number];
            let (client, message) = (sent.client, sent.message);
            let mut has_capability = false;
            if let (Some(target), Some(object)) = (receiver.target, message.capability)
                && !kernel.slots.contains_key(&target.raw())
            {
                kernel.slots.insert(target.raw(), object.raw());
                has_capability = true;
            }
            return Ok(Received {
                badge: client,
                label: message.label,
                words: message.words,
                has_capability,
                is_signal: false,
            });
        }
    }

    fn reply_recv(&mut self, receiver: Receiver, answer: Message) -> Result<Received, abi::Error> {
        // If nobody waits any more, the real call goes on too.
        let _ = self.reply(receiver.reply, answer);
        self.recv(receiver)
    }

    fn reply(&mut self, reply: SlotName, answer: Message) -> Result<(), abi::Error> {
        assert_eq!(reply, REPLY);
        assert_eq!(answer.capability, None, "no answer has a capability");
        let mut kernel = self.0.0.kernel.borrow_mut();
        let caller = kernel.caller.take().ok_or(abi::Error::NoCaller)?;
        let sent = kernel.sent.get_mut(&caller).ok_or(abi::Error::NoCaller)?;
        sent.answer = Some(answer);
        Ok(())
    }

    fn signal(&mut self, notification: SlotName) -> Result<(), abi::Error> {
        let mut kernel = self.0.0.kernel.borrow_mut();
        let object = kernel.slots.get(&notification.raw());
        let object = *object.ok_or(abi::Error::EmptySlot)?;
        let bell = kernel.bells.get_mut(&object);
        *bell.ok_or(abi::Error::WrongKind)? += 1;
        Ok(())
    }

    fn move_capability(&mut self, from: SlotName, to: SlotName) -> Result<(), abi::Error> {
        let mut kernel = self.0.0.kernel.borrow_mut();
        if kernel.slots.contains_key(&to.raw()) {
            return Err(abi::Error::SlotInUse);
        }
        let object = kernel.slots.remove(&from.raw());
        let object = object.ok_or(abi::Error::EmptySlot)?;
        kernel.slots.insert(to.raw(), object);
        Ok(())
    }

    fn delete(&mut self, slot: SlotName) {
        self.0.0.kernel.borrow_mut().slots.remove(&slot.raw());
    }
}

/// The time, as the server sees it.
struct PaperTime(World);

impl Time for PaperTime {
    fn now(&mut self) -> u64 {
        let world = &self.0.0;
        world.now.set(world.now.get() + 1);
        world.work.set(world.work.get() + 1);
        assert!(world.work.get() < MOST_WORK, "the server never waits");
        world.now.get() / MS
    }

    fn wake_in(&mut self, milliseconds: u32) -> bool {
        let world = &self.0.0;
        if world.has_clock.get() {
            let due = world.now.get() + u64::from(milliseconds) * MS;
            let due = world.alarm.get().map_or(due, |old| old.min(due));
            world.alarm.set(Some(due));
        }
        world.has_clock.get()
    }

    fn hear(&mut self, bits: u64) {
        assert_eq!(bits & !(ALARM | GONE), 0);
    }

    fn date(&mut self) -> (Option<u64>, i16) {
        (self.0.seconds(), self.0.0.date.get().1)
    }
}

/// How many worlds there are at the same time, which limits the memory of all tests together.
const MOST_WORLDS: usize = 4;

/// One place for a world. It is free again when this is dropped, also after a panic.
struct Place;

static WORLDS: Mutex<usize> = Mutex::new(0);
static IS_FREE: Condvar = Condvar::new();

impl Place {
    fn take() -> Self {
        let worlds = WORLDS.lock().unwrap();
        let mut worlds = IS_FREE
            .wait_while(worlds, |worlds| *worlds == MOST_WORLDS)
            .unwrap();
        *worlds += 1;
        Self
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        *WORLDS.lock().unwrap() -= 1;
        IS_FREE.notify_one();
    }
}

/// Runs the server, and a test beside it. Everything ends with the test.
pub fn run<F>(test: impl FnOnce(World) -> F)
where
    F: Future<Output = ()> + 'static,
{
    let _place = Place::take();
    let world = World::new();
    let main = test(world.clone());
    let over = world.clone();
    world.spawn(async move {
        main.await;
        over.0.is_over.set(true);
    });

    let drivers = [0, 1, 2, 3, 4, 5, 6, 7].map(|index| SlotName::own(FIRST_LISTENER + index));
    let files = SlotName::own(FIRST_LISTENER + 8);
    let listeners = Listeners { drivers, files };
    let front = Front::new(world.root(SERVER), world.0.gone, listeners).unwrap();
    let slots = Slots {
        endpoint: ENDPOINT,
        replies: [REPLY],
        notification: Some(NOTIFICATION),
        target: Some(TARGET),
    };
    let log = world.clone();
    let write = move |line: fmt::Arguments<'_>| log.write(line);
    let kernel = PaperKernel(world.clone());
    let time = PaperTime(world.clone());
    let mut pump = Pump::new(front, slots, kernel, time, write);
    let error = work(&mut pump);
    assert!(world.0.is_over.get(), "the server has ended: {error:?}");
    assert_eq!(error, abi::Error::Cancelled);

    // "at most 20 lines within a minute"
    let lines = world.lines();
    for (index, (at, _)) in lines.iter().enumerate() {
        let later = lines[index..].iter();
        let minute = later.take_while(|(other, _)| other - at < 60_000 * MS);
        assert!(minute.count() <= 20, "{lines:#?}");
    }
    // The tasks hold the world, and the world holds them.
    world.0.tasks.borrow_mut().clear();
}
