//! The program around the [server for NVMe disks](nvme). It expects a
//! [start page](protocol::start_page), whose words can hold [`Settings`]. It needs the registers
//! of the disk, its interrupt in slot 3, and the disk itself from `give_device`. It may
//! offer `disk`, and connect to `pci`, `clock` and `log`.
//!
//! It looks for the partition before it offers its service. If there is none that it may use, it
//! ends. `docs/spec/disk.md` lists the codes for the end. After a panic it is 101, and 102 for a
//! wrong start page.
#![no_std]
#![no_main]

use block_server::Disk;
use block_server::program::{End, Parts};
use nvme::{Hardware, Nvme, Page, Settings, Trouble, start};
use protocol::memory::{DeviceAccess, DeviceAddress, DeviceRange};
use protocol::pci::{self, Setting};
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

    fn report(&mut self, trouble: Trouble) {
        runtime::println!("ERROR nvme: {trouble}");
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

/// Resets, looks or serves, and returns the code for the end.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    // The first word is the name of the server.
    let settings = Settings::read(words.skip(1), |mistake| {
        runtime::println!("WARN nvme: {mistake}");
    });
    let (Ok(code) | Err(code)) = run(command, settings).map_err(|end| {
        match end {
            End::Done | End::NoAnswer | End::Unusable => {}
            End::Refused(failure) => runtime::println!("ERROR nvme: {failure:?}"),
            End::NoInterrupt(error) => {
                runtime::println!("ERROR nvme: it cannot use its interrupt: {error:?}");
            }
        }
        end.code()
    });
    code
}

/// Makes what the server needs, and receives requests until it fails.
fn run(command: &'static Command, settings: Settings) -> Result<u64, End> {
    let root = *command.root();
    let (mut parts, patience) = Parts::new(root, settings.interrupt)?;
    // For a reset alone, the device never gets switched on, so it needs no interrupt.
    let message = if settings.reset {
        (0, 0)
    } else {
        parts.connect_interrupt()?;
        let (address, value) = root.interrupt_message(settings.interrupt)?;
        (
            address,
            u32::try_from(value).map_err(|_| Failure::Malformed)?,
        )
    };
    let name = Name::new(pci::SERVICE).ok_or(Error::NotFound)?;
    let device = Device {
        root,
        pci: command.link(name)?,
        message,
    };
    let mut disk = Disk::new(Nvme::new(root, device, settings), patience);
    match start(&mut disk, &settings).code() {
        Some(code) => Ok(code),
        // It ends only with a failure.
        None => Err(parts.serve(disk)),
    }
}
