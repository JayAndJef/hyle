//! The program around the [driver for USB](usb). It expects a [start page](protocol::start_page),
//! whose words can hold [`Settings`]. It needs the registers of the controller, its interrupt in
//! slot 3, and the controller itself from `give_device`. It may connect to `pci`, `keyboard`,
//! `clock` and `log`. It offers no service.
//!
//! `docs/spec/usb.md` lists the codes for the end. After a panic it is 101, and 102 for a wrong
//! start page.
#![no_std]
#![no_main]

use core::fmt;

use abi::SlotName;
use protocol::memory::{DeviceAccess, DeviceAddress, DeviceRange};
use protocol::pci::{self, Setting};
use protocol::programs::INTERRUPT_SLOTS;
use protocol::start_page::Words;
use protocol::{Error, Failure, Name, keyboard};
use runtime::calls::SystemCalls;
use runtime::client::Connection;
use runtime::command::Command;
use runtime::kernel;
use runtime::links::Link;
use runtime::root::{DeviceMapping, Root};
use runtime::slots::FreeSlots;
use usb::clock::{Clock, Counter, connect};
use usb::{End, Hardware, Page, Settings, Signals, start};

runtime::command!(main);

/// The slot of the interrupt.
const INTERRUPT_SLOT: SlotName = {
    let [first, ..] = INTERRUPT_SLOTS;
    first
};

/// The bit for the end of the clock.
const GONE: u64 = 1 << 0;
/// The bit for the interrupt of the controller.
const INTERRUPT: u64 = 1 << 1;
/// The bit for the alarm at the clock.
const ALARM: u64 = 1 << 2;
/// The bit for a signal of the program itself.
const ITSELF: u64 = 1 << 3;

/// How long the program looks for a new clock again and again after the old one has ended, in
/// millionths of a second. `init` starts another one within this time. After that, the program looks
/// only when something else wakes it.
const SEARCH_TIME: u64 = 10_000_000;
/// How long it waits between two searches, in thousandths of a second.
const SEARCH_STEP: u32 = 20;

/// The counter of the processor, and the signals of the program.
#[derive(Debug)]
struct Processor {
    /// The Notification of the program.
    notification: SlotName,
    /// The same, with the bit of the program itself.
    itself: SlotName,
    /// The bits that have come, and that the program has not looked at yet.
    bits: u64,
}

impl Processor {
    /// Waits for a signal, unless there is one already. Returns the bits of all.
    fn wait(&mut self) -> Result<u64, Failure> {
        if self.bits == 0 {
            self.bits = kernel::wait(self.notification).map_err(|_| Error::Gone)?;
        }
        Ok(core::mem::take(&mut self.bits))
    }
}

impl Counter for Processor {
    fn read(&mut self) -> u64 {
        kernel::read_counter()
    }

    fn rest(&mut self) {
        kernel::yield_now();
    }

    fn drop_alarm(&mut self) {
        // The program cannot ask whether there is a signal. But after its own one, waiting ends at
        // once. Neither fails, because the Notification belongs to the program.
        let _ = kernel::signal(self.itself);
        self.bits |= kernel::wait(self.notification).unwrap_or_default();
        self.bits &= !(ALARM | ITSELF);
    }
}

/// Everything that the driver needs from outside.
struct Computer {
    /// Maps the registers of the controller.
    root: Root,
    /// The server that has its settings.
    pci: &'static Link,
    /// The time.
    clock: Clock<Processor, SystemCalls>,
    /// The slot for the keyboard server. Nobody else uses it.
    keyboard: SlotName,
    /// The capability that the interrupt signals.
    interrupt: SlotName,
}

/// A Page of registers.
#[derive(Debug)]
struct Mapped(DeviceMapping);

impl Hardware for Computer {
    type Page = Mapped;

    fn setting(&mut self, setting: Setting) -> Option<u32> {
        match self.pci.ask(&pci::Request::ReadSetting(setting)) {
            Ok(pci::Answer::ReadSetting { value }) => Some(value),
            _ => None,
        }
    }

    fn map(&mut self, address: DeviceAddress) -> Option<Mapped> {
        let range = DeviceRange::new(address, 1)?;
        let mapping = self.root.map_device(range, DeviceAccess::Registers);
        mapping.ok().map(Mapped)
    }

    fn message(&mut self, interrupt: u64) -> Result<(u64, u64), Failure> {
        self.root.interrupt_message(interrupt)
    }

    fn switch_on(&mut self, address: u64, value: u16) -> Result<(), Failure> {
        let request = pci::Request::SwitchOn { address, value };
        self.pci.ask(&request).map(drop)
    }

    fn connect_interrupt(&mut self, interrupt: u64) -> Result<(), abi::Error> {
        kernel::bind(INTERRUPT_SLOT, interrupt, self.interrupt.raw())
    }

    fn now(&mut self) -> u64 {
        self.clock.now()
    }

    fn pause(&mut self, milliseconds: u32) {
        self.clock.pause(milliseconds);
    }

    fn set_alarm(&mut self, milliseconds: u32) -> bool {
        self.clock.set_alarm(milliseconds)
    }

    fn log(&mut self, line: fmt::Arguments<'_>) {
        runtime::println!("{line}");
    }

    fn connect_keyboard(&mut self) -> Result<(), Failure> {
        connect(&self.root, keyboard::SERVICE, self.keyboard).map(drop)
    }

    fn key(&mut self, usage: u8, is_down: bool) -> Result<(), Failure> {
        let server = Connection::new(self.keyboard);
        let request = keyboard::Request::Key { usage, is_down };
        server.ask(&request).map(drop)
    }
}

impl Page for Mapped {
    fn read(&self, place: u16) -> u32 {
        // The driver names only places that exist.
        self.0.read_register(place.into()).unwrap_or(u32::MAX)
    }

    fn write(&self, place: u16, value: u32) {
        // As above.
        let _ = self.0.write_register(place.into(), value);
    }
}

/// Resets or serves, and returns the code for the end.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    // The first word is the name of the program.
    let settings = Settings::read(words.skip(1), |mistake| {
        runtime::println!("WARN usb: {mistake}");
    });
    let (Ok(end) | Err(end)) = run(command, settings).map_err(|failure| {
        let number = settings.number;
        runtime::println!("ERROR usb/{number}: the root program refuses: {failure:?}");
        End::CannotStart
    });
    end.code()
}

/// Makes what the driver needs, and serves until it ends.
fn run(command: &'static Command, settings: Settings) -> Result<End, Failure> {
    let root = *command.root();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let gone = with_badge(notification, GONE, &mut slots)?;
    let alarm = with_badge(notification, ALARM, &mut slots)?;
    let interrupt = with_badge(notification, INTERRUPT, &mut slots)?;
    let itself = with_badge(notification, ITSELF, &mut slots)?;
    let clock = slots.take().ok_or(Error::LimitReached)?;
    let keyboard = slots.take().ok_or(Error::LimitReached)?;
    root.listen(gone)?;
    let name = Name::new(pci::SERVICE).ok_or(Error::NotFound)?;
    let processor = Processor {
        notification,
        itself,
        bits: 0,
    };
    let computer = Computer {
        root,
        pci: command.link(name)?,
        clock: Clock::new(root, processor, root.clock_rate()?, clock, alarm),
        keyboard,
        interrupt,
    };
    let mut usb = match start(root, computer, &settings) {
        Ok(usb) => usb,
        Err(end) => return Ok(end),
    };
    // Since when the program looks for a clock again and again.
    let mut searches_since = None;
    loop {
        let is_searching = usb.misses_clock() && {
            let now = usb.hardware().now();
            let since = *searches_since.get_or_insert(now);
            now.saturating_sub(since) < SEARCH_TIME
        };
        if !usb.misses_clock() {
            searches_since = None;
        }
        let signals = if is_searching {
            // Nothing wakes a program at a certain time without a clock. An interrupt stays, and
            // the driver looks at the events in any case.
            usb.hardware().pause(SEARCH_STEP);
            Signals::default()
        } else {
            let bits = usb.hardware().clock.counter().wait()?;
            let mut signals = Signals {
                interrupt: bits & INTERRUPT != 0,
                ..Signals::default()
            };
            if signals.interrupt {
                // It is connected, so this does not fail.
                let _ = kernel::acknowledge(INTERRUPT_SLOT, settings.interrupt.unwrap_or_default());
            }
            let computer = usb.hardware();
            signals.clock_ended = bits & GONE != 0 && computer.clock.hear_end();
            signals.alarm = bits & ALARM != 0 && computer.clock.hear_alarm();
            signals
        };
        if let Err(end) = usb.handle(signals) {
            return Ok(end);
        }
    }
}

/// Returns a new capability for the Notification, with this badge.
fn with_badge(
    notification: SlotName,
    badge: u64,
    slots: &mut FreeSlots,
) -> Result<SlotName, Failure> {
    let slot = slots.take().ok_or(Error::LimitReached)?;
    // The Notification is new, and the slot is empty.
    kernel::copy(notification, slot, abi::rights::WRITE, badge).map_err(|_| Error::NotAllowed)?;
    Ok(slot)
}
