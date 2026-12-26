//! Everything around the driver: the time, the clock, the log, the keyboard server and the root
//! program.

use std::cell::{RefCell, RefMut};
use std::collections::BTreeSet;
use std::fmt;
use std::rc::Rc;

use protocol::memory::{self, DeviceAddress, Limit};
use protocol::pci::Setting;
use protocol::programs::{Priority, StartAddress};
use protocol::{Error, Failure, pci};
use runtime::either::Either;
use runtime::root::Root;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network, Node, StandIn};
use usb::{End, Hardware, Page, Settings, Signals, Usb, start};

use crate::bus::{Device, MS, Port};
use crate::controller::{Controller, Shape};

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
    plans: Vec<Plan>,
}

impl World {
    fn pass(&mut self, time: u64) {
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
        if std::mem::take(&mut self.controller.interrupts) {
            // Before the driver has connected its interrupt, nobody hears it.
            self.signals.interrupt |= self.controller.is_connected;
        }
        if let Some((due, counter)) = self.alarm
            && due <= now
        {
            self.alarm = None;
            self.counter = self.counter.max(counter);
            self.signals.alarm = true;
        }
    }

    fn due(&self) -> Option<u64> {
        let plan = self.plans.iter().map(|(due, _)| *due).min();
        let alarm = self.alarm.map(|(due, _)| due);
        let all = [plan, alarm, self.controller.due()];
        all.into_iter().flatten().min()
    }

    /// Does something at this moment.
    pub fn at(&mut self, time: u64, plan: impl FnOnce(&mut Self) + 'static) {
        self.plans.push((time, Box::new(plan)));
        self.plans.sort_by_key(|(due, _)| *due);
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
        self.controller.swap(place, device, self.now);
        self.happen();
    }

    pub fn pull(&mut self, place: &[u8]) -> Option<Device> {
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
}

/// The driver, and everything around it. Nothing is freed after a test, which keeps the types
/// simple.
pub struct Computer {
    pub world: Shared,
    root: &'static StandIn<RootStandIn>,
    calls: Root<Calls>,
    driver: Option<Usb<Shared, Calls>>,
    /// How many requests for RAM there were when the driver had started.
    requests: usize,
}

impl Computer {
    /// Makes a computer, whose driver does not run yet.
    pub fn new(shape: Shape) -> Self {
        Self::with_limit(shape, 400)
    }

    pub fn with_limit(shape: Shape, limit: u64) -> Self {
        let root: &'static _ = Box::leak(Box::new(StandIn::root()));
        root.server().limit_devices(true);
        let network: &'static _ = Box::leak(Box::new(Network::new(root)));
        let init = Root::with_calls(root.client(1));
        let limit = Limit::new(limit).unwrap();
        let driver = init
            .create(limit, Priority::new(5).unwrap(), false)
            .unwrap();
        init.give_device(driver, pci::Place(0x00a0)).unwrap();
        init.begin(driver, StartAddress::new(0x40_0000).unwrap(), 0)
            .unwrap();
        let mut controller = Controller::new(shape, root);
        controller.expected = (0xfee0_1004, 0x4083);
        let world = World {
            now: 77,
            controller,
            settings: Settings {
                interrupt: Some(INTERRUPT),
                number: 1,
                reset: false,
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
            has_clock: true,
            lag: 0,
            lines: Vec::new(),
            has_keyboard: true,
            is_connected: false,
            connections: 0,
            key_error: None,
            keys: Vec::new(),
            plans: Vec::new(),
        };
        Self {
            world: Shared(Rc::new(RefCell::new(world))),
            root,
            calls: network.root(driver.get()),
            driver: None,
            requests: 0,
        }
    }

    /// A usual computer whose driver runs.
    pub fn started() -> Self {
        Self::running(Shape::default())
    }

    /// The same with another controller.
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
        let mut root = self.root.server();
        root.refuse_after(count, Error::OutOfMemory);
    }

    /// Uses up so many addresses for devices that the driver gets only those above 4 GiB.
    pub fn use_low_addresses(&self) {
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
        let result = self.driver.as_mut().unwrap().handle(signals);
        self.get().is_asleep = true;
        let time = self.get().now - begin;
        assert!(time < WORK, "the driver has worked for {time} microseconds");
        assert_eq!(
            self.count_requests(),
            self.requests,
            "all RAM is there from the start on, and stays"
        );
        self.get().controller.check();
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
