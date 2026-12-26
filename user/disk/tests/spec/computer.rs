//! Everything around the disk on paper: time, which passes only when somebody waits or looks, the
//! Notification of the server, its interrupt, and the clock server.

use std::cell::{RefCell, RefMut};
use std::rc::Rc;

use abi::SlotName;
use block_server::{ALARM, GONE, INTERRUPT, Signals};
use disk::{Hardware, Trouble};
use protocol::memory::DeviceAddress;
use protocol::pci::{Setting, Width};
use protocol::{Error, Failure, Name, clock};
use runtime::server::{Call, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network, StandIn};
use virtio::Page;

use super::device::{Device, Effect};
use super::layout::Layout;

/// A thousandth of a second. Everything counts in nanoseconds.
pub const MS: u64 = 1_000_000;
/// A second.
pub const SECOND: u64 = 1_000 * MS;
/// How long one access to a register or to the counter takes.
const ACCESS: u64 = 100;
/// How long the others run when the server lets them.
const REST: u64 = MS / 4;
/// No request may take longer. A server that is still not finished never ends.
const TOO_LONG: u64 = 60 * SECOND;
/// What the disk writes to interrupt: where, and what.
const MESSAGE: (u64, u32) = (0xfee0_1000, 0x51);
/// The slot in which the clock keeps the Notification.
const LISTENER: SlotName = SlotName::own(77);

/// Something that happens at a certain time.
#[derive(Clone, Copy, Debug)]
pub enum Event {
    /// This program ends.
    End(u64),
    /// The clock with this number ends.
    EndClock(u64),
    /// The clock with the first number ends, and one with the second starts at once.
    Replace(u64, u64),
    /// Somebody signals without a reason.
    Signal(u64),
}

/// What the clock on paper knows.
#[derive(Debug, Default)]
pub struct Times {
    /// Whether the disk server listens.
    listens: bool,
    /// When it wants to be woken.
    alarm: Option<u64>,
    /// How many requests of the disk server it refuses.
    pub refuses: u32,
    /// Every alarm that was set: when, and for how many thousandths of a second.
    pub alarms: Vec<(u64, u32)>,
}

/// All that changes.
#[derive(Debug)]
pub struct State {
    pub now: u64,
    /// When the request has begun.
    pub start: u64,
    pub device: Device,
    pub times: Times,
    /// What will happen.
    pub events: Vec<(u64, Event)>,
    /// The bits of the Notification.
    pub bits: u64,
    /// Whether the kernel passes on the next interrupt.
    is_open: bool,
    /// Whether one has come in the meantime.
    waits: bool,
    /// How many signals of the root program have been passed on.
    passed_on: u64,
    /// What the server has told the user.
    pub reports: Vec<Trouble>,
    /// The Pages of registers that are mapped.
    mapped: Vec<u64>,
    /// Whether `pci` answers.
    pub has_pci: bool,
    /// What `pci` answers when it should switch the device on.
    pub refuses_switch_on: Option<Failure>,
    /// How often it was asked for that.
    pub switched_on: usize,
    /// Whether there is an IOMMU.
    pub is_limited: bool,
}

/// The computer, which all parts share.
pub struct Computer {
    state: RefCell<State>,
    pub root: &'static StandIn<RootStandIn>,
    pub network: &'static Network<'static>,
    /// Where the root program signals.
    gone: SlotName,
}

/// A handle for it.
#[derive(Clone)]
pub struct Shared(pub Rc<Computer>);

impl Shared {
    /// Puts a computer together. It has no clock yet.
    pub fn new(
        device: Device,
        root: &'static StandIn<RootStandIn>,
        network: &'static Network<'static>,
        gone: SlotName,
    ) -> Self {
        Self(Rc::new(Computer {
            state: RefCell::new(State {
                now: SECOND,
                start: SECOND,
                device,
                times: Times::default(),
                events: Vec::new(),
                bits: 0,
                is_open: true,
                waits: false,
                passed_on: 0,
                reports: Vec::new(),
                mapped: Vec::new(),
                has_pci: true,
                refuses_switch_on: None,
                switched_on: 0,
                is_limited: false,
            }),
            root,
            network,
            gone,
        }))
    }

    /// Returns all that changes.
    pub fn state(&self) -> RefMut<'_, State> {
        self.0.state.borrow_mut()
    }

    /// Frees most of the memory. The root program and the clocks name each other, and so they
    /// stay until the test program ends.
    pub fn give_memory_back(&self) {
        // After a failure, somebody can still use it.
        if let Ok(mut state) = self.0.state.try_borrow_mut() {
            state.device.give_memory_back();
            state.events = Vec::new();
        }
    }

    /// Starts a clock server as this program. Returns the Notification that it can signal.
    pub fn start_clock(&self, number: u64) -> SlotName {
        let clock = Box::leak(Box::new(StandIn::new(PaperClock(self.clone()))));
        // It is the first capability of the stand-in, so each clock knows it by the same name.
        let notification = clock.notification();
        let name = Name::new("clock").unwrap();
        self.0.network.add(number, name, clock).unwrap();
        notification
    }

    /// Ends a clock server. Its alarm ends with it.
    pub fn end_clock(&self, number: u64) {
        let mut state = self.state();
        state.times.listens = false;
        state.times.alarm = None;
        drop(state);
        self.0.network.end(number);
    }

    /// Lets something happen, `after` the current time.
    pub fn plan(&self, after: u64, event: Event) {
        let mut state = self.state();
        let time = state.now + after;
        state.events.push((time, event));
    }

    /// Passes the signals of the root program on.
    pub fn hear_of_ends(&self) {
        let count = self.0.root.signals(self.0.gone);
        let mut state = self.state();
        if count > state.passed_on {
            state.passed_on = count;
            state.bits |= GONE;
        }
    }

    /// Returns when the next thing happens.
    pub fn next(&self) -> Option<u64> {
        let state = self.state();
        let events = state.events.iter().map(|event| event.0);
        events
            .chain(state.times.alarm)
            .chain(state.device.next())
            .min()
    }

    /// Lets everything happen up to this time.
    pub fn advance(&self, to: u64) {
        while let Some(next) = self.next().filter(|next| *next <= to) {
            let mut state = self.state();
            state.now = state.now.max(next);
            let now = state.now;
            if state.times.alarm.is_some_and(|alarm| alarm <= now) {
                state.times.alarm = None;
                state.bits |= ALARM;
            }
            let effect = state.device.pass(now, self.0.root);
            state.interrupt(effect);
            let due = state.events.iter().position(|event| event.0 <= now);
            let event = due.map(|index| state.events.remove(index).1);
            drop(state);
            match event {
                Some(Event::End(program)) => self.0.root.end(program),
                Some(Event::EndClock(clock)) => self.end_clock(clock),
                Some(Event::Replace(old, new)) => {
                    self.end_clock(old);
                    self.start_clock(new);
                }
                Some(Event::Signal(bits)) => self.state().bits |= bits,
                None => {}
            }
            self.hear_of_ends();
        }
        let mut state = self.state();
        state.now = state.now.max(to);
        let is_endless = state.now - state.start > TOO_LONG;
        drop(state);
        assert!(!is_endless, "the server does not finish the request");
    }

    /// Lets a little time pass.
    fn tick(&self, time: u64) {
        let now = self.state().now;
        self.advance(now + time);
    }
}

impl State {
    /// Passes a message of the device on, if it is one.
    fn interrupt(&mut self, effect: Effect) {
        let Some(message) = effect.message else {
            return;
        };
        // Any other address would be a write into RAM, or an interrupt for somebody else.
        assert_eq!(message, MESSAGE, "the device writes to a wrong place");
        if std::mem::take(&mut self.is_open) {
            self.bits |= INTERRUPT;
        } else {
            self.waits = true;
        }
    }
}

impl Signals for Shared {
    fn wait(&mut self) -> Option<u64> {
        self.hear_of_ends();
        loop {
            let bits = std::mem::take(&mut self.state().bits);
            if bits != 0 {
                return Some(bits);
            }
            let next = self.next();
            let next = next.expect("the server waits, and nothing will ever wake it");
            self.advance(next);
        }
    }

    fn acknowledge(&mut self) {
        let mut state = self.state();
        state.is_open = true;
        if std::mem::take(&mut state.waits) {
            state.is_open = false;
            state.bits |= INTERRUPT;
        }
    }

    fn counter(&mut self) -> u64 {
        self.tick(ACCESS);
        // The counter of the stand-in counts nanoseconds.
        self.state().now
    }

    fn rest(&mut self) {
        self.tick(REST);
    }
}

impl virtio::Hardware for Shared {
    type Page = Registers;

    fn setting(&mut self, setting: Setting) -> Option<u32> {
        let state = self.state();
        if !state.has_pci {
            return None;
        }
        let first = usize::from(setting.first());
        let count = usize::from(setting.width().bytes());
        let mut value = [0; 4];
        if state.device.is_gone {
            value[..count].fill(0xff);
        } else {
            let bytes = state.device.layout.settings();
            value[..count].copy_from_slice(&bytes[first..first + count]);
        }
        Some(u32::from_le_bytes(value))
    }

    fn switch_on(&mut self) -> Result<(), Failure> {
        let mut state = self.state();
        state.switched_on += 1;
        if let Some(failure) = state.refuses_switch_on {
            return Err(failure);
        }
        state.device.is_on = true;
        Ok(())
    }

    fn map(&mut self, address: DeviceAddress) -> Option<Registers> {
        let mut state = self.state();
        let address = address.get();
        assert!(address.is_multiple_of(4_096));
        if !state.device.layout.has(address) {
            return None;
        }
        assert!(!state.mapped.contains(&address), "{address:#x} is mapped");
        state.mapped.push(address);
        drop(state);
        Some(Registers {
            computer: self.clone(),
            address,
        })
    }

    fn message(&mut self) -> (u64, u32) {
        MESSAGE
    }

    fn is_limited(&self) -> bool {
        self.state().is_limited
    }
}

impl Hardware for Shared {
    fn report(&mut self, trouble: Trouble) {
        self.state().reports.push(trouble);
    }
}

/// A Page of registers.
pub struct Registers {
    computer: Shared,
    address: u64,
}

impl std::fmt::Debug for Registers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Registers({:#x})", self.address)
    }
}

impl Registers {
    /// Lets the time for one access pass, and returns the address.
    fn reach(&self, place: u16, width: Width) -> u64 {
        assert!(place < 4_096 && place.is_multiple_of(width.bytes()));
        self.computer.tick(ACCESS);
        self.address + u64::from(place)
    }
}

impl Page for Registers {
    fn read(&self, place: u16, width: Width) -> u32 {
        let address = self.reach(place, width);
        self.computer.state().device.read(address, width)
    }

    fn write(&self, place: u16, width: Width, value: u32) {
        let address = self.reach(place, width);
        let mut state = self.computer.state();
        let now = state.now;
        let root = self.computer.0.root;
        state.device.write(address, width, value, now, root);
    }
}

/// The clock server, as `docs/spec/clock.md` describes the part that the disk server needs.
struct PaperClock(Shared);

impl Server for PaperClock {
    type Request = clock::Request;

    fn request(
        &mut self,
        request: clock::Request,
        call: &mut Call<'_, clock::Request>,
    ) -> Result<Outcome<clock::Answer>, Error> {
        assert_eq!(call.client().get(), super::SERVER);
        let mut state = self.0.state();
        if state.times.refuses > 0 {
            state.times.refuses -= 1;
            return Err(Error::LimitReached);
        }
        Ok(Outcome::Answer(match request {
            clock::Request::Listen { .. } => {
                call.take_notification(LISTENER)?;
                state.times.listens = true;
                // The signal at the start.
                state.bits |= ALARM;
                clock::Answer::Listen
            }
            clock::Request::Alarm { milliseconds } => {
                if !state.times.listens {
                    return Err(Error::NotAllowed);
                }
                let now = state.now;
                // It is never early, but late if something more urgent runs.
                let time = u64::from(milliseconds) * MS + 7 * MS;
                state.times.alarm = (milliseconds > 0).then_some(now + time);
                if milliseconds > 0 {
                    state.times.alarms.push((now, milliseconds));
                }
                clock::Answer::Alarm
            }
            other => panic!("the server needs no {other:?}, and must never sleep"),
        }))
    }
}

/// Returns the layout of the disk, to change it.
pub fn layout(state: &mut State) -> &mut Layout {
    &mut state.device.layout
}
