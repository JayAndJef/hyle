//! The program around the [server for PCI Express](pci). It needs a start page with the setting
//! `area`, the permission to use this memory, and those to offer `pci` and to connect to `log`.
//! It ends only if something goes wrong, and writes the reason to the log.
//!
//! Its code is 1 if the root program has refused something, 101 for a panic, and 102 for a wrong
//! start page. A computer without the area is no reason to end: the server then has no devices.
#![no_std]
#![no_main]

use core::convert::Infallible;

use pci::{Area, Buses, PciServer, Registers, Settings};
use protocol::memory::{DeviceAccess, DeviceAddress, DeviceRange};
use protocol::pci::{Place, SERVICE, Width};
use protocol::programs::{ClockRate, PciArea};
use protocol::start_page::Words;
use protocol::{Error, Failure, Name};
use runtime::calls::SystemCalls;
use runtime::command::Command;
use runtime::kernel;
use runtime::root::{DeviceMapping, Root};
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;

runtime::command!(main);

/// The area in the memory of the computer.
struct Memory {
    /// Maps parts of it.
    root: Root,
    /// Where it is. `None` if there is none.
    area: Option<PciArea>,
    /// How fast the counter runs.
    rate: ClockRate,
}

/// A part of the area that is mapped.
struct Mapped(DeviceMapping);

impl Area for Memory {
    type Registers = Mapped;

    fn open(&mut self, first: Place, count: u16) -> Option<Mapped> {
        let area = self.area?;
        let start = u64::from(area.first_bus) * 256;
        let number = u64::from(first.0).checked_sub(start)?;
        // Each place has one Page.
        let address = area.address.get().checked_add(number * 4_096)?;
        let range = DeviceRange::new(DeviceAddress::new(address)?, count.into())?;
        let mapping = self.root.map_device(range, DeviceAccess::Registers);
        mapping.ok().map(Mapped)
    }

    fn close(&mut self, registers: Mapped) {
        // It has mapped them, so nothing can be wrong with that.
        let _ = self.root.unmap_device(registers.0);
    }

    fn wait(&mut self) {
        let start = kernel::read_counter();
        while kernel::read_counter().wrapping_sub(start) < self.rate.per_second / 1_000 {
            kernel::yield_now();
        }
    }
}

impl Registers for Mapped {
    fn read(&self, place: u32, width: Width) -> u32 {
        let place = place.into();
        let value = match width {
            Width::One => self.0.read_register::<u8>(place).map(u32::from),
            Width::Two => self.0.read_register::<u16>(place).map(u32::from),
            Width::Four => self.0.read_register::<u32>(place),
        };
        // The server names only places that exist.
        value.unwrap_or(u32::MAX)
    }

    fn write(&self, place: u32, width: Width, value: u32) {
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

/// Serves, and returns a code if that is not possible any more.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    // The first word is the name of the server.
    let settings = Settings::read(words.skip(1), |mistake| {
        runtime::println!("WARN pci: {mistake}");
    });
    if settings.area.is_none() {
        runtime::println!("WARN pci: there are no devices without the setting `area`");
    }
    let Err(failure) = serve(command, settings);
    runtime::println!("ERROR pci: {failure:?}");
    1
}

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve(command: &'static Command, settings: Settings) -> Result<Infallible, Failure> {
    let root = *command.root();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let reply = root.make_reply(&mut slots)?;
    let buses = settings.area.map(|area| Buses {
        first: area.first_bus,
        count: area.bus_count,
    });
    let memory = Memory {
        root,
        area: settings.area,
        rate: root.clock_rate()?,
    };
    let mut server = PciServer::new(root, notification, memory, buses, |problem| {
        runtime::println!("WARN pci: devices are missing: {problem}");
    })?;
    runtime::println!("pci: {} devices, with all bridges", server.count());

    // From here on, clients can send requests. So this comes last.
    let name = Name::new(SERVICE).ok_or(Error::NotFound)?;
    let endpoint = root.offer(name, &mut slots)?;
    let slots = Slots {
        endpoint,
        // It answers every request at once, so one Reply is enough.
        replies: [reply],
        notification: Some(notification),
        // None of its requests brings a capability.
        target: None,
    };
    Loop::new(slots).run(&mut server, &mut SystemCalls);
    // The Endpoint is gone, which happens only if the root program takes it back.
    Err(Error::Gone.into())
}
