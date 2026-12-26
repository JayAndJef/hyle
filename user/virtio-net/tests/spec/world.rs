//! Everything around the driver: time, a clock, the log, and the loop of the program. It checks
//! after each round whether the driver may rest.

use std::cell::{RefCell, RefMut};
use std::collections::BTreeSet;
use std::fmt;
use std::rc::Rc;

use protocol::memory::DeviceAddress;
use protocol::network_cards::{Answer, Request};
use protocol::pci::{Setting, Width};
use protocol::{Error, Failure, TypedAnswer, TypedRequest};
use runtime::root::Root;
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;
use virtio_net::{Driver, End, Hardware, Next, Signals};

use crate::card::{Card, Layout, MESSAGE, RECEIVE, SEND, STATUS};
use crate::net::{Net, PLACE, PLACES};

pub const SECOND: u64 = 1_000_000;
pub const MS: u64 = 1_000;

/// Something that happens by itself.
#[derive(Clone, Debug)]
pub enum Event {
    /// `net` ends.
    EndNet,
    /// `net` ends, and there is a new one at once.
    ReplaceNet,
    StartNet,
    EndClock,
    StartClock,
    /// A packet arrives, if the card has a place for it.
    Arrive(Vec<u8>),
    /// The card sends all that wait.
    SendAll,
    Plug(bool),
    /// The card asks for a reset.
    Fail,
    /// The card does not answer any more.
    Vanish,
    Scribble(u8),
    /// The card writes these bytes to this address.
    Overwrite(u64, Vec<u8>),
    /// `net` wants a packet sent.
    Send(Vec<u8>),
}

pub struct World {
    pub root: &'static StandIn<RootStandIn>,
    /// The time in microseconds.
    pub now: u64,
    pub has_clock: bool,
    pub alarm: Option<u64>,
    pub signals: Signals,
    pub card: Card,
    pub net: Option<Net>,
    nets: u64,
    connection: Option<u64>,
    /// Why connecting fails, although there is a server.
    pub refuses_connection: Option<Failure>,
    /// When the driver has tried to connect, and whether it has worked.
    pub attempts: Vec<(u64, bool)>,
    pub has_pci: bool,
    pub switch_on: Result<(), Failure>,
    pub is_limited: bool,
    /// Registers that the program may not map.
    pub forbidden: BTreeSet<u64>,
    mapped: BTreeSet<u64>,
    /// How often `pci` was asked to switch the card on, and the program for its interrupt.
    pub switched_on: u32,
    pub messages: u32,
    pub log: Vec<String>,
    /// How often the driver has used anything of this trait.
    pub steps: u64,
    /// What happens at which step, and at which time.
    pub at_step: Vec<(u64, Event)>,
    pub at_time: Vec<(u64, Event)>,
    /// So many steps without any time are too many.
    idle_steps: u32,
    /// Packets that have arrived and were right, in the order of the used ring.
    pub arrived: Vec<Vec<u8>>,
}

#[derive(Clone)]
pub struct Shared(Rc<RefCell<World>>);

impl Shared {
    pub fn new() -> Self {
        Self::with(Layout::usual())
    }

    pub fn with(layout: Layout) -> Self {
        let root: &'static _ = Box::leak(Box::new(StandIn::root()));
        Self(Rc::new(RefCell::new(World {
            root,
            now: 1_234 * SECOND,
            has_clock: true,
            alarm: None,
            signals: Signals::default(),
            card: Card::with(root, layout),
            net: Some(Net::new(1)),
            nets: 1,
            connection: None,
            refuses_connection: None,
            attempts: Vec::new(),
            has_pci: true,
            switch_on: Ok(()),
            is_limited: false,
            forbidden: BTreeSet::new(),
            mapped: BTreeSet::new(),
            switched_on: 0,
            messages: 0,
            log: Vec::new(),
            steps: 0,
            at_step: Vec::new(),
            at_time: Vec::new(),
            idle_steps: 0,
            arrived: Vec::new(),
        })))
    }

    pub fn get(&self) -> RefMut<'_, World> {
        self.0.borrow_mut()
    }

    pub fn card(&self) -> RefMut<'_, Card> {
        RefMut::map(self.get(), |world| &mut world.card)
    }

    /// The server that runs.
    pub fn net(&self) -> RefMut<'_, Net> {
        RefMut::map(self.get(), |world| world.net.as_mut().unwrap())
    }

    /// The driver has done one more thing.
    fn step(&self) -> RefMut<'_, World> {
        let mut world = self.get();
        world.steps += 1;
        world.idle_steps += 1;
        assert!(
            world.idle_steps < 3_000_000,
            "the driver never comes to an end"
        );
        while let Some(index) = {
            let steps = world.steps;
            world.at_step.iter().position(|(step, _)| *step <= steps)
        } {
            let (_, event) = world.at_step.remove(index);
            world.happen(event);
        }
        world
    }
}

impl World {
    pub fn happen(&mut self, event: Event) {
        match event {
            Event::EndNet => self.end_net(),
            Event::ReplaceNet => {
                self.end_net();
                self.start_net();
            }
            Event::StartNet => self.start_net(),
            Event::EndClock => {
                self.has_clock = false;
                self.signals.clock_ended |= self.alarm.take().is_some();
            }
            Event::StartClock => self.has_clock = true,
            Event::Arrive(packet) => {
                self.arrive(0, &packet);
            }
            Event::SendAll => while self.card.send(0) {},
            Event::Plug(has_cable) => self.card.plug(has_cable),
            Event::Fail => self.card.fail(),
            Event::Vanish => self.card.is_gone = true,
            Event::Scribble(junk) => {
                if self.card.is_live() {
                    self.card.scribble(junk);
                }
            }
            Event::Overwrite(address, bytes) => {
                if self.card.is_live() {
                    self.card.store(address, &bytes);
                }
            }
            Event::Send(packet) => {
                if let Some(net) = &mut self.net {
                    net.send(&packet);
                }
            }
        }
    }

    /// Lets a right packet arrive. Returns whether the card had a place.
    pub fn arrive(&mut self, which: usize, packet: &[u8]) -> bool {
        let has_place = self.card.arrive_at(which, packet);
        if has_place {
            self.arrived.push(packet.to_vec());
        }
        has_place
    }

    /// The driver has ended, and `pci` has switched the card off. `net` has heard of it.
    pub fn restart(&mut self) {
        self.card.is_on = false;
        self.card.interrupts = false;
        self.card.times_ready = 0;
        self.mapped.clear();
        self.attempts.clear();
        self.alarm = None;
        self.connection = None;
        self.signals = Signals::default();
        if let Some(net) = &mut self.net {
            net.known = None;
        }
    }

    pub fn end_net(&mut self) {
        if let Some(net) = self.net.take() {
            self.signals.net_ended |= self.connection == Some(net.id);
        }
    }

    pub fn start_net(&mut self) {
        if self.net.is_none() {
            self.nets += 1;
            self.net = Some(Net::new(self.nets));
        }
    }

    /// The server to which the driver is connected.
    pub fn connected(&mut self) -> Option<&mut Net> {
        let connection = self.connection?;
        self.net.as_mut().filter(|net| net.id == connection)
    }

    /// Goes to a later moment, and lets everything happen until then.
    fn go_to(&mut self, time: u64) {
        while let Some(index) = {
            let due = self.at_time.iter().enumerate();
            let due = due.filter(|(_, (at, _))| *at <= time);
            due.min_by_key(|(_, (at, _))| *at).map(|(index, _)| index)
        } {
            let (at, event) = self.at_time.remove(index);
            self.now = self.now.max(at);
            self.happen(event);
        }
        if time > self.now {
            self.now = time;
            self.idle_steps = 0;
        }
        if self.alarm.is_some_and(|alarm| alarm <= self.now) {
            self.alarm = None;
            self.signals.alarm = true;
        }
    }

    /// Checks what must be true whenever the driver waits.
    fn check_rest(&mut self) {
        let card = &self.card;
        if card.is_gone || !card.is_live() {
            return;
        }
        if !card.has_scribbled {
            for queue in [RECEIVE, SEND] {
                assert!(card.may_interrupt(queue), "it rests without interrupts");
            }
        }
        if card.looks_by_itself {
            return;
        }
        let (held, size) = (card.held(RECEIVE), card.size(RECEIVE));
        assert_eq!(held, size, "places for receiving while the driver rests");
        let has_room = card.held(SEND) < card.size(SEND);
        let cable = (card.accepted & STATUS != 0).then_some(card.has_cable);
        let Some(net) = self.connected() else {
            return;
        };
        if let Some(known) = net.known.filter(|_| !net.has_lied) {
            assert!(!has_room || net.waiting.is_empty(), "packets wait at `net`");
            if let Some(cable) = cable {
                assert_eq!(known.has_cable, cable, "what `net` knows about the cable");
            }
        }
    }
}

impl virtio::Hardware for Shared {
    type Page = PaperPage;

    fn setting(&mut self, setting: Setting) -> Option<u32> {
        let world = self.step();
        if !world.has_pci {
            return None;
        }
        let first = usize::from(setting.first());
        let count = usize::from(setting.width().bytes());
        let mut value = [0; 4];
        value[..count].copy_from_slice(&world.card.layout.settings[first..first + count]);
        if world.card.is_gone {
            value[..count].fill(0xff);
        }
        Some(u32::from_le_bytes(value))
    }

    fn switch_on(&mut self) -> Result<(), Failure> {
        let mut world = self.step();
        world.switched_on += 1;
        world.card.is_on |= world.switch_on.is_ok();
        world.switch_on
    }

    fn map(&mut self, address: DeviceAddress) -> Option<PaperPage> {
        let mut world = self.step();
        let address = address.get();
        assert_eq!(address % 4_096, 0);
        if !world.card.map(address) || world.forbidden.contains(&address) {
            return None;
        }
        assert!(world.mapped.insert(address), "it maps {address:#x} twice");
        drop(world);
        Some(PaperPage(self.clone(), address))
    }

    fn message(&mut self) -> (u64, u32) {
        self.step().messages += 1;
        MESSAGE
    }

    fn is_limited(&self) -> bool {
        self.get().is_limited
    }
}

impl Hardware for Shared {
    fn now(&mut self) -> u64 {
        self.step().now
    }

    fn pause(&mut self, milliseconds: u32) {
        let mut world = self.step();
        let time = world.now + u64::from(milliseconds) * MS;
        world.go_to(time);
    }

    fn set_alarm(&mut self, milliseconds: u32) -> bool {
        let mut world = self.step();
        let time = world.now + u64::from(milliseconds) * MS;
        world.alarm = world.has_clock.then_some(time);
        world.has_clock
    }

    fn log(&mut self, line: fmt::Arguments<'_>) {
        let line = line.to_string();
        assert!(!line.contains('\n'));
        self.step().log.push(line);
    }

    fn connect_net(&mut self) -> Result<(), Failure> {
        let mut world = self.step();
        let now = world.now;
        world.connection = None;
        // The program forgets the server before.
        world.signals.net_ended = false;
        world.signals.net_signalled = false;
        let refusal = world.refuses_connection;
        let result = match (&mut world.net, refusal) {
            (None, _) => Err(Error::NotFound.into()),
            (Some(_), Some(failure)) => Err(failure),
            (Some(net), None) => {
                net.listen();
                Ok(net.id)
            }
        };
        world.attempts.push((now, result.is_ok()));
        world.connection = result.ok();
        result.map(|_| ())
    }

    fn ask_net(&mut self, request: Request) -> Result<Answer, Failure> {
        let mut world = self.step();
        let room = world.card.size(SEND) - world.card.held(SEND);
        let is_known = !world.card.has_sent;
        let now = world.now;
        let Some(net) = world.connected() else {
            return Err(Error::Gone.into());
        };
        let takes = net.takes;
        let message = net.serve(request.encode(), now, room, is_known);
        world.go_to(now + takes);
        drop(world);
        // Things can happen between the answer and the moment when the driver has it.
        self.step();
        Answer::decode(&request, &message)
    }

    fn read_buffer(&mut self, place: u64, copy: &mut [u8]) {
        let mut world = self.step();
        let start = usize::try_from(place).unwrap();
        let end = start + copy.len();
        assert!(start >= PLACES * PLACE && end <= 2 * PLACES * PLACE);
        assert!(copy.is_empty() || start / PLACE == (end - 1) / PLACE);
        match world.connected() {
            Some(net) => net.read(start, copy),
            // The buffer is gone, and what is there now is empty.
            None => copy.fill(0),
        }
    }

    fn write_buffer(&mut self, place: u64, bytes: &[u8]) {
        let mut world = self.step();
        let start = usize::try_from(place).unwrap();
        let end = start + bytes.len();
        assert!(end <= PLACES * PLACE, "places from 64 on belong to `net`");
        assert!(bytes.is_empty() || start / PLACE == (end - 1) / PLACE);
        if let Some(net) = world.connected() {
            net.write(start, bytes);
        }
    }
}

/// A Page of registers.
pub struct PaperPage(Shared, u64);

impl fmt::Debug for PaperPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PaperPage({:#x})", self.1)
    }
}

impl virtio::Page for PaperPage {
    fn read(&self, place: u16, width: Width) -> u32 {
        assert!(place < 4_096 && place.is_multiple_of(width.bytes()));
        let mut world = self.0.step();
        let now = world.now;
        world.card.read(self.1 + u64::from(place), width, now)
    }

    fn write(&self, place: u16, width: Width, value: u32) {
        assert!(place < 4_096 && place.is_multiple_of(width.bytes()));
        let mut world = self.0.step();
        let now = world.now;
        let address = self.1 + u64::from(place);
        world.card.write_register(address, width, value, now);
    }
}

/// The program: the driver, and the loop around it.
pub struct Program {
    pub world: Shared,
    pub driver: Driver<Shared>,
    pub next: Next,
}

impl Program {
    /// Starts the driver, and does not let it work yet.
    pub fn new(world: &Shared) -> Result<Self, End> {
        Self::with_number(world, 40)
    }

    /// The same for the program with this number.
    pub fn with_number(world: &Shared, number: u64) -> Result<Self, End> {
        let root = {
            let world = world.get();
            Root::with_calls(world.root.client(number))
        };
        let result = virtio_net::start(&root, world.clone());
        let mut seen = world.get();
        assert!(seen.attempts.is_empty(), "it has talked to `net` already");
        if result.is_err() {
            assert!(
                !seen.card.is_live() || seen.card.resets == 0,
                "a card that goes on"
            );
            assert_eq!(seen.card.times_ready, 0, "a card that was ready");
            assert!(!seen.log.is_empty(), "the log has no reason");
        }
        seen.idle_steps = 0;
        drop(seen);
        Ok(Self {
            world: world.clone(),
            driver: result?,
            next: Next::Again,
        })
    }

    /// Starts the driver, and lets it work until it waits.
    pub fn start(world: &Shared) -> Result<Self, End> {
        let mut program = Self::new(world)?;
        program.settle()?;
        Ok(program)
    }

    /// Lets the driver work until it waits for something that takes time.
    pub fn settle(&mut self) -> Result<(), End> {
        for _ in 0..5_000 {
            if !self.round()? {
                self.world.get().check_rest();
                return Ok(());
            }
        }
        panic!("the driver never rests");
    }

    /// Wakes the driver once, if there is a reason. Returns whether there was one.
    pub fn round(&mut self) -> Result<bool, End> {
        let mut world = self.world.get();
        let mut is_woken = std::mem::take(&mut world.card.interrupts);
        if let Some(net) = world.connected()
            && std::mem::take(&mut net.signals)
        {
            net.was_heard = true;
            world.signals.net_signalled = true;
        }
        let signals = std::mem::take(&mut world.signals);
        is_woken |= signals != Signals::default() || self.next == Next::Again;
        world.idle_steps = 0;
        world.card.has_sent = false;
        drop(world);
        if is_woken {
            self.handle(signals)?;
        }
        Ok(is_woken)
    }

    /// Wakes the driver with these signals.
    pub fn handle(&mut self, signals: Signals) -> Result<(), End> {
        let result = self.driver.handle(signals);
        if let Err(end) = result {
            let world = self.world.get();
            assert_eq!(
                end,
                End::Broken,
                "only a broken card ends a driver that works"
            );
            assert!(!world.card.is_live(), "the driver has not reset the card");
            assert!(!world.log.is_empty(), "the log has no reason");
        }
        self.next = result?;
        Ok(())
    }

    /// Lets so much time pass.
    pub fn pass(&mut self, microseconds: u64) -> Result<(), End> {
        let end = self.world.get().now + microseconds;
        loop {
            self.settle()?;
            let mut world = self.world.get();
            let soon = (self.next == Next::Soon).then_some(world.now + 20 * MS);
            let event = world.at_time.iter().map(|(at, _)| *at).min();
            let due = [world.alarm, soon, event].into_iter().flatten().min();
            let Some(due) = due.filter(|due| *due <= end) else {
                world.go_to(end);
                return Ok(());
            };
            world.go_to(due);
            if soon.is_some_and(|soon| soon <= due) {
                self.next = Next::Again;
            }
        }
    }

    /// Lets so much time pass, and returns when the driver has ended.
    pub fn ends_within(&mut self, microseconds: u64) -> Option<u64> {
        let start = self.world.get().now;
        match self.pass(microseconds) {
            Ok(()) => None,
            Err(_) => Some(self.world.get().now - start),
        }
    }

    /// Lets the card get a packet, and the driver work.
    pub fn arrive(&mut self, packet: &[u8]) {
        assert!(self.world.get().arrive(0, packet), "the card has no place");
        self.settle().unwrap();
    }

    /// Checks that a packet gets through in both directions, and nothing else does.
    pub fn check_traffic(&mut self, seed: u8) {
        let packets = [packet(60, seed), packet(14, seed ^ 0xff), packet(590, seed)];
        let (got, taken) = {
            let world = self.world.get();
            let net = world.net.as_ref().unwrap();
            (net.got.len(), world.card.taken.len())
        };
        for packet in &packets {
            self.world.net().send(packet);
        }
        self.settle().unwrap();
        for packet in &packets {
            self.arrive(packet);
        }
        assert_eq!(self.world.net().got[got..], packets, "what has arrived");
        assert_eq!(self.world.card().taken[taken..], packets, "what was sent");
    }
}

/// A packet with this length, in which no byte is 0.
pub fn packet(length: usize, seed: u8) -> Vec<u8> {
    let bytes = (0..length).map(|index| index.wrapping_mul(7) ^ usize::from(seed) << 1);
    bytes
        .map(|byte| u8::try_from(byte & 0xff).unwrap().max(1))
        .collect()
}
