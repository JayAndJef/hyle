//! The program around the [server for sticks](stick). It needs the permission to offer `stick` and
//! `usb-devices`, and asks `clock` for the time if it may connect to it.
//!
//! It has no settings, and ignores its start page. It ends only if something goes wrong, and writes
//! the reason to the log. Its code is 1 if the root program has refused something, and 101 for a
//! panic.
#![no_std]
#![no_main]

use core::convert::Infallible;

use abi::SlotName;
use protocol::start_page::Words;
use protocol::usb_devices::MAX_CLIENTS;
use protocol::{Error, Failure, Name, stick as files, usb_devices};
use runtime::calls::SystemCalls;
use runtime::command::Command;
use runtime::kernel;
use runtime::server::Slots;
use runtime::slots::FreeSlots;
use stick::{ALARM, Front, GONE, Listeners, Pump, Watch, work};

runtime::command!(main);

/// Serves, and returns a code if that is not possible any more.
fn main(command: &'static Command, _: Words<'static>) -> u64 {
    let Err(failure) = serve(command);
    runtime::println!("ERROR stick: {failure:?}");
    1
}

/// Makes what the server needs, and works until it cannot receive any more. Returns the reason.
fn serve(command: &'static Command) -> Result<Infallible, Failure> {
    let root = *command.root();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let gone = with_badge(notification, GONE, &mut slots)?;
    let alarm = with_badge(notification, ALARM, &mut slots)?;
    let reply = root.make_reply(&mut slots)?;
    let mut take = || slots.take().ok_or(Error::LimitReached);
    let (target, clock, files_listener) = (take()?, take()?, take()?);
    let mut drivers = [target; MAX_CLIENTS];
    for slot in &mut drivers {
        *slot = take()?;
    }
    let listeners = Listeners {
        drivers,
        files: files_listener,
    };
    let front = Front::new(root, gone, listeners)?;
    let watch = Watch::new(root, kernel::read_counter, root.clock_rate()?, clock, alarm);

    // From here on, clients can send requests. So this comes last. Both services share the one
    // Endpoint that a program has.
    let name = |name| Name::new(name).ok_or(Error::NotFound);
    root.offer(name(files::SERVICE)?, &mut slots)?;
    let endpoint = root.offer(name(usb_devices::SERVICE)?, &mut slots)?;
    let slots = Slots {
        endpoint,
        // It answers every request at once, so one Reply is enough.
        replies: [reply],
        notification: Some(notification),
        // For the Notifications of the clients.
        target: Some(target),
    };
    let log = |line: core::fmt::Arguments<'_>| runtime::println!("{line}");
    let mut pump = Pump::new(front, slots, SystemCalls, watch, log);
    let error = work(&mut pump);
    runtime::println!("ERROR stick: it cannot receive any more: {error:?}");
    // The Endpoint is gone, which happens only if the root program takes it back.
    Err(Error::Gone.into())
}

/// Returns a new capability for the Notification, with this badge.
fn with_badge(
    notification: SlotName,
    badge: u64,
    slots: &mut FreeSlots,
) -> Result<SlotName, Error> {
    let slot = slots.take().ok_or(Error::LimitReached)?;
    // The Notification is new, and the slot is empty.
    kernel::copy(notification, slot, abi::rights::WRITE, badge).map_err(|_| Error::NotAllowed)?;
    Ok(slot)
}
