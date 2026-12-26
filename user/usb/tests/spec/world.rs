//! Everything around the driver: the time, the clock, the log, the keyboard server, the server for
//! devices and the root program.

use std::cell::{Cell, RefCell, RefMut};
use std::collections::BTreeSet;
use std::fmt;
use std::rc::Rc;

use protocol::memory::{self, DeviceAddress, Limit};
use protocol::pci::Setting;
use protocol::programs::{Priority, StartAddress};
use protocol::usb_devices::{self, Task};
use protocol::{Error, Failure, pci};
use runtime::either::Either;
use runtime::root::Root;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network, Node, StandIn};
use usb::{End, Hardware, Page, Service, Settings, Signals, Usb, start};

use crate::bus::{Device, MS, Place, Port};
use crate::controller::{Controller, Shape};
use crate::server::{Done, News, Server};
use crate::watch::Watch;

/// The interrupt of the driver.
pub const INTERRUPT: u64 = 131;

/// The longest time that the driver may work without a pause. It takes 1 µs for each access to a
/// register, so this is long. But a driver that waits for a device takes longer.
const WORK: u64 = 5 * MS;

/// How long the program sleeps if there is no clock.
const REST: u64 = 100 * MS;

type Calls = Node<'static, 'static>;
/// What happens at some moment, whatever the driver does then.
type Plan = (u64, Box<dyn FnOnce(&mut World)>);

/// What the driver has told the keyboard server: when, which key, and whether it was pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub at: u64,
    pub usage: u8,
    pub is_down: bool,
}

pub struct World {
    pub now: u64,
    pub controller: Controller,
    pub settings: Settings,
    /// Whether `pci` answers, and what it says to `switch_on`.
    pub has_pci: bool,
    pub switch_on: Result<(), Failure>,
    pub message: Result<(), Failure>,
    pub connect: Result<(), abi::Error>,
    /// The Pages with registers that are mapped, and the one that is refused.
    mapped: BTreeSet<u64>,
    pub refuses_map: bool,
    /// Whether the driver is still in `start`.
    is_starting: bool,
    /// What the driver has called, in order.
    pub calls: Vec<String>,
    pub signals: Signals,
    /// Whether the counter goes on while the processor sleeps, and what it shows otherwise.
    pub is_steady: bool,
    counter: u64,
    is_asleep: bool,
    /// When the alarm comes, and what the counter must show then.
    alarm: Option<(u64, u64)>,
    /// What the counter must show once the driver has heard the alarm. Its time never jumps while it
    /// works, and a new alarm drops the signal of the old one.
    heard: Option<u64>,
    pub has_clock: bool,
    /// How much later the program wakes up than it should.
    pub lag: u64,
    /// The lines of the log, with their times.
    pub lines: Vec<(u64, String)>,
    /// Whether there is a keyboard server, and whether the driver is connected to it.
    pub has_keyboard: bool,
    is_connected: bool,
    pub connections: usize,
    /// What the server answers to each key.
    pub key_error: Option<Error>,
    pub keys: Vec<Key>,
    /// The server `usb-devices`.
    pub server: Server,
    /// The server `usb-disks`. It does not run unless the test starts it, and the driver asks for it
    /// only if [`Self::settings`] have `disks`.
    pub disks: Server,
    /// Looks for bytes that go to the wrong server, or to a device of another one.
    pub watch: Watch,
    plans: Vec<Plan>,
}

impl World {
    fn pass(&mut self, time: u64) {
        // Everything happens at its own time, also while the driver is late.
        let end = self.now + time;
        while time > 1
            && let Some(due) = self.due().filter(|due| (self.now + 1..end).contains(due))
        {
            self.step(due - self.now);
        }
        self.step(end - self.now);
    }

    fn step(&mut self, time: u64) {
        self.controller.bus.lag = self.lag;
        self.now += time;
        if self.is_steady || !self.is_asleep {
            self.counter += time;
        }
        self.happen();
    }

    /// Lets everything happen that is due.
    fn happen(&mut self) {
        while let Some(index) = self.plans.iter().position(|(due, _)| *due <= self.now) {
            let (_, plan) = self.plans.remove(index);
            plan(self);
        }
        let now = self.now;
        self.controller.run(now);
        self.watch.see(&mut self.controller.bus);
        for service in Service::ALL {
            let server = self.server_of(service);
            server.run(now);
            let has_order = std::mem::take(&mut server.has_signalled);
            let has_ended = std::mem::take(&mut server.has_ended);
            let signals = self.signals.of_mut(service);
            signals.has_order |= has_order;
            signals.has_ended |= has_ended;
        }
        if std::mem::take(&mut self.controller.interrupts) {
            // Before the driver has connected its interrupt, nobody hears it.
            self.signals.interrupt |= self.controller.is_connected;
        }
        if let Some((due, counter)) = self.alarm
            && due <= now
        {
            self.alarm = None;
            self.heard = Some(counter);
            self.signals.alarm = true;
        }
    }

    fn due(&self) -> Option<u64> {
        let plan = self.plans.iter().map(|(due, _)| *due).min();
        let alarm = self.alarm.map(|(due, _)| due);
        let servers = [self.server.due(), self.disks.due()];
        let all = [plan, alarm, self.controller.due()];
        let all = all.into_iter().chain(servers);
        all.flatten().min()
    }

    /// Returns one of the two servers for devices.
    pub fn server_of(&mut self, service: Service) -> &mut Server {
        match service {
            Service::Disks => &mut self.disks,
            Service::Devices => &mut self.server,
        }
    }

    /// Does something at this moment.
    pub fn at(&mut self, time: u64, plan: impl FnOnce(&mut Self) + 'static) {
        self.plans.push((time, Box::new(plan)));
        self.plans.sort_by_key(|(due, _)| *due);
    }

    /// Lets a stick begin with its script, or checks that everything has gone as it says.
    fn follow(&mut self, service: Service, request: &usb_devices::Request) {
        let script = self.server_of(service).script();
        let Some((script, data, is_fetched, place, model)) = script else {
            return;
        };
        let devices = &mut self.controller.bus.devices;
        // Perhaps somebody has pulled it out, and the driver does not know that yet.
        let device = devices.get_mut(&place);
        let device = device.filter(|device| device.description[10..12] == model.to_le_bytes());
        match request {
            usb_devices::Request::Next if !is_fetched => {
                let Some(device) = device else {
                    return;
                };
                let stick = device.as_stick();
                stick.calm();
                stick.take();
                stick.give(&script.gives, script.is_ended);
                if let Some((way, after, upset)) = script.upset {
                    stick.upset(way, after, upset);
                }
            }
            usb_devices::Request::Done { ending, bytes, .. } => {
                let Some(device) = device else {
                    // Then it can also end with an error.
                    return;
                };
                let stick = device.as_stick();
                assert_eq!(
                    (*ending, *bytes),
                    script.result,
                    "{} bytes have arrived at {place:?}, and this was to happen: {:?}",
                    stick.taken.len(),
                    script.upset
                );
                let moved = usize::try_from(*bytes).unwrap();
                let sent = data.get(..moved).unwrap_or_default();
                assert!(stick.taken == sent, "what has arrived at {place:?}");
                assert_eq!(stick.dropped, 0, "both sides must count alike");
            }
            _ => {}
        }
    }

    pub fn end_clock(&mut self) {
        self.has_clock = false;
        self.alarm = None;
        self.signals.clock_ended = true;
    }

    pub fn end_keyboard(&mut self) {
        self.has_keyboard = false;
        self.is_connected = false;
    }

    /// Lets a keyboard report which keys are down.
    pub fn report(&mut self, place: &[u8], report: &[u8]) {
        let now = self.now;
        self.controller.bus.device(place).report(report, now);
    }

    pub fn plug(&mut self, place: &[u8], device: Device) {
        self.watch.forget(place);
        let is_connected = |port: &Port| port.is_connected;
        if self
            .controller
            .bus
            .ports
            .get(place)
            .is_some_and(is_connected)
        {
            // The one before has gone at this very moment. No port misses that.
            self.swap(place, device);
        } else {
            self.controller.bus.plug(place, device);
        }
    }

    /// Exchanges a device so fast that its port never looks empty.
    pub fn swap(&mut self, place: &[u8], device: Device) {
        self.watch.forget(place);
        self.controller.swap(place, device, self.now);
        self.happen();
    }

    pub fn pull(&mut self, place: &[u8]) -> Option<Device> {
        self.watch.forget(place);
        self.controller.bus.pull(place)
    }
}

/// The world, for everybody who needs it.
#[derive(Clone)]
pub struct Shared(Rc<RefCell<World>>);

impl Shared {
    pub fn get(&self) -> RefMut<'_, World> {
        self.0.borrow_mut()
    }
}

/// One Page of registers.
pub struct PaperPage {
    world: Shared,
    address: u64,
}

impl fmt::Debug for PaperPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PaperPage({:#x})", self.address)
    }
}

impl Page for PaperPage {
    fn read(&self, place: u16) -> u32 {
        assert!(place < 4_096 && place.is_multiple_of(4));
        let mut world = self.world.get();
        world.pass(1);
        let now = world.now;
        world.controller.read(self.address + u64::from(place), now)
    }

    fn write(&self, place: u16, value: u32) {
        assert!(place < 4_096 && place.is_multiple_of(4));
        let mut world = self.world.get();
        world.pass(1);
        let now = world.now;
        let address = self.address + u64::from(place);
        world.controller.write(address, value, now);
        world.happen();
    }
}

impl Hardware for Shared {
    type Page = PaperPage;

    fn setting(&mut self, setting: Setting) -> Option<u32> {
        let world = self.get();
        let settings = world.controller.settings();
        let first = usize::from(setting.first());
        let bytes = &settings[first..first + usize::from(setting.width().bytes())];
        let value = bytes.iter().rev();
        let value = value.fold(0, |value, byte| value << 8 | u32::from(*byte));
        world.has_pci.then_some(value)
    }

    fn map(&mut self, address: DeviceAddress) -> Option<PaperPage> {
        let address = address.get();
        assert!(address.is_multiple_of(4_096));
        let mut world = self.get();
        if world.refuses_map || !world.controller.has(address) {
            return None;
        }
        assert!(world.mapped.insert(address), "a Page is mapped only once");
        drop(world);
        Some(PaperPage {
            world: self.clone(),
            address,
        })
    }

    fn message(&mut self, interrupt: u64) -> Result<(u64, u64), Failure> {
        assert_eq!(interrupt, INTERRUPT);
        let mut world = self.get();
        world.calls.push("message".into());
        world.message.map(|()| world.controller.expected)
    }

    fn switch_on(&mut self, address: u64, value: u16) -> Result<(), Failure> {
        let mut world = self.get();
        world.calls.push("switch_on".into());
        world.switch_on?;
        world.controller.switch_on(address, value);
        Ok(())
    }

    fn connect_interrupt(&mut self, interrupt: u64) -> Result<(), abi::Error> {
        assert_eq!(interrupt, INTERRUPT);
        let mut world = self.get();
        world.calls.push("connect_interrupt".into());
        world.connect?;
        world.controller.is_connected = true;
        Ok(())
    }

    fn now(&mut self) -> u64 {
        let mut world = self.get();
        world.pass(1);
        world.counter
    }

    fn pause(&mut self, milliseconds: u32) {
        let mut world = self.get();
        assert!(world.is_starting, "there can be devices that wait");
        for _ in 0..milliseconds {
            world.pass(MS);
        }
    }

    fn set_alarm(&mut self, milliseconds: u32) -> bool {
        let mut world = self.get();
        world.alarm = None;
        world.heard = None;
        world.signals.alarm = false;
        if world.has_clock && milliseconds != 0 {
            let time = u64::from(milliseconds) * MS;
            world.alarm = Some((world.now + time, world.counter + time));
        }
        world.has_clock
    }

    fn log(&mut self, line: fmt::Arguments<'_>) {
        let mut world = self.get();
        let line = line.to_string();
        assert!(!line.contains('\n') && line.is_ascii(), "{line:?}");
        let now = world.now;
        world.watch.hear(&line);
        world.lines.push((now, line));
    }

    fn connect_keyboard(&mut self) -> Result<(), Failure> {
        let mut world = self.get();
        world.connections += 1;
        world.is_connected = world.has_keyboard;
        if world.has_keyboard {
            Ok(())
        } else {
            Err(Error::NotFound.into())
        }
    }

    fn key(&mut self, usage: u8, is_down: bool) -> Result<(), Failure> {
        let mut world = self.get();
        if !world.is_connected {
            return Err(Error::Gone.into());
        }
        assert!(usage > 3, "{usage} stands for no key");
        let at = world.now;
        world.keys.push(Key { at, usage, is_down });
        world.key_error.map_or(Ok(()), |error| Err(error.into()))
    }

    fn connect_devices(&mut self, service: Service) -> Result<(), Failure> {
        let mut world = self.get();
        assert!(
            service == Service::Devices || world.settings.disks,
            "\"`no`: never connect to that\""
        );
        let now = world.now;
        world.server_of(service).connect(now)
    }

    fn ask_devices(
        &mut self,
        service: Service,
        request: usb_devices::Request,
    ) -> Result<usb_devices::Answer, Failure> {
        let world = &mut *self.get();
        let now = world.now;
        let server = match service {
            Service::Disks => &world.disks,
            Service::Devices => &world.server,
        };
        let (ends, was_connected) = (server.ends, server.is_connected);
        world.watch.check(service, &request, server, now);
        world.follow(service, &request);
        if request == usb_devices::Request::Looked && !world.is_starting {
            world.watch.check_looked(&world.controller, now);
        }
        let uses = &world.controller.uses;
        let bus = &world.controller.bus;
        let (server, other) = match service {
            Service::Disks => (&mut world.disks, &world.server),
            Service::Devices => (&mut world.server, &world.disks),
        };
        if let usb_devices::Request::Arrived { device, .. } = request {
            assert!(
                !other.has_used(device),
                "{device} was used at the other one"
            );
        }
        let is_used = |place: Option<&Place>| {
            let mut uses = uses.iter();
            uses.any(|one| match place {
                Some(place) => one.place == *place,
                // The other server can have an order of its own.
                None => !other.may_have(&one.place, bus),
            })
        };
        let answer = server.ask(request, now, bus, is_used);
        if was_connected {
            let controller = &world.controller;
            let watch = &mut world.watch;
            watch.note((service, ends), &request, &answer, server, controller, now);
        }
        world.happen();
        answer
    }

    fn read_buffer(&mut self, service: Service, place: usize, copy: &mut [u8]) {
        let world = &mut *self.get();
        let server = match service {
            Service::Disks => &world.disks,
            Service::Devices => &world.server,
        };
        let length = copy.len();
        world.watch.check_read(service, server, place, length);
        server.read(place, copy);
    }

    fn write_buffer(&mut self, service: Service, place: usize, bytes: &[u8]) {
        let world = &mut *self.get();
        let server = match service {
            Service::Disks => &mut world.disks,
            Service::Devices => &mut world.server,
        };
        world.watch.check_write(service, server, place, bytes);
        server.write(place, bytes);
    }
}

/// A root program with a program for the driver.
#[derive(Clone, Copy)]
struct Home {
    root: &'static StandIn<RootStandIn>,
    calls: Root<Calls>,
}

/// How many Pages a driver can have.
const LIMIT: u64 = 400;

/// How many computers use the same root program one after the other. It keeps a list of all
/// requests, which gets long.
const REUSES: usize = 40;

thread_local! {
    /// The root programs of the computers that are gone. The memory of a program is never freed, so
    /// thousands of computers would need several GiB otherwise.
    static SPARE: RefCell<Vec<(Home, usize)>> = const { RefCell::new(Vec::new()) };
}

/// The driver, and everything around it.
pub struct Computer {
    pub world: Shared,
    root: &'static StandIn<RootStandIn>,
    calls: Root<Calls>,
    driver: Option<Usb<Shared, Calls>>,
    /// How many requests for RAM there were when the driver had started.
    requests: usize,
    /// How often this root program can be used again.
    reuses: Cell<usize>,
    /// The server for devices that is meant wherever a function here names only a stick or an order.
    /// A test can change it at any time.
    pub service: Service,
}

impl Home {
    fn new() -> Self {
        let root: &'static _ = Box::leak(Box::new(StandIn::root()));
        root.server().limit_devices(true);
        let network: &'static _ = Box::leak(Box::new(Network::new(root)));
        let init = Root::with_calls(root.client(1));
        let limit = Limit::new(LIMIT).unwrap();
        let driver = init
            .create(limit, Priority::new(5).unwrap(), false)
            .unwrap();
        init.give_device(driver, pci::Place(0x00a0)).unwrap();
        init.begin(driver, StartAddress::new(0x40_0000).unwrap(), 0)
            .unwrap();
        let calls = network.root(driver.get());
        Self { root, calls }
    }
}

impl Drop for Computer {
    /// Gives back the RAM of the driver, so that the next computer can use it.
    fn drop(&mut self) {
        if self.reuses.get() == 0 || std::thread::panicking() {
            return;
        }
        self.driver = None;
        // One request can name 256 Pages.
        for part in 0..LIMIT.div_ceil(256) {
            let start = memory::CHOICE_START + part * 256 * 4_096;
            let start = memory::Address::new(start).unwrap();
            let range = memory::Range::new(start, memory::Pages::new(256).unwrap()).unwrap();
            let request = memory::Request::Unmap { range };
            self.calls.connection().ask(&request).unwrap();
        }
        let home = Home {
            root: self.root,
            calls: self.calls,
        };
        SPARE.with_borrow_mut(|spare| spare.push((home, self.reuses.get() - 1)));
    }
}

impl Computer {
    /// Makes a computer, whose driver does not run yet.
    pub fn new(shape: Shape) -> Self {
        let spare = SPARE.with_borrow_mut(Vec::pop);
        let (home, reuses) = spare.unwrap_or_else(|| (Home::new(), REUSES));
        Self::at(home, reuses, shape)
    }

    fn at(home: Home, reuses: usize, shape: Shape) -> Self {
        let Home { root, calls } = home;
        let mut controller = Controller::new(shape, root);
        controller.expected = (0xfee0_1004, 0x4083);
        let world = World {
            now: 77,
            controller,
            settings: Settings {
                interrupt: Some(INTERRUPT),
                number: 1,
                reset: false,
                disks: false,
            },
            has_pci: true,
            switch_on: Ok(()),
            message: Ok(()),
            connect: Ok(()),
            mapped: BTreeSet::new(),
            refuses_map: false,
            is_starting: false,
            calls: Vec::new(),
            signals: Signals::default(),
            is_steady: true,
            counter: 1_000,
            is_asleep: false,
            alarm: None,
            heard: None,
            has_clock: true,
            lag: 0,
            lines: Vec::new(),
            has_keyboard: true,
            is_connected: false,
            connections: 0,
            key_error: None,
            keys: Vec::new(),
            server: Server::new(),
            disks: Server::disks(),
            watch: Watch::default(),
            plans: Vec::new(),
        };
        Self {
            world: Shared(Rc::new(RefCell::new(world))),
            root,
            calls,
            driver: None,
            requests: 0,
            reuses: Cell::new(reuses),
            service: Service::Devices,
        }
    }

    /// A usual computer whose driver runs.
    pub fn started() -> Self {
        Self::running(Shape::default())
    }

    /// A usual computer with both servers, whose driver runs with `disks=yes`. The functions for
    /// sticks and orders mean `usb-disks`, until the test changes [`Self::service`].
    pub fn with_disks() -> Self {
        let mut computer = Self::new(Shape::default());
        computer.get().settings.disks = true;
        computer.get().disks.start();
        computer.service = Service::Disks;
        computer.start().unwrap();
        computer
    }

    /// The same as [`Self::started`] with another controller.
    pub fn running(shape: Shape) -> Self {
        let mut computer = Self::new(shape);
        computer.start().unwrap();
        computer
    }

    pub fn get(&self) -> RefMut<'_, World> {
        self.world.get()
    }

    /// Lets the root program refuse one request, after so many others.
    pub fn refuse_after(&self, count: usize) {
        self.reuses.set(0);
        let mut root = self.root.server();
        root.refuse_after(count, Error::OutOfMemory);
    }

    /// Uses up so many addresses for devices that the driver gets only those above 4 GiB.
    pub fn use_low_addresses(&self) {
        self.reuses.set(0);
        let other = Root::with_calls(self.root.client(2));
        // The addresses begin at 256 MiB, and each piece has 4 Pages.
        for _ in 0..(1 << 20) / 4 {
            let pages = memory::Pages::new(4).unwrap();
            let lent = other.device_pages(pages).unwrap();
            other.unmap_device_pages(lent).unwrap();
        }
    }

    /// All requests of the driver about RAM for the controller.
    fn count_requests(&self) -> usize {
        let root = self.root.server();
        let requests = root.requests().iter();
        let is_one = |request: &Either<memory::Request, _>| {
            matches!(
                request,
                Either::First(memory::Request::DevicePages { .. } | memory::Request::Unmap { .. })
            )
        };
        requests.filter(|(_, request)| is_one(request)).count()
    }

    pub fn start(&mut self) -> Result<(), End> {
        let settings = self.get().settings;
        self.get().is_starting = true;
        let begin = self.get().now;
        let result = start(self.calls, self.world.clone(), &settings);
        self.get().is_starting = false;
        let time = self.get().now - begin;
        assert!(time <= 6_200 * MS, "the start took {time} microseconds");
        self.requests = self.count_requests();
        match result {
            Ok(driver) => {
                self.driver = Some(driver);
                let world = self.get();
                let mut news = world.disks.news.iter();
                assert!(
                    news.all(|(_, news)| *news != News::Looked),
                    "nobody has looked at a port for a second yet"
                );
                world.controller.check();
                assert!(world.controller.commands.len() < 100);
                Ok(())
            }
            Err(end) => {
                self.check_error(end);
                Err(end)
            }
        }
    }

    /// "It ends: `ERROR usb/1: ` and the reason."
    fn check_error(&self, end: End) {
        let world = self.get();
        let number = world.settings.number;
        let start = format!("ERROR usb/{number}: ");
        let count = |lines: &[(u64, String)]| {
            let lines = lines.iter();
            lines.filter(|(_, line)| line.starts_with("ERROR")).count()
        };
        if end == End::Done {
            assert_eq!(count(&world.lines), 0, "{:?}", world.lines);
            return;
        }
        assert_eq!(count(&world.lines), 1, "{:?}", world.lines);
        let (_, last) = world.lines.last().unwrap();
        assert!(
            last.starts_with(&start) && last.len() > start.len() + 5,
            "{last}"
        );
    }

    /// Wakes the driver, as the program does.
    pub fn wake(&mut self) -> Result<(), End> {
        let signals = std::mem::take(&mut self.get().signals);
        let begin = self.get().now;
        self.get().is_asleep = false;
        if signals.alarm {
            let mut world = self.get();
            let heard = world.heard.take().unwrap_or_default();
            world.counter = world.counter.max(heard);
        }
        let result = self.driver.as_mut().unwrap().handle(signals);
        self.get().is_asleep = true;
        let time = self.get().now - begin;
        assert!(time < WORK, "the driver has worked for {time} microseconds");
        assert_eq!(
            self.count_requests(),
            self.requests,
            "all RAM is there from the start on, and stays"
        );
        let world = self.get();
        world.controller.check();
        for one in &world.controller.uses {
            assert!(
                !world.server.is_idle_at(&one.place) && !world.disks.is_idle_at(&one.place),
                "nobody has ordered the transfer at {:?}",
                one.place
            );
        }
        drop(world);
        if let Err(end) = result {
            assert_eq!(end, End::Broken);
            self.check_error(end);
            self.driver = None;
        }
        result
    }

    /// Lets so many milliseconds pass. The driver sleeps, and wakes up when something signals.
    pub fn try_run(&mut self, milliseconds: u64) -> Result<(), End> {
        let end = self.get().now + milliseconds * MS;
        self.get().happen();
        loop {
            let has_signal = self.get().signals != Signals::default();
            if has_signal {
                let lag = self.get().lag;
                self.get().is_asleep = true;
                self.get().pass(lag);
                self.wake()?;
                continue;
            }
            let misses = self.driver.as_ref().unwrap().misses_clock();
            let mut world = self.get();
            let now = world.now;
            world.is_asleep = true;
            let due = world.due().unwrap_or(u64::MAX).max(now);
            let rest = if misses { now + REST } else { u64::MAX };
            let next = due.min(rest).min(end).max(now);
            world.pass(next - now);
            let is_silent = world.signals == Signals::default();
            drop(world);
            if is_silent && misses && next >= rest {
                self.wake()?;
            }
            if next >= end && self.get().signals == Signals::default() {
                return Ok(());
            }
        }
    }

    /// The same for a driver that must go on.
    pub fn run(&mut self, milliseconds: u64) {
        if let Err(end) = self.try_run(milliseconds) {
            let lines = self.get().lines.clone();
            panic!("the driver has ended with {end:?}: {lines:?}");
        }
    }

    pub fn plug(&self, place: &[u8], device: Device) {
        self.get().plug(place, device);
    }

    pub fn pull(&self, place: &[u8]) {
        self.get().pull(place);
    }

    /// Lets a keyboard report which keys are down, and the driver look at that.
    pub fn report(&mut self, place: &[u8], report: &[u8]) {
        self.get().report(place, report);
        self.run(20);
    }

    /// Takes all keys so far, without their times.
    pub fn keys(&self) -> Vec<(u8, bool)> {
        let keys = std::mem::take(&mut self.get().keys);
        keys.iter().map(|key| (key.usage, key.is_down)).collect()
    }

    /// Takes all lines of the log so far.
    pub fn lines(&self) -> Vec<String> {
        let lines = std::mem::take(&mut self.get().lines);
        lines.into_iter().map(|(_, line)| line).collect()
    }

    /// Whether this device is configured, and a keyboard sends simple reports.
    pub fn is_in_use(&self, place: &[u8]) -> bool {
        self.get().controller.bus.device(place).is_in_use()
    }

    /// Runs until something is so. Fails after so many milliseconds.
    pub fn run_until(&mut self, limit: u64, mut is_so: impl FnMut(&mut World) -> bool) {
        let begin = self.get().now;
        while !is_so(&mut self.get()) {
            self.run(1);
            let time = self.get().now - begin;
            if time > limit * MS {
                let world = self.get();
                panic!(
                    "nothing has happened for {limit} ms: {:?}, {:?}, {:?}",
                    world.server.news, world.disks.news, world.lines
                );
            }
        }
    }

    /// Plugs in a stick, and waits until [the server](Self::service) has it.
    pub fn plug_stick(&mut self, place: &[u8], stick: Device) {
        self.plug_stick_within(place, stick, 5_000);
    }

    /// The same, but it may take so many milliseconds.
    pub fn plug_stick_within(&mut self, place: &[u8], stick: Device, limit: u64) {
        let [low, high] = [stick.description[10], stick.description[11]];
        let model = u16::from_le_bytes([low, high]);
        self.plug(place, stick);
        let service = self.service;
        self.run_until(limit, |world| {
            world.server_of(service).number(model).is_some()
        });
    }

    /// Waits until the server has the device with this model.
    pub fn wait_for(&mut self, model: u16) {
        let service = self.service;
        self.run_until(5_000, |world| {
            world.server_of(service).number(model).is_some()
        });
    }

    /// Gives an order for this model, and waits for its end.
    pub fn order(&mut self, model: u16, task: Task, data: &[u8], milliseconds: u32) -> Done {
        let service = self.service;
        {
            let mut world = self.get();
            let server = world.server_of(service);
            assert!(server.is_idle(), "one after the other");
            server.news.clear();
            server.order(model, task, data, milliseconds);
        }
        self.finish_order(milliseconds)
    }

    /// Waits for the end of an order that was given before.
    pub fn finish_order(&mut self, milliseconds: u32) -> Done {
        let mut done = None;
        // "Never more than twice that", and the times for giving up.
        let limit = 2 * u64::from(milliseconds) + 4_000;
        let service = self.service;
        self.run_until(limit, |world| {
            let news = world.server_of(service).news.iter();
            done = news.rev().find_map(|(_, news)| match news {
                News::Done(done) => Some(done.clone()),
                _ => None,
            });
            done.is_some()
        });
        done.unwrap()
    }

    pub fn send(&mut self, model: u16, bytes: &[u8]) -> Done {
        let task = Task::Send {
            bytes: bytes.len() as u64,
        };
        self.order(model, task, bytes, 5_000)
    }

    pub fn receive(&mut self, model: u16, bytes: u64) -> Done {
        self.order(model, Task::Receive { bytes }, &[], 5_000)
    }

    /// Takes everything that the driver has told the server so far.
    pub fn news(&self) -> Vec<News> {
        let news = std::mem::take(&mut self.get().server_of(self.service).news);
        news.into_iter().map(|(_, news)| news).collect()
    }

    /// Checks that the keyboard at this place works, by pressing `a` and letting it go.
    pub fn check_keyboard(&mut self, place: &[u8]) {
        self.keys();
        for report in [[0, 0, 4, 0, 0, 0, 0, 0], [0; 8]] {
            // The slowest one in these tests is asked every 256 ms.
            self.get().report(place, &report);
            self.run(270);
        }
        assert_eq!(
            self.keys(),
            [(4, true), (4, false)],
            "the keys at {place:?}"
        );
    }
}
