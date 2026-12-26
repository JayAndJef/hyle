//! The program around the [disk server](disk). It expects a
//! [start page](protocol::start_page), whose words can hold [`Settings`]. It needs the registers
//! of the disk, its interrupt in slot 3, and the disk itself from `give_device`. It may
//! offer `disk`, and connect to `pci`, `clock` and `log`.
//!
//! With `reset=yes`, it only resets the disk. The code is 0 then, or 1 if the disk does not finish
//! that.
//!
//! Otherwise it ends only if something goes wrong, and writes the reason to the log. Its code is 3
//! if the root program has refused something or it cannot use its interrupt, 101 for a panic, and
//! 102 for a wrong start page.
#![no_std]
#![no_main]

use block_server::Disk;
use block_server::program::{End, Parts};
use disk::{Hardware, Page, Settings, Trouble, Virtio};
use protocol::memory::{DeviceAccess, DeviceAddress, DeviceRange};
use protocol::pci::{self, Setting, Width};
use protocol::start_page::Words;
use protocol::{Error, Failure, Name};
use runtime::command::Command;
use runtime::links::Link;
use runtime::root::{DeviceMapping, Root};

runtime::command!(main);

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
        // Its messages are in the table of the device, so there is none for the settings.
        let request = pci::Request::SwitchOn {
            address: 0,
            value: 0,
        };
        self.pci.ask(&request).map(drop)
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

/// Resets or serves, and returns the code for the end.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    // The first word is the name of the server.
    let settings = Settings::read(words.skip(1), |mistake| {
        runtime::println!("WARN disk: {mistake}");
    });
    let end = if settings.reset {
        reset(command, settings)
    } else {
        serve(command, settings)
    };
    let (Ok(end) | Err(end)) = end;
    match end {
        End::Done | End::NoAnswer | End::Unusable => {}
        End::Refused(failure) => runtime::println!("ERROR disk: {failure:?}"),
        End::NoInterrupt(error) => {
            runtime::println!("ERROR disk: it cannot use its interrupt: {error:?}");
        }
    }
    end.code()
}

/// Returns the disk. `message` is what it writes to interrupt.
fn device(
    command: &'static Command,
    settings: Settings,
    message: (u64, u32),
) -> Result<Virtio<Device>, End> {
    let root = *command.root();
    let name = Name::new(pci::SERVICE).ok_or(Error::NotFound)?;
    let device = Device {
        root,
        pci: command.link(name)?,
        message,
        is_limited: settings.limited,
    };
    Ok(Virtio::new(root, device))
}

/// Only resets the disk. The device never gets switched on, so it needs no interrupt.
fn reset(command: &'static Command, settings: Settings) -> Result<End, End> {
    let (_parts, patience) = Parts::new(*command.root(), settings.interrupt)?;
    let driver = device(command, settings, (0, 0))?;
    let result = Disk::new(driver, patience).reset();
    // Whatever has kept it from the reset, the disk can still write.
    Ok(result.map_or(End::NoAnswer, |()| End::Done))
}

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve(command: &'static Command, settings: Settings) -> Result<End, End> {
    let root = *command.root();
    let (address, value) = root.interrupt_message(settings.interrupt)?;
    let value = u32::try_from(value).map_err(|_| Failure::Malformed)?;
    let (mut parts, patience) = Parts::new(root, settings.interrupt)?;
    let driver = device(command, settings, (address, value))?;
    parts.connect_interrupt()?;
    // The first request gets the disk ready.
    Ok(parts.serve(Disk::new(driver, patience)))
}
