//! Everything around the driver: time, a clock, the keyboard server, the log, and the controller
//! on paper. The program is on paper too: it calls the driver as `src/bin/server.rs` does.

use std::cell::{RefCell, RefMut};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;

use protocol::memory::{DeviceAddress, Limit};
use protocol::pci::{Place, Setting};
use protocol::programs::{Priority, StartAddress};
use protocol::usb_devices;
use protocol::{Error, Failure, ProgramNumber};
use runtime::root::Root;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, StandIn};
use usb::{End, Hardware, Page, Service, Settings, Signals, Usb, start};

use crate::bus::Device;
use crate::paper::{Build, MESSAGE, Paper};
use crate::server::Server;

type Calls = Client<'static, RootStandIn>;

/// The number of the interrupt.
pub const INTERRUPT: u64 = 131;

/// Something that happens at a certain time, also while the driver works.
type Event = Box<dyn FnOnce(&mut World)>;

pub struct World {
    pub root: &'static StandIn<RootStandIn>,
    /// The number of the program.
    pub driver: ProgramNumber,
    pub paper: Paper,
    /// The time, in microseconds.
    pub now: u64,
    /// How much time each access to a register takes.
    pub tick: u64,
    /// Whether the counter goes on while the processor sleeps, and how much time it has missed.
    pub is_steady: bool,
    missed: u64,
    is_asleep: bool,
    pub has_clock: bool,
    /// When the alarm comes, and what the counter shows then at least.
    alarm: Option<(u64, u64)>,
    /// What the counter shows at least when the program hears of the alarm that has come.
    catches_up: Option<u64>,
    /// How often an alarm was set.
    pub alarms: usize,
    signals: Signals,
    /// The number of the keyboard server that runs.
    pub keyboard: Option<u64>,
    /// The one to which the driver is connected.
    connected: Option<u64>,
    /// How many servers there have been.
    keyboards: u64,
    /// What the server answers instead of success.
    pub refusal: Option<Failure>,
    /// `usb-devices`, and `usb-disks`, which the driver may ask for only with the setting `disks`.
    pub server: Server,
    pub disks: Server,
    pub has_disks: bool,
    /// Before this time, nobody hears that a server has ended: its memory is still being freed.
    pub hears_ends_at: u64,
    /// Whether a device can have lied about what it is, or the driver has slept while one came. Then
    /// nobody knows if the driver had to offer it before `looked`.
    pub can_miss: bool,
    /// Every key that has arrived, with its time.
    pub keys: Vec<(u64, u8, bool)>,
    /// The number of keys that had arrived when each server started.
    pub starts: Vec<usize>,
    pub log: Vec<(u64, String)>,
    mapped: BTreeSet<u64>,
    /// What the driver does not get.
    pub has_pci: bool,
    pub has_registers: bool,
    pub message: Result<(u64, u64), Failure>,
    pub switch_on: Result<(), Failure>,
    pub interrupt: Result<(), abi::Error>,
    has_interrupt: bool,
    events: BTreeMap<(u64, u64), Event>,
    count: u64,
}

/// The world, for everybody who needs it.
#[derive(Clone)]
pub struct Shared(Rc<RefCell<World>>);

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Shared")
    }
}

/// The number of the model of a device.
fn model(device: &Device) -> u16 {
    u16::from_le_bytes([device.description[10], device.description[11]])
}

impl Drop for World {
    /// The next computer of this test can use the memory again.
    fn drop(&mut self) {
        self.root.server().give_memory_back();
    }
}

impl World {
    /// Returns when something happens next.
    fn due(&self) -> Option<u64> {
        let event = self.events.keys().next().map(|(due, _)| *due);
        let alarm = self.alarm.map(|(due, _)| due);
        let [server, disks] = [&self.server, &self.disks].map(|one| one.script.and(one.due));
        let dues = [self.paper.due(), alarm, event, server, disks];
        dues.into_iter().flatten().min()
    }

    /// Lets the counter stand still until then.
    fn go_to(&mut self, time: u64) {
        if self.is_asleep && !self.is_steady {
            self.missed += time.saturating_sub(self.now);
        }
        self.now = self.now.max(time);
    }

    /// Lets time pass until then.
    pub fn pass_to(&mut self, end: u64) {
        while let Some(due) = self.due()
            && due <= end
        {
            self.go_to(due);
            self.paper.pass_to(self.now);
            if let Some((due, counter)) = self.alarm
                && due <= self.now
            {
                self.catches_up = Some(counter);
                self.alarm = None;
                self.signals.alarm = true;
            }
            let now = self.now;
            for server in [&mut self.server, &mut self.disks] {
                if server.due.is_some_and(|due| due <= now) {
                    server.work(now);
                }
            }
            if let Some(entry) = self.events.first_entry()
                && entry.key().0 <= self.now
            {
                entry.remove()(self);
            }
        }
        self.go_to(end);
        self.paper.pass_to(self.now);
    }

    /// Lets something happen after so many microseconds.
    pub fn after(&mut self, time: u64, event: impl FnOnce(&mut Self) + 'static) {
        self.count += 1;
        let key = (self.now + time, self.count);
        self.events.insert(key, Box::new(event));
    }

    /// Returns one of the two servers.
    pub fn server_of(&mut self, service: Service) -> &mut Server {
        match service {
            Service::Disks => &mut self.disks,
            Service::Devices => &mut self.server,
        }
    }

    pub fn end_clock(&mut self) {
        if std::mem::take(&mut self.has_clock) {
            self.alarm = None;
            self.signals.clock_ended = true;
        }
    }

    pub fn start_keyboard(&mut self) {
        self.keyboards += 1;
        self.keyboard = Some(self.keyboards);
        self.starts.push(self.keys.len());
    }

    /// Checks that the driver may call `looked` now. Whatever the driver believes, this looks at the
    /// devices themselves.
    fn check_looked(&mut self) {
        let now = self.now;
        let offers = [&self.disks, &self.server].map(|server| server.offers.clone());
        let offered: Vec<u16> = offers.iter().flatten().map(|(.., model)| *model).collect();
        for off in &self.paper.links_off {
            assert!(now >= off + 1_000_000, "a port was switched off at {off}");
        }
        self.paper.each_powered(&mut |way, since, device| {
            if let Some(since) = since {
                assert!(
                    now >= since + 1_000_000,
                    "{way:?} has power only since {since}"
                );
            }
            let Some(device) = device else {
                return;
            };
            // A hub tells of a change every 256 ms at most, but answers every request at once.
            let is_new = device.plugged_at + 30_000 > now;
            let model = model(device);
            if let ([port], true) = (&way[..], device.speed.is_usb3() && !is_new)
                && self.paper.link(*port) != 0
            {
                // Its connection does not work, and the driver has tried everything.
                let resets = self.paper.link_resets.iter();
                assert!(resets.filter(|(other, _)| other == port).count() >= 3);
                return;
            }
            if is_new || self.can_miss {
                return;
            }
            if device.hub.is_some() {
                assert!(device.is_configured, "nobody knows what is behind {way:?}");
            }
            if device.stick.is_some() {
                assert!(
                    offered.contains(&model),
                    "{way:?} was not offered: {offered:x?}"
                );
            } else {
                assert!(!device.has_storage(), "{way:?} has storage");
            }
        });
        if self.can_miss {
            return;
        }
        for (at, device) in &self.paper.gone {
            let is_known = device.stick.is_some() && offered.contains(&model(device));
            let is_open = device.has_storage() || device.description[4] == 9;
            // The driver can have missed one that was there for a moment.
            let is_seen = at.saturating_sub(device.plugged_at.max(device.connected_at)) > 30_000;
            if is_open && !is_known && is_seen {
                assert!(now >= at + 1_000_000, "{device:?} is gone since {at}");
            }
        }
        for port in 1..=self.paper.build.fast_ports {
            // A hub works only through its other half.
            let device = self.paper.device(&[port]);
            let is_hub = device.is_some_and(|device| device.description[4] == 9);
            if is_hub && self.paper.link(port) == 4 && !self.paper.build.has_inner_hub {
                let half = self.paper.build.fast_ports + port;
                assert!(self.paper.device(&[half]).is_some(), "{port} has no half");
            }
        }
    }

    /// Takes the reasons to wake the program, if there are any.
    fn take_signals(&mut self) -> Option<Signals> {
        let mut signals = std::mem::take(&mut self.signals);
        if let Some(counter) = self.catches_up.take() {
            // Now the program knows how much time has passed at least.
            self.missed = self.missed.min(self.now - counter);
        }
        signals.interrupt = std::mem::take(&mut self.paper.interrupts) != 0;
        let can_hear = self.now >= self.hears_ends_at;
        for service in Service::ALL {
            let server = self.server_of(service);
            let signals = signals.of_mut(service);
            signals.has_order |= std::mem::take(&mut server.has_signalled);
            if can_hear {
                signals.has_ended |= std::mem::take(&mut server.has_ended);
            }
        }
        assert!(!signals.interrupt || self.has_interrupt);
        (signals != Signals::default()).then_some(signals)
    }
}

impl Shared {
    pub fn get(&self) -> RefMut<'_, World> {
        self.0.borrow_mut()
    }

    fn tick(&self) -> RefMut<'_, World> {
        let mut world = self.get();
        let end = world.now + world.tick;
        world.pass_to(end);
        world
    }
}

impl Hardware for Shared {
    type Page = PaperPage;

    fn setting(&mut self, setting: Setting) -> Option<u32> {
        let world = self.get();
        let first = usize::from(setting.first());
        let last = first + usize::from(setting.width().bytes());
        let bytes = world.paper.settings[first..last].iter().rev();
        let value = bytes.fold(0, |value, byte| value << 8 | u32::from(*byte));
        world.has_pci.then_some(value)
    }

    fn map(&mut self, address: DeviceAddress) -> Option<PaperPage> {
        let address = address.get();
        assert_eq!(address % 4_096, 0);
        let mut world = self.get();
        if !world.paper.has(address) || !world.has_registers {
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
        self.get().message
    }

    fn switch_on(&mut self, address: u64, value: u16) -> Result<(), Failure> {
        let mut world = self.get();
        world.switch_on?;
        let paper = &mut world.paper;
        // Registers with random contents can look like a reset that has worked.
        let has_reset = paper.resets > 0 || paper.junk.is_some();
        assert!(has_reset, "it could still use old addresses");
        paper.is_on = true;
        if address == 0 {
            assert!(paper.build.has_table && value == 0);
        } else {
            assert!(paper.build.has_message);
            assert_eq!((address, value.into()), MESSAGE);
            paper.own_message = Some((address, value));
        }
        Ok(())
    }

    fn connect_interrupt(&mut self, interrupt: u64) -> Result<(), abi::Error> {
        assert_eq!(interrupt, INTERRUPT);
        let mut world = self.get();
        world.has_interrupt = world.interrupt.is_ok();
        world.interrupt
    }

    fn now(&mut self) -> u64 {
        let world = self.tick();
        world.now - world.missed
    }

    fn pause(&mut self, milliseconds: u32) {
        let mut world = self.get();
        assert!(!world.has_interrupt || world.paper.count_slots() == 0);
        let end = world.now + 1_000 * u64::from(milliseconds);
        world.pass_to(end);
    }

    fn set_alarm(&mut self, milliseconds: u32) -> bool {
        let mut world = self.get();
        world.alarms += 1;
        world.catches_up = None;
        if !world.is_steady {
            // The program drops the signal of the old one.
            world.signals.alarm = false;
        }
        let due = world.now + 1_000 * u64::from(milliseconds);
        let alarm = (due, due - world.missed);
        world.alarm = (milliseconds != 0 && world.has_clock).then_some(alarm);
        world.has_clock
    }

    fn log(&mut self, line: fmt::Arguments<'_>) {
        let mut world = self.get();
        let line = (world.now, line.to_string());
        assert!(line.1.bytes().all(|byte| (b' '..=b'~').contains(&byte)));
        world.log.push(line);
    }

    fn connect_keyboard(&mut self) -> Result<(), Failure> {
        let mut world = self.get();
        world.connected = world.keyboard;
        world.connected.map(drop).ok_or(Error::NotFound.into())
    }

    fn key(&mut self, usage: u8, is_down: bool) -> Result<(), Failure> {
        let mut world = self.get();
        if world.connected.is_none() || world.connected != world.keyboard {
            return Err(Error::Gone.into());
        }
        if let Some(refusal) = world.refusal {
            return Err(refusal);
        }
        let key = (world.now, usage, is_down);
        world.keys.push(key);
        Ok(())
    }

    fn connect_devices(&mut self, service: Service) -> Result<(), Failure> {
        let mut world = self.get();
        assert!(service == Service::Devices || world.has_disks);
        let now = world.now;
        world.server_of(service).connect(now)
    }

    fn is_running(&mut self, service: Service) -> bool {
        self.get().server_of(service).is_running()
    }

    fn ask_devices(
        &mut self,
        service: Service,
        request: usb_devices::Request,
    ) -> Result<usb_devices::Answer, Failure> {
        let mut world = self.get();
        match request {
            usb_devices::Request::Arrived { device, .. } => {
                let last = world.server.last.max(world.disks.last);
                assert!(device > last, "the number {device} was used already");
            }
            usb_devices::Request::Looked => world.check_looked(),
            _ => {}
        }
        let (now, has_disks) = (world.now, world.has_disks);
        let uses_data = world.paper.uses_data(service, has_disks);
        world.server_of(service).ask(request, now, uses_data)
    }

    fn read_buffer(&mut self, service: Service, place: usize, copy: &mut [u8]) {
        self.get().server_of(service).read(place, copy);
    }

    fn write_buffer(&mut self, service: Service, place: usize, bytes: &[u8]) {
        self.get().server_of(service).write(place, bytes);
    }
}

/// A Page with registers.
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
        let address = self.address + u64::from(place);
        self.world.tick().paper.read(address)
    }

    fn write(&self, place: u16, value: u32) {
        assert!(place < 4_096 && place.is_multiple_of(4));
        let address = self.address + u64::from(place);
        self.world.tick().paper.write(address, value);
    }
}

/// The program with its driver.
pub struct Computer {
    pub world: Shared,
    pub usb: Usb<Shared, Calls>,
    /// How the program has ended.
    pub end: Option<End>,
    /// How often the driver was called, and when it was the last time.
    pub calls: usize,
    last_call: u64,
}

/// Makes a world, and starts the driver in it. Returns the world too if the program ends.
pub fn try_start(
    build: Build,
    settings: Settings,
    change: impl FnOnce(&mut World),
) -> (Shared, Result<Computer, End>) {
    let root: &'static _ = Box::leak(Box::new(StandIn::root()));
    let init = Root::with_calls(root.client(1));
    // As `init` does it.
    let limit = Limit::new(400).unwrap();
    let driver = init
        .create(limit, Priority::new(5).unwrap(), false)
        .unwrap();
    init.give_device(driver, Place(24)).unwrap();
    init.begin(driver, StartAddress::new(0x40_0000).unwrap(), 0)
        .unwrap();
    let mut world = World {
        root,
        driver,
        paper: Paper::new(root, build),
        now: 77,
        tick: 1,
        is_steady: true,
        missed: 0,
        is_asleep: false,
        has_clock: true,
        alarm: None,
        catches_up: None,
        alarms: 0,
        signals: Signals::default(),
        keyboard: None,
        connected: None,
        keyboards: 0,
        refusal: None,
        server: Server::default(),
        disks: Server::disks(),
        has_disks: settings.disks,
        hears_ends_at: 0,
        can_miss: false,
        keys: Vec::new(),
        starts: Vec::new(),
        log: Vec::new(),
        mapped: BTreeSet::new(),
        has_pci: true,
        has_registers: true,
        message: Ok(MESSAGE),
        switch_on: Ok(()),
        interrupt: Ok(()),
        has_interrupt: false,
        events: BTreeMap::new(),
        count: 0,
    };
    world.paper.now = world.now;
    world.start_keyboard();
    change(&mut world);
    let world = Shared(Rc::new(RefCell::new(world)));
    let calls = Root::with_calls(root.client(driver.get()));
    let usb = start(calls, world.clone(), &settings);
    let computer = usb.map(|usb| Computer {
        world: world.clone(),
        usb,
        end: None,
        calls: 0,
        last_call: 0,
    });
    (world, computer)
}

/// The settings that `init` gives the program.
pub const SETTINGS: Settings = Settings {
    interrupt: Some(INTERRUPT),
    number: 1,
    reset: false,
    disks: false,
};

impl Computer {
    pub fn new(build: Build) -> Self {
        Self::with(build, |_| {})
    }

    /// The same, after a change to the world.
    pub fn with(build: Build, change: impl FnOnce(&mut World)) -> Self {
        let (world, computer) = try_start(build, SETTINGS, change);
        computer.unwrap_or_else(|end| panic!("{end:?}: {:?}", world.get().log))
    }

    /// A computer with both servers, and the setting `disks`.
    pub fn with_disks(build: Build, change: impl FnOnce(&mut World)) -> Self {
        let settings = Settings {
            disks: true,
            ..SETTINGS
        };
        let (world, computer) = try_start(build, settings, |world| {
            world.server.start();
            world.disks.start();
            change(world);
        });
        computer.unwrap_or_else(|end| panic!("{end:?}: {:?}", world.get().log))
    }

    /// Lets so many milliseconds pass.
    pub fn wait(&mut self, milliseconds: u64) {
        let end = self.world.get().now + 1_000 * milliseconds;
        let mut calls = (0, 0);
        while self.end.is_none() {
            let mut world = self.world.get();
            let signals = world.take_signals();
            let now = world.now;
            if signals.is_none() {
                let due = world.due();
                // Without a clock, the program looks for one again and again.
                let look = self.usb.misses_clock();
                let look = look.then_some((self.last_call + 20_000).max(now));
                let next = due.into_iter().chain(look).min();
                let next = next.unwrap_or(u64::MAX);
                if next > end {
                    world.pass_to(end);
                    let servers = [&world.server, &world.disks].into_iter();
                    let can_hear = world.now >= world.hears_ends_at;
                    let has_news = |one: &Server| one.has_signalled || one.has_ended && can_hear;
                    let is_quiet = !{ servers }.any(has_news);
                    let is_quiet = is_quiet && world.paper.interrupts == 0;
                    if world.signals == Signals::default() && is_quiet {
                        break;
                    }
                    continue;
                }
                world.pass_to(next);
                if look != Some(next) {
                    continue;
                }
            }
            drop(world);
            calls = if calls.0 == now {
                (now, calls.1 + 1)
            } else {
                (now, 0)
            };
            assert!(calls.1 < 100, "the driver does not come to rest");
            self.handle(signals.unwrap_or_default());
        }
    }

    /// Lets time pass without calling the driver, as if the program did not get the processor.
    pub fn sleep(&mut self, milliseconds: u64) {
        let mut world = self.world.get();
        let end = world.now + 1_000 * milliseconds;
        world.pass_to(end);
    }

    pub fn handle(&mut self, signals: Signals) {
        self.world.get().is_asleep = false;
        self.calls += 1;
        self.last_call = self.world.get().now;
        self.end = self.usb.handle(signals).err();
        let mut world = self.world.get();
        world.paper.check();
        assert_eq!(
            world.paper.lost_reports, 0,
            "the two sides count differently"
        );
        world.is_asleep = true;
    }

    pub fn plug(&mut self, way: &[u8], device: Device) {
        let mut world = self.world.get();
        assert!(world.paper.plug(way, Some(device)).is_none());
    }

    pub fn pull(&mut self, way: &[u8]) {
        let mut world = self.world.get();
        assert!(world.paper.plug(way, None).is_some());
    }

    /// Lets a keyboard send this report.
    pub fn press(&mut self, way: &[u8], report: [u8; 8]) {
        self.report(way, &report);
    }

    pub fn report(&mut self, way: &[u8], report: &[u8]) {
        let mut world = self.world.get();
        let device = world.paper.device(way).unwrap();
        device.reports.push_back(report.to_vec());
    }

    /// Returns the keys that have arrived since the last call.
    pub fn keys(&mut self) -> Vec<(u8, bool)> {
        let keys = std::mem::take(&mut self.world.get().keys);
        let keys = keys.into_iter();
        keys.map(|(_, usage, is_down)| (usage, is_down)).collect()
    }

    /// Returns the lines of the log since the last call.
    pub fn log(&mut self) -> Vec<String> {
        let log = std::mem::take(&mut self.world.get().log);
        log.into_iter().map(|(_, line)| line).collect()
    }

    /// Checks that this keyboard works.
    #[track_caller]
    pub fn try_keyboard(&mut self, way: &[u8]) {
        self.keys();
        self.press(way, [0, 0, 0x1d, 0, 0, 0, 0, 0]);
        self.press(way, [0; 8]);
        self.wait(100);
        assert_eq!(
            self.keys(),
            [(0x1d, true), (0x1d, false)],
            "{:?}",
            self.log()
        );
    }
}
