//! The program around the [power server](power). It needs a start page, whose words can hold
//! [`Settings`], the permission to offer `power`, and its port in slot 2. The ports from the
//! settings are in the slots from 7 on, in this order. It ends only if something goes wrong, and
//! writes the reason to the log. Its code is 1 then, 2 if it has no port, 101 for a panic, and 102
//! for a wrong start page.
#![no_std]
#![no_main]

use abi::SlotName;
use power::{Device, PowerServer, Settings};
use protocol::power::{PORT, SERVICE};
use protocol::programs::{MORE_PORTS_SLOTS, PORTS_SLOT, PowerOff};
use protocol::start_page::Words;
use protocol::{Error, Failure, Name};
use runtime::calls::SystemCalls;
use runtime::command::Command;
use runtime::kernel;
use runtime::root::Root;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;

runtime::command!(main);

/// The ports of the computer that restart it and switch it off.
struct Ports {
    /// The ports for switching off, if they are known.
    power_off: Option<PowerOff>,
}

impl Ports {
    /// Returns the slot with the capability for a port that switches the computer off. `init` has
    /// filled the slots in the order of [`PowerOff::ports`].
    fn slot(&self, port: u16) -> Option<SlotName> {
        let ranges = self.power_off?.ports();
        let mut slots = ranges.zip(MORE_PORTS_SLOTS);
        slots.find_map(|(range, slot)| (range.first() == u64::from(port)).then_some(slot))
    }

    /// Returns whether `init` has handed over the ports for switching off. It reads only the
    /// control ports, because reading changes nothing there.
    fn are_there(&self) -> bool {
        let controls = self
            .power_off
            .map(|power_off| [power_off.control_a, power_off.control_b]);
        let mut controls = controls.into_iter().flatten().filter(|port| *port != 0);
        controls.all(|port| {
            let slot = self.slot(port);
            slot.is_some_and(|slot| kernel::port_in(slot, port.into(), 2).is_ok())
        })
    }
}

impl Device for Ports {
    fn write(&mut self, value: u8) {
        // `main` has tried the port. So this does not fail.
        let _ = kernel::port_out(PORTS_SLOT, PORT, 1, u64::from(value));
    }

    fn read_16(&mut self, port: u16) -> u16 {
        let value = self
            .slot(port)
            .and_then(|slot| kernel::port_in(slot, port.into(), 2).ok());
        // `main` has tried the control ports. So this does not fail.
        value.and_then(|value| value.try_into().ok()).unwrap_or(0)
    }

    fn write_16(&mut self, port: u16, value: u16) {
        if let Some(slot) = self.slot(port) {
            let _ = kernel::port_out(slot, port.into(), 2, value.into());
        }
    }

    fn write_8(&mut self, port: u16, value: u8) {
        if let Some(slot) = self.slot(port)
            && let Err(error) = kernel::port_out(slot, port.into(), 1, value.into())
        {
            // The server goes on in any case, as after a firmware that does not react.
            runtime::println!("ERROR power: port {port:#x}: {error:?}");
        }
    }

    fn counter(&mut self) -> u64 {
        kernel::read_counter()
    }
}

/// Serves, and returns a code if that is not possible any more.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    if kernel::port_in(PORTS_SLOT, PORT, 1).is_err() {
        runtime::println!("ERROR power: no port");
        return 2;
    }
    // The first word is the name of the server.
    let Settings { power_off } = Settings::read(words.skip(1), |mistake| {
        runtime::println!("WARN power: {mistake}");
    });
    let mut ports = Ports { power_off };
    if power_off.is_none() {
        runtime::println!("power: nobody knows how to switch this computer off");
    } else if !ports.are_there() {
        runtime::println!("ERROR power: the ports for switching off are missing");
        ports.power_off = None;
    }
    let Err(failure) = serve(*command.root(), ports);
    runtime::println!("ERROR power: {failure:?}");
    1
}

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve(root: Root, ports: Ports) -> Result<core::convert::Infallible, Failure> {
    let mut slots = FreeSlots::new();
    let reply = root.make_reply(&mut slots)?;
    let power_off = ports.power_off;
    let mut server = PowerServer::new(ports, root.clock_rate()?, power_off);
    let name = Name::new(SERVICE).ok_or(Error::NotFound)?;
    let endpoint = root.offer(name, &mut slots)?;
    let slots = Slots {
        endpoint,
        // It answers every request at once, keeps nothing and hears of nothing.
        replies: [reply],
        notification: None,
        target: None,
    };
    Loop::new(slots).run(&mut server, &mut SystemCalls);
    // The Endpoint is gone, which happens only if the root program takes it back.
    Err(Error::Gone.into())
}
