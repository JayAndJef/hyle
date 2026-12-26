//! Everything around the driver: time, a clock, the card and the server on paper, and the loop of
//! the program.

use std::cell::{RefCell, RefMut};
use std::collections::BTreeSet;
use std::fmt;
use std::rc::Rc;

use protocol::memory::DeviceAddress;
use protocol::network_cards::{Answer, Request};
use protocol::pci::{Setting, Width};
use protocol::{Error, Failure};
use runtime::root::Root;
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;
use virtio_net::{Driver, End, Hardware, Next, Signals, start};

use crate::card::{MESSAGE, PaperCard};
use crate::net::PaperNet;

/// A second, in microseconds.
pub const SECOND: u64 = 1_000_000;
pub const MS: u64 = 1_000;

/// Something that the card does.
pub type Act = fn(&mut PaperCard);

pub struct World {
    pub root: &'static StandIn<RootStandIn>,
    /// The time, in microseconds.
    pub now: u64,
    pub has_clock: bool,
    alarm: Option<u64>,
    pub alarms: u32,
    /// What the program has not heard yet.
    pub signals: Signals,
    pub card: PaperCard,
    pub net: Option<PaperNet>,
    /// How many servers there have been.
    nets: u64,
    /// To which one the driver is connected.
    connection: Option<u64>,
    /// When the driver has tried to connect.
    pub attempts: Vec<u64>,
    pub mapped: BTreeSet<u64>,
    pub has_pci: bool,
    pub switch_on: Result<(), Failure>,
    pub is_limited: bool,
    pub log: Vec<String>,
    /// How long the next `exchange` takes, and what the card does meanwhile.
    pub slow_exchange: Option<(u64, Act)>,
}

#[derive(Clone)]
pub struct Shared(Rc<RefCell<World>>);

impl Shared {
    pub fn new() -> Self {
        let root: &'static _ = Box::leak(Box::new(StandIn::root()));
        Self(Rc::new(RefCell::new(World {
            root,
            now: 77 * SECOND,
            has_clock: true,
            alarm: None,
            alarms: 0,
            signals: Signals::default(),
            card: PaperCard::new(root),
            net: Some(PaperNet::new(1)),
            nets: 1,
            connection: None,
            attempts: Vec::new(),
            mapped: BTreeSet::new(),
            has_pci: true,
            switch_on: Ok(()),
            is_limited: false,
            log: Vec::new(),
            slow_exchange: None,
        })))
    }

    pub fn get(&self) -> RefMut<'_, World> {
        self.0.borrow_mut()
    }

    pub fn card(&self) -> RefMut<'_, PaperCard> {
        RefMut::map(self.get(), |world| &mut world.card)
    }

    /// The server that runs.
    pub fn net(&self) -> RefMut<'_, PaperNet> {
        RefMut::map(self.get(), |world| world.net.as_mut().unwrap())
    }
}

impl World {
    /// Ends the server.
    pub fn end_net(&mut self) {
        if let Some(net) = self.net.take() {
            self.signals.net_ended |= self.connection == Some(net.number);
        }
    }

    /// Starts a server, if there is none.
    pub fn start_net(&mut self) {
        if self.net.is_none() {
            self.nets += 1;
            self.net = Some(PaperNet::new(self.nets));
        }
    }

    /// Ends the clock. If there is another one at once, a test sets `has_clock` again.
    pub fn end_clock(&mut self) {
        self.has_clock = false;
        self.signals.clock_ended |= self.alarm.take().is_some();
    }
}

impl virtio::Hardware for Shared {
    type Page = PaperPage;

    fn setting(&mut self, setting: Setting) -> Option<u32> {
        let world = self.get();
        let first = usize::from(setting.first());
        let count = usize::from(setting.width().bytes());
        let mut value = [0xff; 4];
        if !world.card.is_gone {
            value = [0; 4];
            value[..count].copy_from_slice(&world.card.settings[first..first + count]);
        }
        world.has_pci.then_some(u32::from_le_bytes(value))
    }

    fn switch_on(&mut self) -> Result<(), Failure> {
        let mut world = self.get();
        world.card.is_on = world.switch_on.is_ok();
        world.switch_on
    }

    fn map(&mut self, address: DeviceAddress) -> Option<PaperPage> {
        let address = address.get();
        if !PaperCard::has(address) {
            return None;
        }
        assert!(self.get().mapped.insert(address), "it is mapped already");
        Some(PaperPage(self.clone(), address))
    }

    fn message(&mut self) -> (u64, u32) {
        MESSAGE
    }

    fn is_limited(&self) -> bool {
        self.get().is_limited
    }
}

impl Hardware for Shared {
    fn now(&mut self) -> u64 {
        self.get().now
    }

    fn pause(&mut self, milliseconds: u32) {
        self.get().now += u64::from(milliseconds) * MS;
    }

    fn set_alarm(&mut self, milliseconds: u32) -> bool {
        let mut world = self.get();
        world.alarms += 1;
        world.alarm = world
            .has_clock
            .then_some(world.now + u64::from(milliseconds) * MS);
        world.has_clock
    }

    fn log(&mut self, line: fmt::Arguments<'_>) {
        self.get().log.push(line.to_string());
    }

    fn connect_net(&mut self) -> Result<(), Failure> {
        let mut world = self.get();
        let now = world.now;
        world.attempts.push(now);
        world.connection = None;
        let net = world.net.as_mut().ok_or(Error::NotFound)?;
        // Whoever listens gets a first signal.
        net.signals = true;
        world.connection = Some(net.number);
        Ok(())
    }

    fn ask_net(&mut self, request: Request) -> Result<Answer, Failure> {
        let mut world = self.get();
        if matches!(request, Request::Exchange { .. })
            && let Some((takes, act)) = world.slow_exchange.take()
        {
            world.now += takes;
            act(&mut world.card);
        }
        let connection = world.connection;
        let net = world.net.as_mut();
        let net = net.filter(|net| connection == Some(net.number));
        net.ok_or(Error::Gone)?.ask(request)
    }

    fn read_buffer(&mut self, place: u64, copy: &mut [u8]) {
        let place = usize::try_from(place).unwrap();
        assert!(place >= 64 * 2_048);
        copy.copy_from_slice(&self.net().buffer[place..place + copy.len()]);
    }

    fn write_buffer(&mut self, place: u64, bytes: &[u8]) {
        let place = usize::try_from(place).unwrap();
        assert!(place + bytes.len() <= 64 * 2_048);
        // If the server has ended, the bytes go nowhere.
        if let Some(net) = self.get().net.as_mut() {
            net.buffer[place..place + bytes.len()].copy_from_slice(bytes);
        }
    }
}

/// A Page with registers.
pub struct PaperPage(Shared, u64);

impl fmt::Debug for PaperPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PaperPage({:#x})", self.1)
    }
}

impl virtio::Page for PaperPage {
    fn read(&self, place: u16, width: Width) -> u32 {
        let mut world = self.0.get();
        let now = world.now;
        world.card.read(self.1 + u64::from(place), width, now)
    }

    fn write(&self, place: u16, width: Width, value: u32) {
        let mut world = self.0.get();
        let now = world.now;
        world
            .card
            .write(self.1 + u64::from(place), width, value, now);
    }
}

/// The program: the driver, and the loop around it.
pub struct Program {
    pub world: Shared,
    pub driver: Driver<Shared>,
    next: Next,
    pub rounds: u32,
}

impl Program {
    /// Starts the program, as `init` does after a reset.
    pub fn start(world: &Shared, number: u64) -> Result<Self, End> {
        {
            let mut world = world.get();
            // `pci` has switched the card off, and the old program is gone.
            world.card.is_on = false;
            world.card.interrupts = false;
            world.mapped.clear();
            world.alarm = None;
            world.connection = None;
            world.signals = Signals::default();
            if let Some(net) = &mut world.net {
                net.card = None;
            }
        }
        let root = Root::with_calls(world.get().root.client(number));
        let driver = start(&root, world.clone())?;
        let mut program = Self {
            world: world.clone(),
            driver,
            next: Next::Again,
            rounds: 0,
        };
        program.settle()?;
        Ok(program)
    }

    /// Lets the driver work until it waits for something that takes time.
    pub fn settle(&mut self) -> Result<(), End> {
        for _ in 0..10_000 {
            let signals = {
                let mut world = self.world.get();
                let is_woken = std::mem::take(&mut world.card.interrupts);
                let connection = world.connection;
                if let Some(net) = &mut world.net {
                    let signals = std::mem::take(&mut net.signals);
                    world.signals.net_signalled |= signals && connection.is_some();
                }
                let signals = std::mem::take(&mut world.signals);
                let is_idle = signals == Signals::default() && !is_woken;
                if is_idle && self.next != Next::Again {
                    return Ok(());
                }
                signals
            };
            self.rounds += 1;
            self.next = self.driver.handle(signals)?;
        }
        panic!("the driver never rests");
    }

    /// Lets so much time pass.
    pub fn pass(&mut self, microseconds: u64) -> Result<(), End> {
        let end = self.world.get().now + microseconds;
        loop {
            self.settle()?;
            let mut world = self.world.get();
            let soon = (self.next == Next::Soon).then_some(world.now + 20 * MS);
            let due = world.alarm.into_iter().chain(soon).min();
            let Some(due) = due.filter(|due| *due <= end) else {
                world.now = end;
                return Ok(());
            };
            world.now = world.now.max(due);
            if world.alarm.is_some_and(|alarm| alarm <= due) {
                world.alarm = None;
                world.signals.alarm = true;
            } else {
                self.next = Next::Again;
            }
        }
    }
}
