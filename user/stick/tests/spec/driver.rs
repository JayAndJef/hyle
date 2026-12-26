//! A driver `usb` on paper, as `docs/spec/usb-devices.md` describes it.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use protocol::usb_devices::{Answer, BUFFER_PAGES, Ending, Order, Request, Task};
use runtime::root::Mapping;

use crate::device::{MS, Reply, Stick};
use crate::world::World;

/// A stick that the test and the driver know.
pub type Handle = Rc<RefCell<Stick>>;

/// What the test wants from the driver.
enum Wish {
    Plug(Handle, Rc<Cell<Option<bool>>>),
    Pull(Handle),
}

/// A device of the driver.
struct Device {
    number: u64,
    stick: Handle,
}

struct Inner {
    world: World,
    number: u64,
    wishes: RefCell<VecDeque<Wish>>,
    devices: RefCell<Vec<Device>>,
    last_device: Cell<u64>,
    /// Every order so far, with the time at which it was fetched.
    orders: RefCell<Vec<(u64, Order)>>,
    /// Whether the driver answers its orders. A driver that hangs does not.
    is_silent: Cell<bool>,
    /// Whether it says that a stick has gone only after it has said how the order has ended.
    ends_order_first: Cell<bool>,
    has_ended: Cell<bool>,
}

/// The driver. All copies are the same one.
#[derive(Clone)]
pub struct Driver(Rc<Inner>);

impl Driver {
    /// Starts a driver, which connects to the server.
    pub fn new(world: &World, number: u64) -> Self {
        let driver = Self(Rc::new(Inner {
            world: world.clone(),
            number,
            wishes: RefCell::new(VecDeque::new()),
            devices: RefCell::new(Vec::new()),
            last_device: Cell::new(0),
            orders: RefCell::new(Vec::new()),
            is_silent: Cell::new(false),
            ends_order_first: Cell::new(false),
            has_ended: Cell::new(false),
        }));
        world.spawn(driver.clone().run());
        driver
    }

    /// Plugs a stick in, and does not wait for anything.
    pub fn plug(&self, stick: Stick) -> Handle {
        let handle = Rc::new(RefCell::new(stick));
        let wish = Wish::Plug(handle.clone(), Rc::new(Cell::new(None)));
        self.0.wishes.borrow_mut().push_back(wish);
        handle
    }

    /// Plugs a stick in that was in before, or a new one. Returns whether the server wants it.
    pub async fn offer(&self, handle: &Handle) -> bool {
        let answer = Rc::new(Cell::new(None));
        let wish = Wish::Plug(handle.clone(), answer.clone());
        self.0.wishes.borrow_mut().push_back(wish);
        self.0.world.until(None, || answer.get().is_some()).await;
        answer.get().unwrap()
    }

    /// Pulls a stick out.
    pub fn pull(&self, stick: &Handle) {
        self.0
            .wishes
            .borrow_mut()
            .push_back(Wish::Pull(stick.clone()));
    }

    /// The driver answers nothing any more, or answers again.
    pub fn set_silent(&self, is_silent: bool) {
        self.0.is_silent.set(is_silent);
    }

    pub fn end_orders_first(&self) {
        self.0.ends_order_first.set(true);
    }

    /// Ends the program.
    pub fn end(&self) {
        self.0.has_ended.set(true);
        self.0.world.end(self.0.number);
    }

    /// Returns every order so far, with its time.
    pub fn orders(&self) -> Vec<(u64, Order)> {
        self.0.orders.borrow().clone()
    }

    async fn ask(&self, request: Request) -> Answer {
        let answer = self.0.world.ask(self.0.number, request).await;
        answer.unwrap_or_else(|failure| panic!("{request:?}: {failure:?}"))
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
        loop {
            // "Each new order comes with a signal, and `usb` calls `next`."
            world
                .until(None, || {
                    self.0.has_ended.get()
                        || !self.0.wishes.borrow().is_empty()
                        || !self.0.is_silent.get() && world.signals(bell) != heard
                })
                .await;
            if self.0.has_ended.get() {
                return;
            }
            let wish = self.0.wishes.borrow_mut().pop_front();
            if let Some(wish) = wish {
                self.fulfil(wish).await;
                continue;
            }
            heard = world.signals(bell);
            self.take_order(&buffer).await;
        }
    }

    async fn fulfil(&self, wish: Wish) {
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
                if is_wanted {
                    let device = Device { number, stick };
                    self.0.devices.borrow_mut().push(device);
                }
                answer.set(Some(is_wanted));
            }
            Wish::Pull(stick) => {
                stick.borrow_mut().is_gone = true;
                self.report_gone().await;
            }
        }
    }

    /// Tells the server which sticks are gone.
    async fn report_gone(&self) {
        loop {
            let device = {
                let mut devices = self.0.devices.borrow_mut();
                let gone = devices
                    .iter()
                    .position(|device| device.stick.borrow().is_gone);
                gone.map(|index| devices.remove(index).number)
            };
            let Some(device) = device else { return };
            self.ask(Request::Gone { device }).await;
        }
    }

    async fn take_order(&self, buffer: &Mapping) {
        let world = &self.0.world;
        let Answer::Next(order) = self.ask(Request::Next).await else {
            panic!("another answer");
        };
        // The signal at the start, or that of an order for a stick that is gone.
        let Some(order) = order else { return };
        let last = self.0.orders.borrow().last().map(|(_, order)| order.number);
        assert!(last < Some(order.number), "the numbers of orders grow");
        self.0.orders.borrow_mut().push((world.now(), order));
        let position = {
            let devices = self.0.devices.borrow();
            devices
                .iter()
                .position(|device| device.number == order.device)
        };
        let position = position.expect("an order for a device that is there");
        let stick = self.0.devices.borrow()[position].stick.clone();
        assert!((1..=30_000).contains(&order.milliseconds), "{order:?}");
        // `stick` never passes a device on: nobody comes after it.
        assert_ne!(order.task, Task::PassOn);
        if order.task == Task::Forget {
            stick.borrow_mut().is_forgotten = true;
            self.0.devices.borrow_mut().remove(position);
            // "The order is over as soon as it is fetched"
            let again = self.ask(Request::Next).await;
            let Answer::Next(again) = again else {
                panic!("another answer");
            };
            assert!(again.is_none_or(|again| again.number > order.number));
            return;
        }
        // "Until `done`, `next` returns the same order again"
        let again = self.ask(Request::Next).await;
        assert_eq!(again, Answer::Next(Some(order)));

        let size = usize::try_from(order.task.bytes()).unwrap();
        let mut sent = vec![0; size];
        let now = world.now();
        let reply = match order.task {
            Task::Send { .. } => {
                buffer.read(0, &mut sent).unwrap();
                stick.borrow_mut().send(&sent, now)
            }
            Task::Receive { .. } => stick.borrow_mut().receive(size),
            Task::Reset => stick.borrow_mut().reset(now),
            Task::ClearSending => stick.borrow_mut().clear(true),
            Task::ClearReceiving => stick.borrow_mut().clear(false),
            Task::Forget | Task::PassOn => panic!("handled above"),
        };
        let Reply {
            mut ending,
            bytes,
            mut moved,
            time,
        } = reply;
        let limit = u64::from(order.milliseconds) * MS;
        let is_late = time.is_none_or(|time| time > limit);
        let time = time.map_or(limit, |time| time.min(limit));
        if is_late && ending != Ending::TookTooLong {
            // A stick that is only slow does not know that nobody waits any more.
            (ending, moved) = (Ending::TookTooLong, 0);
            stick.borrow_mut().give_up(order.task);
        }
        let is_interrupted = || {
            let wishes = self.0.wishes.borrow();
            let mut wishes = wishes.iter();
            self.0.has_ended.get()
                || wishes.any(|wish| matches!(wish, Wish::Pull(other) if Rc::ptr_eq(other, &stick)))
        };
        world.until(Some(world.now() + time), is_interrupted).await;
        if self.0.has_ended.get() {
            return;
        }
        if self.0.is_silent.get() {
            // It hangs, and has not even seen that the order is over.
            return;
        }
        if matches!(order.task, Task::Send { .. }) {
            // "The server leaves the buffer alone in that time."
            let mut after = vec![0; size];
            buffer.read(0, &mut after).unwrap();
            assert!(after == sent, "the server has changed the buffer");
        }
        if is_interrupted() {
            return;
        }
        let is_gone = stick.borrow().is_gone;
        if is_gone && !self.0.ends_order_first.get() {
            self.report_gone().await;
            return;
        }
        if ending == Ending::Worked && matches!(order.task, Task::Receive { .. }) {
            buffer.write(0, &bytes).unwrap();
        }
        let done = Request::Done {
            order: order.number.get(),
            ending,
            bytes: moved as u64,
        };
        self.ask(done).await;
        if is_gone {
            self.report_gone().await;
        }
    }
}
