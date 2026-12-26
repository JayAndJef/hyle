//! The program around the [clock server](clock). It needs the permission to offer `clock`, the
//! ports of the clock chip in slot 2, and the kernel's timer in slot 3. It ends only if something
//! goes wrong, and writes the reason to the log. Its code is 1 then, or 2 if it has no ports or
//! no timer.
#![no_std]
#![no_main]

use abi::{SlotName, rights};
use clock::{ClockServer, Device, TIMER};
use protocol::clock::{FIRST_PORT, INTERRUPT, MAX_SLEEPING, SERVICE};
use protocol::programs::{INTERRUPT_SLOTS, PORTS_SLOT};
use protocol::{Error, Failure, Name};
use runtime::calls::SystemCalls;
use runtime::kernel;
use runtime::root::Root;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;

runtime::main!(main);

/// The port that takes the number of a register.
const REGISTER: u64 = FIRST_PORT;

/// The port for the contents of this register.
const VALUE: u64 = FIRST_PORT + 1;

/// The slot of the timer.
const INTERRUPT_SLOT: SlotName = {
    let [first, ..] = INTERRUPT_SLOTS;
    first
};

/// The clock chip of the computer, the counter of its processor, and the kernel's timer.
struct Computer;

impl Device for Computer {
    // `main` has tried the ports. So no access fails.
    fn read(&mut self, register: u8) -> u8 {
        let _ = kernel::port_out(PORTS_SLOT, REGISTER, 1, u64::from(register));
        let value = kernel::port_in(PORTS_SLOT, VALUE, 1);
        value
            .ok()
            .and_then(|value| u8::try_from(value).ok())
            .unwrap_or(u8::MAX)
    }

    fn set_timer(&mut self, nanoseconds: u64) -> u64 {
        // `serve` has connected it, so this does not fail either.
        kernel::set_timer(INTERRUPT_SLOT, INTERRUPT, nanoseconds).unwrap_or(0)
    }

    fn counter(&mut self) -> u64 {
        kernel::read_counter()
    }
}

/// Serves, and returns a code if that is not possible any more.
fn main(_argument: u64) -> u64 {
    if kernel::port_in(PORTS_SLOT, VALUE, 1).is_err() {
        runtime::println!("ERROR clock: no ports");
        return 2;
    }
    let Err(failure) = serve();
    runtime::println!("ERROR clock: {failure:?}");
    if failure == NO_TIMER { 2 } else { 1 }
}

/// `init` has not given the timer to this program.
const NO_TIMER: Failure = Failure::Error(Error::NotAllowed);

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve() -> Result<core::convert::Infallible, Failure> {
    let root = Root::new();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let signal = slots.take().ok_or(Error::LimitReached)?;
    // The Notification is new, and the slot is empty.
    kernel::copy(notification, signal, rights::WRITE, TIMER).map_err(|_| Error::NotAllowed)?;
    kernel::bind(INTERRUPT_SLOT, INTERRUPT, signal.raw()).map_err(|_| NO_TIMER)?;
    let mut replies = [notification; MAX_SLEEPING + 1];
    for reply in &mut replies {
        *reply = root.make_reply(&mut slots)?;
    }
    let target = slots.take().ok_or(Error::LimitReached)?;
    let name = Name::new(SERVICE).ok_or(Error::NotFound)?;
    // Clients can send requests from here on. They wait until the loop runs.
    let endpoint = root.offer(name, &mut slots)?;
    let rate = root.clock_rate()?;
    // All other slots are for the Notifications of clients.
    let mut server = ClockServer::new(root, notification, slots, Computer, rate)?;
    let slots = Slots {
        endpoint,
        replies,
        notification: Some(notification),
        target: Some(target),
    };
    Loop::new(slots).run(&mut server, &mut SystemCalls);
    // The Endpoint is gone, which happens only if the root program takes it back.
    Err(Error::Gone.into())
}
