//! The program around the [file server](files). It needs the permission to offer `files`, and
//! asks `clock` for the time if it may connect to it. With the setting `disk=yes`, it keeps the
//! files on the disk behind the service `disk`. If that does not work, it writes the reason to
//! the log and keeps them in RAM. The files on a USB stick come from the service `stick`, as soon
//! as there is one.
//!
//! It expects a [start page](protocol::start_page), whose words can hold [`Settings`]. It ends
//! only if something goes wrong, and writes the reason to the log. Its code is 1 if the root
//! program has refused something, 101 for a panic, and 102 for a wrong start page.
#![no_std]
#![no_main]

use files::{CACHE, Clock, DiskFiles, DiskService, FileServer, Mistake, REPLIES, Settings};
use protocol::clock::{self, Answer, Request};
use protocol::files::{Moment, SERVICE};
use protocol::start_page::Words;
use protocol::{Error, Failure, Name};
use runtime::calls::SystemCalls;
use runtime::command::Command;
use runtime::links::Link;
use runtime::root::Root;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;
use runtime::stack::with_stack;

mod redox_disk;

use redox_disk::ServerDisk;

runtime::command!(main);

/// How many Pages of stack the server gets if it uses the disk: 1 MiB. RedoxFS needs up to
/// 320 KiB in a build without optimization. A test makes sure that half of this is enough.
const DISK_STACK: u64 = 256;

/// The server `clock`. It is below this one, and answers at once.
struct ClockService(&'static Link);

impl Clock for ClockService {
    fn seconds(&mut self) -> u64 {
        self.now().seconds()
    }

    fn now(&mut self) -> Moment {
        // The link connects by itself, also to a new clock after the end of the first one.
        match self.0.ask(&Request::Now) {
            Ok(Answer::Now(now)) => {
                Moment::new(now.seconds(), now.nanoseconds()).unwrap_or_default()
            }
            _ => Moment::default(),
        }
    }
}

/// Serves, and returns a code if that is not possible any more.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    // The first word is the name of the server.
    let settings = Settings::read(words.skip(1), |word, mistake| match mistake {
        Mistake::Unknown => runtime::println!("WARNING files: unknown setting `{word}`"),
        Mistake::WrongValue => runtime::println!("WARNING files: wrong value in `{word}`"),
    });
    let result = if settings.disk {
        with_stack(Root::new(), DISK_STACK, || serve(command, settings))
    } else {
        Ok(serve(command, settings))
    };
    let (Ok(Err(failure)) | Err(failure)) = result;
    runtime::println!("ERROR files: {failure:?}");
    1
}

/// Opens the file system on the disk. Writes to the log what it has found.
fn open_disk(service: DiskService) -> Option<DiskFiles<ServerDisk<DiskService>>> {
    match DiskFiles::open(service, CACHE) {
        Ok(files) if files.can_change() => {
            runtime::println!("files: all files are on the disk");
            Some(files)
        }
        Ok(files) => {
            runtime::println!("WARNING files: the disk can only be read");
            Some(files)
        }
        Err(reason) => {
            runtime::println!("WARNING files: the disk is not used, because {reason}");
            runtime::println!("WARNING files: all files are in RAM, and will be lost");
            None
        }
    }
}

/// Makes what the server needs, and receives requests until it fails. Returns the reason.
fn serve(
    command: &'static Command,
    settings: Settings,
) -> Result<core::convert::Infallible, Failure> {
    let root = Root::new();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let mut replies = [notification; REPLIES];
    for reply in &mut replies {
        *reply = root.make_reply(&mut slots)?;
    }
    let clock = Name::new(clock::SERVICE).ok_or(Error::NotFound)?;
    let clock = ClockService(command.link(clock)?);
    let disk = if settings.disk {
        let slot = slots.take().ok_or(Error::LimitReached)?;
        open_disk(DiskService::new(root, slot))
    } else {
        None
    };
    let stick = slots.take().ok_or(Error::LimitReached)?;
    // This asks nobody yet. The first request that needs a stick connects.
    let arrived = slots.take().ok_or(Error::LimitReached)?;
    let mut server = FileServer::with_disk(root, notification, clock, settings.limit, disk)?
        .with_tmp(settings.tmp)
        .with_stick(stick, notification);

    // From here on, clients can send requests. So this comes last.
    let name = Name::new(SERVICE).ok_or(Error::NotFound)?;
    let endpoint = root.offer(name, &mut slots)?;
    let slots = Slots {
        endpoint,
        replies,
        notification: Some(notification),
        // For the Notification of a `listen`.
        target: Some(arrived),
    };
    Loop::new(slots).run(&mut server, &mut SystemCalls);
    // The Endpoint is gone, which happens only if the root program takes it back.
    Err(Error::Gone.into())
}
