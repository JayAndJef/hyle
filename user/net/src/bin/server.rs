//! The program around the [server for the network](net). It needs the permission to offer
//! `network`, `network-listen` and `network-cards`, and asks `clock` and `random`.
//!
//! It has no settings, and ignores its start page. It ends only if something goes wrong, and writes
//! the reason to the log. Its code is 1 if the root program has refused something, and 101 for a
//! panic.
#![no_std]
#![no_main]

use core::convert::Infallible;

use abi::SlotName;
use net::{ALARM, Clock, GONE, Listeners, NetServer, REPLIES};
use protocol::start_page::Words;
use protocol::{Error, Failure, Name, network, network_cards};
use runtime::calls::SystemCalls;
use runtime::command::Command;
use runtime::kernel;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;

runtime::command!(main);

/// Serves, and returns a code if that is not possible any more.
fn main(command: &'static Command, _: Words<'static>) -> u64 {
    let Err(failure) = serve(command);
    runtime::println!("ERROR net: {failure:?}");
    1
}

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve(command: &'static Command) -> Result<Infallible, Failure> {
    let root = *command.root();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let gone = with_badge(notification, GONE, &mut slots)?;
    let alarm = with_badge(notification, ALARM, &mut slots)?;
    let mut replies = [notification; REPLIES];
    for reply in &mut replies {
        *reply = root.make_reply(&mut slots)?;
    }
    let mut take = || slots.take().ok_or(Error::LimitReached);
    let (target, clock) = (take()?, take()?);
    let mut listeners: Listeners = [target; _];
    for slot in &mut listeners {
        *slot = take()?;
    }
    let clock = Clock::new(root, kernel::read_counter, root.clock_rate()?, clock, alarm);
    let server = NetServer::new(root, clock, gone, listeners)?;

    // From here on, clients can send requests. So this comes last. All services share the one
    // Endpoint that a program has.
    let name = |name| Name::new(name).ok_or(Error::NotFound);
    root.offer(name(network::SERVICE)?, &mut slots)?;
    root.offer(name(network::LISTEN_SERVICE)?, &mut slots)?;
    let endpoint = root.offer(name(network_cards::SERVICE)?, &mut slots)?;
    // More than 180 are left, and at most 32 programs can be clients.
    let mut server = server.with_slots(slots);
    let slots = Slots {
        endpoint,
        replies,
        notification: Some(notification),
        // For the Notifications of the drivers and of the clients.
        target: Some(target),
    };
    let error = Loop::new(slots).run(&mut server, &mut SystemCalls);
    runtime::println!("ERROR net: it cannot receive any more: {error:?}");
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
