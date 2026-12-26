//! The program around the [disk server](disk). It expects a
//! [start page](protocol::start_page), whose words can hold [`Settings`]. It needs the registers
//! of the disk, its interrupt in slot 3, and the disk itself from `give_device`. It may
//! offer `disk`, and connect to `pci`, `clock` and `log`.
//!
//! With `reset=yes`, it only resets the disk. The code is 0 then, or 1 if that has failed.
//!
//! Otherwise it ends only if something goes wrong, and writes the reason to the log. Its code is
//! 1 if the root program has refused something, 2 if it cannot use its interrupt, 101 for a
//! panic, and 102 for a wrong start page.
#![no_std]
#![no_main]

use core::convert::Infallible;

use abi::SlotName;
use disk::{
    ALARM, Disk, DiskServer, GONE, Hardware, INTERRUPT, Page, Patience, Settings, Signals, Trouble,
};
use protocol::memory::{DeviceAccess, DeviceAddress, DeviceRange};
use protocol::pci::{self, Setting, Width};
use protocol::programs::INTERRUPT_SLOTS;
use protocol::start_page::Words;
use protocol::{Error, Failure, Name, disk as blocks};
use runtime::calls::SystemCalls;
use runtime::command::Command;
use runtime::kernel;
use runtime::links::Link;
use runtime::root::{DeviceMapping, Root};
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;

runtime::command!(main);

/// The slot of the interrupt.
const INTERRUPT_SLOT: SlotName = {
    let [first, ..] = INTERRUPT_SLOTS;
    first
};

/// The disk of the computer.
struct Device {
    /// Maps its registers.
    root: Root,
    /// The server that has its settings.
    pci: &'static Link,
    /// What it writes where to interrupt.
    message: (u64, u32),
    /// Whether an IOMMU translates its addresses.
    is_limited: bool,
}

/// A Page of its registers.
#[derive(Debug)]
struct Mapped(DeviceMapping);

impl Hardware for Device {
    type Page = Mapped;

    fn setting(&mut self, setting: Setting) -> Option<u32> {
        match self.pci.ask(&pci::Request::ReadSetting(setting)) {
            Ok(pci::Answer::ReadSetting { value }) => Some(value),
            _ => None,
        }
    }

    fn switch_on(&mut self) -> Result<(), Failure> {
        self.pci.ask(&pci::Request::SwitchOn).map(drop)
    }

    fn map(&mut self, address: DeviceAddress) -> Option<Mapped> {
        let range = DeviceRange::new(address, 1)?;
        let mapping = self.root.map_device(range, DeviceAccess::Registers);
        mapping.ok().map(Mapped)
    }

    fn message(&mut self) -> (u64, u32) {
        self.message
    }

    fn is_limited(&self) -> bool {
        self.is_limited
    }

    fn report(&mut self, trouble: Trouble) {
        runtime::println!("ERROR disk: {trouble}");
    }
}

impl Page for Mapped {
    fn read(&self, place: u16, width: Width) -> u32 {
        let place = place.into();
        let value = match width {
            Width::One => self.0.read_register::<u8>(place).map(u32::from),
            Width::Two => self.0.read_register::<u16>(place).map(u32::from),
            Width::Four => self.0.read_register::<u32>(place),
        };
        // The server names only places that exist.
        value.unwrap_or(u32::MAX)
    }

    fn write(&self, place: u16, width: Width, value: u32) {
        let place = place.into();
        let [a, b, ..] = value.to_le_bytes();
        // As above.
        let _ = match width {
            Width::One => self.0.write_register(place, a),
            Width::Two => self.0.write_register(place, u16::from_le_bytes([a, b])),
            Width::Four => self.0.write_register(place, value),
        };
    }
}

/// The Notification of this program, and the number of its interrupt.
struct Kernel {
    /// The slot of the Notification.
    notification: SlotName,
    /// The number of the interrupt.
    interrupt: u64,
}

impl Signals for Kernel {
    fn wait(&mut self) -> Option<u64> {
        kernel::wait(self.notification).ok()
    }

    fn acknowledge(&mut self) {
        // `serve` has connected this interrupt, so it does not fail.
        let _ = kernel::acknowledge(INTERRUPT_SLOT, self.interrupt);
    }

    fn counter(&mut self) -> u64 {
        kernel::read_counter()
    }

    fn rest(&mut self) {
        kernel::yield_now();
    }
}

/// Why the server ends.
enum Reason {
    /// The root program has refused something, or has taken the Endpoint back.
    Refused(Failure),
    /// The kernel does not let this program use the interrupt.
    NoInterrupt(abi::Error),
    /// The disk could not be reset. The log has the reason already.
    NoReset,
}

impl<F: Into<Failure>> From<F> for Reason {
    fn from(failure: F) -> Self {
        Self::Refused(failure.into())
    }
}

/// Resets or serves, and returns the code for the end.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    // The first word is the name of the server.
    let settings = Settings::read(words.skip(1), |mistake| {
        runtime::println!("WARN disk: {mistake}");
    });
    let result = if settings.reset {
        reset(command, settings)
    } else {
        serve(command, settings).map(|never| match never {})
    };
    match result {
        Ok(()) => 0,
        Err(Reason::NoReset) => 1,
        Err(Reason::Refused(failure)) => {
            runtime::println!("ERROR disk: {failure:?}");
            1
        }
        Err(Reason::NoInterrupt(error)) => {
            runtime::println!("ERROR disk: it cannot use its interrupt: {error:?}");
            2
        }
    }
}

/// What both ways to run need.
struct Parts {
    /// The disk.
    disk: Disk<Device>,
    /// How to wait for it.
    patience: Patience<Kernel>,
    /// The Notification.
    notification: SlotName,
    /// The same, with the badge [`GONE`].
    gone: SlotName,
}

/// Returns a new capability for the Notification, with this badge.
fn with_badge(
    notification: SlotName,
    badge: u64,
    slots: &mut FreeSlots,
) -> Result<SlotName, Reason> {
    let slot = slots.take().ok_or(Error::LimitReached)?;
    let rights = abi::rights::WRITE;
    // The Notification is new, and the slot is empty.
    kernel::copy(notification, slot, rights, badge).map_err(|_| Error::NotAllowed)?;
    Ok(slot)
}

/// Makes the parts. `message` is what the disk writes to interrupt.
fn make_parts(
    command: &'static Command,
    settings: Settings,
    message: (u64, u32),
    slots: &mut FreeSlots,
) -> Result<Parts, Reason> {
    let root = *command.root();
    let notification = root.make_notification(slots)?;
    let gone = with_badge(notification, GONE, slots)?;
    let alarm = with_badge(notification, ALARM, slots)?;
    let clock = slots.take().ok_or(Error::LimitReached)?;
    let signals = Kernel {
        notification,
        interrupt: settings.interrupt,
    };
    let patience = Patience::new(root, signals, root.clock_rate()?, clock, alarm);
    let name = Name::new(pci::SERVICE).ok_or(Error::NotFound)?;
    let device = Device {
        root,
        pci: command.link(name)?,
        message,
        is_limited: settings.limited,
    };
    Ok(Parts {
        disk: Disk::new(root, device),
        patience,
        notification,
        gone,
    })
}

/// Only resets the disk. The device never gets switched on, so it needs no interrupt.
fn reset(command: &'static Command, settings: Settings) -> Result<(), Reason> {
    let mut slots = FreeSlots::new();
    let mut parts = make_parts(command, settings, (0, 0), &mut slots)?;
    // Without this, it would not hear of the end of the clock.
    command.root().listen(parts.gone)?;
    let result = parts.disk.reset(&mut parts.patience);
    result.map_err(|_| Reason::NoReset)
}

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve(command: &'static Command, settings: Settings) -> Result<Infallible, Reason> {
    let root = *command.root();
    let mut slots = FreeSlots::new();
    let number = settings.interrupt;
    let (address, value) = root.interrupt_message(number)?;
    let value = u32::try_from(value).map_err(|_| Failure::Malformed)?;
    let parts = make_parts(command, settings, (address, value), &mut slots)?;
    let interrupt = with_badge(parts.notification, INTERRUPT, &mut slots)?;
    kernel::bind(INTERRUPT_SLOT, number, interrupt.raw()).map_err(Reason::NoInterrupt)?;
    let reply = root.make_reply(&mut slots)?;
    let mut server = DiskServer::new(root, parts.gone, parts.disk, parts.patience)?;

    // From here on, clients can send requests. The first one gets the disk ready.
    let name = Name::new(blocks::SERVICE).ok_or(Error::NotFound)?;
    let endpoint = root.offer(name, &mut slots)?;
    let slots = Slots {
        endpoint,
        // It answers every request before it takes the next one, so one Reply is enough.
        replies: [reply],
        notification: Some(parts.notification),
        // None of its requests brings a capability.
        target: None,
    };
    Loop::new(slots).run(&mut server, &mut SystemCalls);
    // The Endpoint is gone, which happens only if the root program takes it back.
    Err(Error::Gone.into())
}
