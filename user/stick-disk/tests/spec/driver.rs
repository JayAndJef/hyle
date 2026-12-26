//! A driver `usb` on paper, as `docs/spec/usb-devices.md` describes it. It can also be slow, silent
//! or wrong.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use abi::SlotName;
use protocol::usb_devices::{Answer, BUFFER_PAGES, Ending, Order, Request, Task};
use protocol::{Argument, Error, Failure, TypedRequest};
use runtime::root::Mapping;

use crate::stick::{Left, Reply, Stick};
use crate::world::{MS, Random, World};

/// A stick that the test and the driver know.
pub type Handle = Rc<RefCell<Stick>>;

/// What the test wants from the driver. It does one after another.
enum Wish {
    Plug(Handle, Rc<Cell<Option<bool>>>),
    Gone(Handle),
    Look,
}

/// A device of the driver.
struct Device {
    number: u64,
    stick: Handle,
}

/// The order that it carries out.
struct Current {
    order: Order,
    stick: Handle,
    /// When the server has given it out. Its time begins then.
    since: u64,
    due: u64,
    sent: Vec<u8>,
    reply: Reply,
}

/// How a driver behaves.
#[derive(Clone, Copy, Debug)]
pub struct Habits {
    /// How many thousandths of a second it sometimes waits before it calls `next` or `done`.
    pub delay: u64,
    /// It says once in so many times first something wrong, and then the truth.
    pub mistakes: Option<usize>,
    /// It says once in so many times that fewer bytes have moved.
    pub lies: Option<usize>,
    /// How many thousandths of a second after a stick was pulled out it notices that.
    pub notices_after: u64,
}

struct Inner {
    world: World,
    number: u64,
    wishes: RefCell<VecDeque<Wish>>,
    devices: RefCell<Vec<Device>>,
    last_device: Cell<u64>,
    orders: RefCell<Vec<(u64, Order)>>,
    is_silent: Cell<bool>,
    has_ended: Cell<bool>,
    habits: Cell<Habits>,
    random: RefCell<Random>,
}

/// The driver. All copies are the same one.
#[derive(Clone)]
pub struct Driver(Rc<Inner>);

impl Driver {
    /// Starts a driver, which connects to the server. It has not looked yet.
    pub fn new(world: &World, number: u64) -> Self {
        let habits = Habits {
            delay: 0,
            mistakes: None,
            lies: None,
            notices_after: 0,
        };
        let driver = Self(Rc::new(Inner {
            world: world.clone(),
            number,
            wishes: RefCell::new(VecDeque::new()),
            devices: RefCell::new(Vec::new()),
            last_device: Cell::new(0),
            orders: RefCell::new(Vec::new()),
            is_silent: Cell::new(false),
            has_ended: Cell::new(false),
            habits: Cell::new(habits),
            random: RefCell::new(Random::new(number)),
        }));
        world.spawn(driver.clone().run());
        driver
    }

    pub fn behave(&self, habits: Habits, seed: u64) {
        self.0.habits.set(habits);
        *self.0.random.borrow_mut() = Random::new(seed);
    }

    /// Plugs a stick in, and does not wait for anything.
    pub fn plug(&self, stick: Stick) -> Handle {
        let handle = Rc::new(RefCell::new(stick));
        self.plug_again(&handle);
        handle
    }

    pub fn plug_again(&self, handle: &Handle) -> Rc<Cell<Option<bool>>> {
        let answer = Rc::new(Cell::new(None));
        let wish = Wish::Plug(handle.clone(), answer.clone());
        self.0.wishes.borrow_mut().push_back(wish);
        self.0.world.poke();
        answer
    }

    /// Plugs a stick in that was in before. Returns whether the server wants it.
    pub async fn offer(&self, handle: &Handle) -> bool {
        let answer = self.plug_again(handle);
        self.0.world.until(None, || answer.get().is_some()).await;
        answer.get().unwrap()
    }

    /// Says that it has looked, once everything from before is offered.
    pub fn look(&self) {
        self.0.wishes.borrow_mut().push_back(Wish::Look);
        self.0.world.poke();
    }

    /// Pulls a stick out. Its cache is lost.
    pub fn pull(&self, stick: &Handle) {
        let world = &self.0.world;
        world.judge().excuse(world.now(), "the stick is pulled out");
        {
            let mut stick = stick.borrow_mut();
            stick.is_gone = true;
            stick.lose_cache();
        }
        let (driver, stick) = (self.clone(), stick.clone());
        let after = self.0.habits.get().notices_after;
        self.0.world.spawn(async move {
            if after > 0 {
                driver.0.world.sleep(after).await;
            }
            driver.0.wishes.borrow_mut().push_back(Wish::Gone(stick));
            driver.0.world.poke();
        });
    }

    /// The driver says nothing about its orders any more, or goes on.
    pub fn set_silent(&self, is_silent: bool) {
        let world = &self.0.world;
        world.judge().excuse(world.now(), "the driver is silent");
        world.trace(|| format!("the driver is silent: {is_silent}"));
        self.0.is_silent.set(is_silent);
    }

    /// Ends the program.
    pub fn end(&self) {
        let world = &self.0.world;
        world.judge().excuse(world.now(), "the driver ends");
        self.0.has_ended.set(true);
        let devices = self.0.devices.borrow();
        if devices.iter().any(|device| device.stick.borrow().is_home()) {
            world.judge().kill(world.now(), "its driver has ended");
        }
        world.end(self.0.number);
    }

    pub fn number(&self) -> u64 {
        self.0.number
    }

    /// Returns every order so far, with the time at which it was fetched.
    pub fn orders(&self) -> Vec<(u64, Order)> {
        self.0.orders.borrow().clone()
    }

    async fn ask(&self, request: Request) -> Answer {
        let answer = self.0.world.ask(self.0.number, request).await;
        answer.unwrap_or_else(|failure| panic!("{request:?}: {failure:?}"))
    }

    /// Sometimes waits a moment.
    async fn dawdle(&self) {
        let delay = self.0.habits.get().delay;
        if delay > 0 && self.0.random.borrow_mut().one_in(4) {
            let time = self.0.random.borrow_mut().between(0, delay * MS);
            let world = &self.0.world;
            let due = world.now() + time;
            world.until(Some(due), || self.0.has_ended.get()).await;
        }
    }

    async fn run(self) {
        let world = &self.0.world;
        let Answer::Buffer(buffer) = self.ask(Request::Buffer).await else {
            panic!("no buffer");
        };
        assert_eq!(buffer.pages, BUFFER_PAGES);
        let root = world.root(self.0.number);
        let buffer = root.map_shared(buffer.number, None).unwrap();
        let bell = world.bell();
        self.ask(Request::Listen { notification: bell }).await;
        let mut heard = 0;
        let mut current: Option<Current> = None;
        loop {
            // "Each new order comes with a signal, and `usb` calls `next`."
            let is_silent = || self.0.is_silent.get();
            let due = current.as_ref().map(|current| current.due);
            let due = due.filter(|_| !is_silent());
            let was_silent = is_silent();
            world
                .until(due, || {
                    self.0.has_ended.get()
                        || !self.0.wishes.borrow().is_empty()
                        || current.is_none() && !is_silent() && world.signals(bell) != heard
                        || was_silent != is_silent()
                })
                .await;
            if self.0.has_ended.get() {
                return;
            }
            let wish = self.0.wishes.borrow_mut().pop_front();
            if let Some(wish) = wish {
                self.fulfil(wish, &mut current).await;
                continue;
            }
            if is_silent() {
                continue;
            }
            match current.take_if(|current| current.due <= world.now()) {
                Some(ended) => {
                    self.dawdle().await;
                    if !self.0.has_ended.get() {
                        self.finish(ended, &buffer).await;
                    }
                }
                None if current.is_none() && world.signals(bell) != heard => {
                    self.dawdle().await;
                    if !self.0.has_ended.get() {
                        heard = world.signals(bell);
                        current = self.fetch(&buffer, bell).await;
                    }
                }
                None => {}
            }
        }
    }

    async fn fulfil(&self, wish: Wish, current: &mut Option<Current>) {
        let world = &self.0.world;
        match wish {
            Wish::Plug(stick, answer) => {
                let number = self.0.last_device.get() + 1;
                self.0.last_device.set(number);
                let (maker, model) = {
                    let mut stick = stick.borrow_mut();
                    stick.power_on();
                    (stick.maker, stick.model)
                };
                let request = Request::Arrived {
                    device: number,
                    maker,
                    model,
                };
                let Answer::Arrived { is_wanted } = self.ask(request).await else {
                    panic!("another answer");
                };
                if world.judge().offered().is_some() {
                    assert!(!is_wanted, "it looks at a stick after the decision");
                }
                if is_wanted {
                    let device = Device { number, stick };
                    self.0.devices.borrow_mut().push(device);
                }
                answer.set(Some(is_wanted));
            }
            Wish::Gone(stick) => {
                // The server may have said "forget" before.
                let Some(device) = self.remove(&stick) else {
                    return;
                };
                current.take_if(|current| Rc::ptr_eq(&current.stick, &stick));
                if stick.borrow().is_home() {
                    world
                        .judge()
                        .kill(world.now(), "the driver has said `gone`");
                }
                let gone = Request::Gone { device };
                let answer = world.ask(self.0.number, gone).await;
                if answer != Ok(Answer::Gone) {
                    // The server has given it up before, because this driver was silent.
                    assert_eq!(answer, Err(Failure::Error(Error::NotFound)));
                    let was_given_up = world.count_lines("is gone") > 0;
                    assert!(was_given_up, "the server does not know the device {device}");
                }
            }
            Wish::Look => {
                world.judge().looked();
                assert_eq!(self.ask(Request::Looked).await, Answer::Looked);
            }
        }
    }

    /// Forgets a stick, and returns its number.
    fn remove(&self, stick: &Handle) -> Option<u64> {
        let mut devices = self.0.devices.borrow_mut();
        let mut all = devices.iter();
        let position = all.position(|device| Rc::ptr_eq(&device.stick, stick))?;
        Some(devices.remove(position).number)
    }

    /// Fetches an order, and begins to carry it out.
    async fn fetch(&self, buffer: &Mapping, bell: SlotName) -> Option<Current> {
        let world = &self.0.world;
        // "The client asks until there is nothing more."
        loop {
            let Answer::Next(order) = self.ask(Request::Next).await else {
                panic!("another answer");
            };
            // The signal at the start, or that of an order for a stick that is gone.
            let order = order?;
            let stick = self.note(&order);
            if matches!(order.task, Task::Forget | Task::PassOn) {
                // "The order is over as soon as it is fetched."
                self.give_away(&order, &stick);
                let mut devices = self.0.devices.borrow_mut();
                devices.retain(|device| device.number != order.device);
                continue;
            }
            assert!(order.milliseconds > 0, "{order:?}");
            // The server has given it out when it has signalled, and not when a slow driver comes.
            let given = world.signalled_at(bell);
            let had_clock = |since| world.had_clock_since(since);
            let time = order.milliseconds;
            world.judge().check_time(given, time, had_clock);
            let mut current = self.carry_out(order, stick, buffer);
            current.since = given;
            return Some(current);
        }
    }

    /// Checks a new order, and returns its stick.
    fn note(&self, order: &Order) -> Handle {
        let now = self.0.world.now();
        let last = self.0.orders.borrow().last().map(|(_, order)| order.number);
        assert!(last < Some(order.number), "the numbers of orders grow");
        self.0.orders.borrow_mut().push((now, *order));
        self.0
            .world
            .trace(|| format!("driver {} gets {order:?}", self.0.number));
        let devices = self.0.devices.borrow();
        let device = devices.iter().find(|device| device.number == order.device);
        device
            .expect("an order for a device that is not there")
            .stick
            .clone()
    }

    fn carry_out(&self, order: Order, stick: Handle, buffer: &Mapping) -> Current {
        let now = self.0.world.now();
        let size = usize::try_from(order.task.bytes()).unwrap();
        let mut sent = vec![0; size];
        if matches!(order.task, Task::Send { .. }) {
            buffer.read(0, &mut sent).unwrap();
        }
        let mut reply = if stick.borrow().is_gone {
            Reply {
                ending: Ending::LineFailed,
                bytes: Vec::new(),
                moved: 0,
                time: Some(2 * MS),
            }
        } else {
            let mut stick = stick.borrow_mut();
            match order.task {
                Task::Send { .. } => stick.send(&sent, now),
                Task::Receive { .. } => stick.receive(size, now),
                Task::Reset => stick.reset(now),
                Task::ClearSending => stick.clear(true),
                Task::ClearReceiving => stick.clear(false),
                Task::Forget | Task::PassOn => panic!("handled above"),
            }
        };
        let limit = u64::from(order.milliseconds) * MS;
        let is_late = reply.time.is_none_or(|time| time > limit);
        let time = reply.time.map_or(limit, |time| time.min(limit));
        if is_late && reply.ending != Ending::TookTooLong {
            // A stick that is only slow does not know that nobody waits any more.
            reply.ending = Ending::TookTooLong;
            reply.moved = 0;
            reply.bytes.clear();
            stick.borrow_mut().give_up(order.task);
        }
        Current {
            order,
            stick,
            since: now,
            due: now + time,
            sent,
            reply,
        }
    }

    fn give_away(&self, order: &Order, stick: &Handle) {
        let world = &self.0.world;
        let left = if order.task == Task::PassOn {
            Left::PassedOn
        } else {
            Left::Forgotten
        };
        let mut stick = stick.borrow_mut();
        if left == Left::PassedOn {
            assert!(!stick.is_home(), "it passes the chosen stick on");
            assert!(
                world.judge().have_all_looked(),
                "it passes a stick on too early"
            );
        } else {
            world
                .judge()
                .kill(world.now(), "the server has given it up");
        }
        stick.leave(world.now(), left);
    }

    /// Says how an order has ended.
    async fn finish(&self, current: Current, buffer: &Mapping) {
        let world = &self.0.world;
        let Current {
            order,
            stick,
            since,
            sent,
            mut reply,
            ..
        } = current;
        let late = since + u64::from(order.milliseconds) * MS;
        // "Until `done`, `next` returns the same order again."
        let again = self.ask(Request::Next).await;
        if again != Answer::Next(Some(order)) {
            assert!(world.now() >= late, "{order:?} was replaced by {again:?}");
            return;
        }
        if matches!(order.task, Task::Send { .. }) {
            // "The server leaves the buffer alone in that time."
            let mut after = vec![0; sent.len()];
            buffer.read(0, &mut after).unwrap();
            assert!(after == sent, "the server has changed the buffer");
        }
        let habits = self.0.habits.get();
        let has_moved = reply.moved > 0 && reply.ending == Ending::Worked;
        let is_lie = |lies| self.0.random.borrow_mut().one_in(lies);
        if has_moved && habits.lies.is_some_and(is_lie) {
            reply.moved = self.0.random.borrow_mut().below(reply.moved);
            reply.bytes.truncate(reply.moved);
            let lie = format!("the driver says {} bytes for {order:?}", reply.moved);
            world.judge().excuse(world.now(), lie);
        }
        if habits.mistakes.is_some_and(is_lie) {
            self.make_mistake(&order, late).await;
        }
        if reply.ending == Ending::Worked && matches!(order.task, Task::Receive { .. }) {
            buffer.write(0, &reply.bytes).unwrap();
        }
        world.trace(|| match order.task {
            Task::Send { bytes: 31 } => {
                format!("{:?}: {:x?}", reply.ending, stick.borrow().commands.last())
            }
            Task::Receive { bytes: 13 | 18 } => format!("{:?}: {:x?}", reply.ending, reply.bytes),
            _ => format!("{:?} with {} bytes", reply.ending, reply.moved),
        });
        stick.borrow_mut().is_heard(order.task, &reply, world.now());
        let done = Request::Done {
            order: order.number.get(),
            ending: reply.ending,
            bytes: reply.moved as u64,
        };
        let answer = world.ask(self.0.number, done).await;
        if answer != Ok(Answer::Done) {
            assert_eq!(answer, Err(Failure::Error(Error::NotFound)));
            assert!(world.now() >= late, "{order:?} is not the current one");
        }
    }

    /// Says something wrong, which must not change anything.
    async fn make_mistake(&self, order: &Order, late: u64) {
        let world = &self.0.world;
        let number = order.number.get();
        let kind = self.0.random.borrow_mut().below(6);
        let (request, words, expected) = match kind {
            0 => (
                Request::Next,
                [1, 0, 0, 0],
                Error::InvalidArgument(Argument::Unused),
            ),
            1 => {
                let words = [number, 4, 0, 0];
                (
                    self.done(order),
                    words,
                    Error::InvalidArgument(Argument::Word2),
                )
            }
            2 => {
                let words = [number, 0, order.task.bytes() + 1, 0];
                (
                    self.done(order),
                    words,
                    Error::InvalidArgument(Argument::Word3),
                )
            }
            3 => (self.done(order), [number + 1, 0, 0, 0], Error::NotFound),
            4 => (self.done(order), [number - 1, 0, 0, 0], Error::NotFound),
            _ => {
                let request = Request::Gone { device: 1 << 40 };
                (request, [1 << 40, 0, 0, 0], Error::NotFound)
            }
        };
        let mut message = request.encode();
        message.words = words;
        let answer = world.call_raw(self.0.number, message).await;
        if world.now() < late {
            assert_eq!(Error::decode(&answer), Some(expected), "{message:?}");
        }
    }

    fn done(&self, order: &Order) -> Request {
        Request::Done {
            order: order.number.get(),
            ending: Ending::Worked,
            bytes: 0,
        }
    }
}
