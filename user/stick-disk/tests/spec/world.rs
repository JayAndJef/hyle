//! Everything around the server: the kernel, the time, the clock, the log, and a small executor.
//!
//! The server never returns while it works. So the clients are `async` functions, which go on
//! whenever the server waits for a message. The time passes only when nobody has anything to do.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::future::poll_fn;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Condvar, Mutex};
use std::task::{Context, Poll, Waker};

use abi::SlotName;
use partitions::{Id, Wanted};
use protocol::{Failure, Message, TypedAnswer, TypedRequest};
use runtime::calls::{Receiver, ServerCalls};
use runtime::kernel::Received;
use runtime::root::Root;
use runtime::server::Slots;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, StandIn};
use stick_disk::{ALARM, End, Front, GONE, Patient, Pump, Settings, Time, work};

use crate::image::{DISK_TEXT, PART_TEXT};
use crate::judge::{Judge, SLACK};

/// Thousandths of a second in the unit of the tests, which is a millionth.
pub const MS: u64 = 1_000;

/// The number of the server.
const SERVER: u64 = 40;

/// The slots of the server.
const ENDPOINT: SlotName = SlotName::own(10);
const REPLIES: [SlotName; 2] = [SlotName::own(11), SlotName::own(12)];
const NOTIFICATION: SlotName = SlotName::own(13);
const TARGET: SlotName = SlotName::own(14);
const FIRST_LISTENER: u32 = 20;

/// The first capability of a client. A smaller number is one of the server's slots.
const FIRST_OBJECT: u32 = 500;

/// How often the server may ask for the time without waiting for a message.
const MOST_WORK: u32 = 2_000_000;

/// How many microseconds pass while others run, each time that the server lets them.
const REST: u64 = 50;

pub type Calls = Client<'static, RootStandIn>;

/// Numbers that look random, and are the same each time.
#[derive(Clone, Debug)]
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        let mut random = Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x1234_5678_9abc_def1);
        for _ in 0..4 {
            random.next();
        }
        random
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, end: usize) -> usize {
        usize::try_from(self.next() >> 8).unwrap() % end
    }

    pub fn between(&mut self, first: u64, last: u64) -> u64 {
        first + (self.next() >> 8) % (last - first + 1)
    }

    /// Returns `true` once in so many times.
    pub fn one_in(&mut self, times: usize) -> bool {
        self.below(times) == 0
    }

    pub fn pick<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }
}

/// A message on its way, or its answer.
struct Sent {
    client: u64,
    message: Message,
    answer: Option<Message>,
    /// Whether nobody waits for the answer.
    is_send: bool,
}

struct Kernel {
    sent: BTreeMap<u64, Sent>,
    next: u64,
    /// The messages that the server has not taken yet.
    queue: VecDeque<u64>,
    /// Which message each Reply belongs to.
    callers: BTreeMap<u64, u64>,
    /// The signals for the server.
    bits: u64,
    /// The capabilities in the slots of the server.
    slots: BTreeMap<u64, u64>,
    /// How often each Notification of a client was signalled. Other objects are not here.
    bells: BTreeMap<u64, u64>,
    /// When each of them was signalled last.
    rung: BTreeMap<u64, u64>,
    objects: u32,
    /// The programs that have ended.
    ended: BTreeSet<u64>,
}

struct Inner {
    now: Cell<u64>,
    alarm: Cell<Option<u64>>,
    /// When the clock ends, and when `init` has started it again.
    clock_gaps: RefCell<Vec<(u64, u64)>>,
    had_clock: Cell<bool>,
    kernel: RefCell<Kernel>,
    sleepers: RefCell<BTreeMap<u64, u64>>,
    tasks: RefCell<Vec<Pin<Box<dyn Future<Output = ()>>>>>,
    lines: RefCell<Vec<(u64, String)>>,
    is_over: Cell<bool>,
    work: Cell<u32>,
    root: &'static StandIn<RootStandIn>,
    gone: SlotName,
    gone_signals: Cell<u64>,
    judge: Judge,
}

/// The world. All copies are the same one.
#[derive(Clone)]
pub struct World(Rc<Inner>);

/// How a run has ended.
pub struct Over {
    pub world: World,
    /// `None` if the test has ended first.
    pub end: Option<End>,
    /// When.
    pub at: u64,
}

impl World {
    fn new(drivers: usize) -> Self {
        // Nothing is freed after a test, which keeps the types simple.
        let root: &'static _ = Box::leak(Box::new(StandIn::root()));
        let gone = root.notification();
        let kernel = Kernel {
            sent: BTreeMap::new(),
            next: 0,
            queue: VecDeque::new(),
            callers: BTreeMap::new(),
            bits: 0,
            slots: BTreeMap::new(),
            bells: BTreeMap::new(),
            rung: BTreeMap::new(),
            objects: FIRST_OBJECT,
            ended: BTreeSet::new(),
        };
        Self(Rc::new(Inner {
            now: Cell::new(0),
            alarm: Cell::new(None),
            clock_gaps: RefCell::new(Vec::new()),
            had_clock: Cell::new(true),
            kernel: RefCell::new(kernel),
            sleepers: RefCell::new(BTreeMap::new()),
            tasks: RefCell::new(Vec::new()),
            lines: RefCell::new(Vec::new()),
            is_over: Cell::new(false),
            work: Cell::new(0),
            root,
            gone,
            gone_signals: Cell::new(0),
            judge: Judge::new(drivers),
        }))
    }

    /// Returns the time in microseconds, from the start of the server on.
    pub fn now(&self) -> u64 {
        self.0.now.get()
    }

    pub fn judge(&self) -> &Judge {
        &self.0.judge
    }

    /// There is no clock between these moments.
    pub fn stop_clock(&self, from: u64, to: u64) {
        self.0.clock_gaps.borrow_mut().push((from, to));
        self.trace(|| format!("there is no clock from {} to {} ms", from / MS, to / MS));
        // Something has to happen at this moment.
        let world = self.clone();
        self.spawn(async move {
            world.until(Some(from), || false).await;
            world.look_at_clock();
        });
    }

    /// Prints what happens, for whoever sets `STICK_DISK_TRACE` to look at one seed.
    pub fn trace(&self, text: impl FnOnce() -> String) {
        if std::env::var_os("STICK_DISK_TRACE").is_some_and(|value| !value.is_empty()) {
            println!(
                "{:>9}.{:03} ms  {}",
                self.now() / MS,
                self.now() % MS,
                text()
            );
        }
    }

    /// Returns whether there is a clock now, and tells the server if it has just ended.
    fn look_at_clock(&self) -> bool {
        let gaps = self.0.clock_gaps.borrow();
        let now = self.now();
        let has_clock = !gaps.iter().any(|(from, to)| (*from..*to).contains(&now));
        if self.0.had_clock.replace(has_clock) && !has_clock {
            self.0.alarm.set(None);
            self.0.kernel.borrow_mut().bits |= GONE;
        }
        has_clock
    }

    /// Whether there has been a clock from this moment on until now.
    pub fn had_clock_since(&self, since: u64) -> bool {
        let gaps = self.0.clock_gaps.borrow();
        let now = self.now();
        !gaps.iter().any(|(from, to)| *from <= now && *to >= since)
    }

    /// Signals the server for no reason.
    pub fn disturb(&self, bits: u64) {
        self.0.kernel.borrow_mut().bits |= bits;
    }

    pub fn lines(&self) -> Vec<(u64, String)> {
        self.0.lines.borrow().clone()
    }

    pub fn count_lines(&self, text: &str) -> usize {
        let lines = self.0.lines.borrow();
        lines.iter().filter(|(_, line)| line.contains(text)).count()
    }

    /// Checks that the log has exactly this line once.
    pub fn assert_line(&self, text: &str) {
        let lines = self.0.lines.borrow();
        let count = lines.iter().filter(|(_, line)| line == text).count();
        assert_eq!(count, 1, "{text:?} in {lines:#?}");
    }

    /// Returns what a program has as its root program.
    pub fn root(&self, program: u64) -> Root<Calls> {
        Root::with_calls(self.0.root.client(program))
    }

    /// Ends a program. Nobody waits for its answers any more.
    pub fn end(&self, program: u64) {
        self.0.root.end(program);
        self.judge().end_client(program);
        let mut kernel = self.0.kernel.borrow_mut();
        kernel.ended.insert(program);
        let gone = kernel.sent.iter();
        let gone = gone.filter(|(_, sent)| sent.client == program);
        let gone: Vec<u64> = gone.map(|(number, _)| *number).collect();
        for number in gone {
            kernel.queue.retain(|queued| *queued != number);
            kernel.callers.retain(|_, caller| *caller != number);
            kernel.sent.remove(&number);
        }
    }

    /// Goes on only if this program has not ended. Otherwise its code never runs again.
    pub async fn runs(&self, program: u64) {
        let has_ended = || self.0.kernel.borrow().ended.contains(&program);
        poll_fn(|_| {
            if has_ended() {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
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

    /// Returns how often a Notification was signalled.
    pub fn signals(&self, bell: SlotName) -> u64 {
        let kernel = self.0.kernel.borrow();
        kernel.bells.get(&bell.raw()).copied().unwrap_or(0)
    }

    /// Returns when a Notification was signalled for the first time since the last call of this.
    /// A later signal can be about something else, while the driver has not come for its order.
    pub fn signalled_at(&self, bell: SlotName) -> u64 {
        let rung = self.0.kernel.borrow_mut().rung.remove(&bell.raw());
        rung.expect("there is an order that nobody has signalled")
    }

    /// Lets something else happen at the same time.
    pub fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        self.0.tasks.borrow_mut().push(Box::pin(task));
    }

    /// Waits for so many thousandths of a second.
    pub async fn sleep(&self, milliseconds: u64) {
        let due = self.now() + milliseconds * MS;
        self.until(Some(due), || false).await;
    }

    /// Waits until so many thousandths of a second after the start.
    pub async fn sleep_until(&self, milliseconds: u64) {
        self.until(Some(milliseconds * MS), || false).await;
    }

    /// Waits until something holds, or until a moment. Returns whether it holds.
    pub async fn until(&self, due: Option<u64>, mut holds: impl FnMut() -> bool) -> bool {
        let number = self.number();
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

    /// Lets everybody look again at what they wait for.
    pub fn poke(&self) {
        self.number();
    }

    fn number(&self) -> u64 {
        let mut kernel = self.0.kernel.borrow_mut();
        kernel.next += 1;
        kernel.next
    }

    /// Waits until the service `disk` is there.
    pub async fn offered(&self) {
        self.until(None, || self.judge().offered().is_some()).await;
    }

    /// Waits until the server has nothing to do that takes no time.
    pub async fn settle(&self) {
        self.sleep(5).await;
    }

    /// Sends any message, and waits for the answer.
    pub async fn call_raw(&self, client: u64, message: Message) -> Message {
        self.runs(client).await;
        let number = self.post(client, message, false);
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

    /// Sends any message, and does not wait.
    pub fn send_raw(&self, client: u64, message: Message) {
        self.post(client, message, true);
    }

    fn post(&self, client: u64, message: Message, is_send: bool) -> u64 {
        let number = self.number();
        let mut kernel = self.0.kernel.borrow_mut();
        let sent = Sent {
            client,
            message,
            answer: None,
            is_send,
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
        // One can wait for what another one does behind it in the list.
        let mut quiet = 0;
        loop {
            let before = self.0.kernel.borrow().next;
            let mut tasks = std::mem::take(&mut *self.0.tasks.borrow_mut());
            tasks.retain_mut(|task| task.as_mut().poll(&mut context).is_pending());
            let mut all = self.0.tasks.borrow_mut();
            let has_new = !all.is_empty();
            // New ones come after those that were there.
            tasks.append(&mut all);
            *all = tasks;
            drop(all);
            let after = self.0.kernel.borrow().next;
            quiet = if has_new || before != after {
                0
            } else {
                quiet + 1
            };
            if self.0.is_over.get() || quiet == 3 {
                return self.0.is_over.get();
            }
        }
    }

    /// Lets the time pass until something happens.
    fn pass(&self) {
        let sleepers = self.0.sleepers.borrow();
        let due = sleepers.values().copied().chain(self.0.alarm.get()).min();
        let Some(due) = due else {
            panic!(
                "everybody waits for ever: {:#?}\n{}",
                self.lines(),
                self.judge().story()
            );
        };
        self.0.now.set(due.max(self.now()));
    }

    fn write(&self, line: fmt::Arguments<'_>) {
        let line = line.to_string();
        assert!(!line.contains('\n') && !line.contains('\x1b'), "{line:?}");
        assert!(!line.contains("EVIL"), "a text from the stick: {line:?}");
        self.trace(|| line.clone());
        self.0.lines.borrow_mut().push((self.now(), line));
    }
}

/// What the server calls.
struct PaperKernel(World);

impl PaperKernel {
    /// Returns the signals of the server, if there are any.
    fn bits(&self) -> u64 {
        let world = &self.0.0;
        self.0.look_at_clock();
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
        assert!(REPLIES.contains(&receiver.reply));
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
            let sent = &kernel.sent[&number];
            let (client, message, is_send) = (sent.client, sent.message, sent.is_send);
            if is_send {
                kernel.sent.remove(&number);
            } else {
                let old = kernel.callers.insert(receiver.reply.raw(), number);
                assert_eq!(old, None, "somebody still waits for this Reply");
            }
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
        assert!(REPLIES.contains(&reply));
        assert_eq!(answer.capability, None, "no answer has a capability");
        let mut kernel = self.0.0.kernel.borrow_mut();
        let caller = kernel.callers.remove(&reply.raw());
        let caller = caller.ok_or(abi::Error::NoCaller)?;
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
        kernel.rung.entry(object).or_insert(self.0.now());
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
        // Any number can be the first one.
        world.now.get() / MS + 77_777
    }

    fn wake_in(&mut self, milliseconds: u32) -> bool {
        let has_clock = self.0.look_at_clock();
        let world = &self.0.0;
        if has_clock {
            let due = world.now.get() + u64::from(milliseconds) * MS;
            let due = world.alarm.get().map_or(due, |old| old.min(due));
            world.alarm.set(Some(due));
        }
        has_clock
    }

    fn hear(&mut self, bits: u64) {
        assert_eq!(bits & !(ALARM | GONE), 0);
    }

    fn date(&mut self) -> (Option<u64>, i16) {
        (None, 0)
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

/// The setting `boot-disk`, with the number of the usual stick.
pub fn boot_disk() -> Wanted {
    Wanted::BootDisk(Id::parse(DISK_TEXT).unwrap())
}

/// The setting `partition`, with the number of the usual partition.
pub fn partition() -> Wanted {
    Wanted::Partition(Id::parse(PART_TEXT).unwrap())
}

/// Runs the server for so many drivers, and a test beside it, until one of the two ends.
pub fn run_with<F>(wanted: Wanted, drivers: usize, test: impl FnOnce(World) -> F) -> Over
where
    F: Future<Output = ()> + 'static,
{
    let _place = Place::take();
    let world = World::new(drivers);
    let main = test(world.clone());
    let over = world.clone();
    world.spawn(async move {
        main.await;
        over.0.is_over.set(true);
    });

    let listeners = [0, 1, 2, 3, 4, 5, 6, 7].map(|index| SlotName::own(FIRST_LISTENER + index));
    let settings = Settings { wanted, drivers };
    let front = Front::new(world.root(SERVER), world.0.gone, listeners, settings).unwrap();
    let slots = Slots {
        endpoint: ENDPOINT,
        replies: REPLIES,
        notification: Some(NOTIFICATION),
        target: Some(TARGET),
    };
    let log = world.clone();
    let write = move |line: fmt::Arguments<'_>| log.write(line);
    let kernel = PaperKernel(world.clone());
    let resting = world.clone();
    let rest = move || resting.0.now.set(resting.now() + REST);
    let time = Patient::new(PaperTime(world.clone()), rest);
    let mut pump = Pump::new(front, slots, kernel, time, write);
    let offering = world.clone();
    let end = work(&mut pump, move || {
        offering.judge().offer(offering.now());
        Ok(())
    });
    let end = (!world.0.is_over.get()).then_some(end);
    if let Some(end) = end {
        assert_eq!(end, End::NoStick, "{:#?}", world.lines());
        assert_eq!(
            world.judge().offered(),
            None,
            "it ends after it has offered `disk`"
        );
        assert!(world.now() <= 30_000 * MS + SLACK || !world.had_clock_since(0));
    }

    // "at most 20 lines within a minute"
    let lines = world.lines();
    for (index, (at, _)) in lines.iter().enumerate() {
        let later = lines[index..].iter();
        let minute = later.take_while(|(other, _)| other - at < 60_000 * MS);
        assert!(minute.count() <= 20, "{lines:#?}");
    }
    // The tasks hold the world, and the world holds them.
    let tasks = std::mem::take(&mut *world.0.tasks.borrow_mut());
    drop(tasks);
    let at = world.now();
    Over { world, end, at }
}

/// The same for a stick that is found by the number of its disk, and one driver. The test must end
/// before the server.
pub fn run<F>(test: impl FnOnce(World) -> F)
where
    F: Future<Output = ()> + 'static,
{
    let over = run_with(boot_disk(), 1, test);
    assert_eq!(
        over.end,
        None,
        "the server has ended: {:#?}",
        over.world.lines()
    );
}
