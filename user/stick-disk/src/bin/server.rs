//! The program around the [server for `/home` on a stick](stick_disk). It expects a
//! [start page](protocol::start_page), whose words hold [`Settings`]. It needs the permission to
//! offer `usb-disks` and `disk`, and asks `clock` for alarms if it may connect to it.
//!
//! `docs/spec/stick-disk.md` lists the codes for the end. After a panic it is 101, and 102 for a
//! wrong start page.
#![no_std]
#![no_main]

use abi::SlotName;
use protocol::start_page::Words;
use protocol::usb_devices::MAX_CLIENTS;
use protocol::{Error, Failure, Name, disk, usb_devices};
use runtime::calls::SystemCalls;
use runtime::command::Command;
use runtime::kernel;
use runtime::root::Root;
use runtime::server::Slots;
use runtime::slots::FreeSlots;
use stick_disk::{ALARM, End, Front, GONE, Patient, Pump, Settings, Watch, work};

runtime::command!(main);

/// Serves until the program has to end, and returns the code for that.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    let report = |mistake| runtime::println!("WARN stick-disk: {mistake}");
    let settings = match Settings::read(words.skip(1), report) {
        Ok(settings) => settings,
        Err(useless) => {
            runtime::println!("ERROR stick-disk: {useless}");
            return useless.end().code();
        }
    };
    match serve(command, settings) {
        Ok(end) => {
            if let End::Stopped(error) = end {
                runtime::println!("ERROR stick-disk: it cannot receive any more: {error:?}");
            }
            end.code()
        }
        Err(failure) => {
            runtime::println!("ERROR stick-disk: it cannot start: {failure:?}");
            End::CannotStart.code()
        }
    }
}

/// Makes what the server needs, and works. Returns how that has ended.
fn serve(command: &'static Command, settings: Settings) -> Result<End, Failure> {
    let root = *command.root();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let gone = with_badge(notification, GONE, &mut slots)?;
    let alarm = with_badge(notification, ALARM, &mut slots)?;
    let replies = [root.make_reply(&mut slots)?, root.make_reply(&mut slots)?];
    let mut take = || slots.take().ok_or(Error::LimitReached);
    let (target, clock) = (take()?, take()?);
    let mut listeners = [target; MAX_CLIENTS];
    for slot in &mut listeners {
        *slot = take()?;
    }
    let front = Front::new(root, gone, listeners, settings)?;
    let watch = Watch::new(root, kernel::read_counter, root.clock_rate()?, clock, alarm);
    let time = Patient::new(watch, kernel::yield_now);

    // From here on, drivers can send requests. So this comes last.
    let endpoint = offer(&root, usb_devices::DISKS_SERVICE, &mut slots)?;
    let server_slots = Slots {
        endpoint,
        // One request can wait, and another one can come meanwhile.
        replies,
        notification: Some(notification),
        // For the Notifications of the drivers.
        target: Some(target),
    };
    let log = |line: core::fmt::Arguments<'_>| runtime::println!("{line}");
    let mut pump = Pump::new(front, server_slots, SystemCalls, time, log);
    Ok(work(&mut pump, || {
        // At the same Endpoint, because a program has only one.
        offer(&root, disk::SERVICE, &mut slots).map(drop)
    }))
}

/// Offers a service, and returns the Endpoint for all of them.
fn offer(root: &Root, name: &str, slots: &mut FreeSlots) -> Result<SlotName, Failure> {
    let name = Name::new(name).ok_or(Error::NotFound)?;
    root.offer(name, slots)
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
