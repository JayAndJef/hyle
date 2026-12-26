//! The disk server, as `docs/spec/disk.md` specifies it: it reads and writes the blocks of one
//! virtio disk.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call |
//! | `src/hardware.rs` | The traits [`Hardware`], [`Page`] and [`Signals`]: all that a test imitates |
//! | `src/driver.rs` | [`Disk`]: getting the device ready, its requests, time-outs and the reset |
//! | `src/layout.rs` | Finding the registers, from the list of capabilities in the settings |
//! | `src/registers.rs` | Reaching the registers, Page by Page |
//! | `src/queue.rs` | The memory that the driver shares with the device |
//! | `src/patience.rs` | [`Patience`]: waiting for the device, but not for ever |
//! | `src/trouble.rs` | [`Trouble`]: what can go wrong, for the log |
//! | `src/settings.rs` | The words of the start page |
//! | `src/bin/server.rs` | The program around the server, with the real device |
//! | `tests/server/` | Its tests, for any system |
//!
//! `docs/design/disk.md` explains how a block gets from the disk into a program. Everything about
//! the device comes from the specification "Virtual I/O Device (VIRTIO) Version 1.2".
//!
//! # How it waits
//! The server carries out one request at a time, and waits for the disk in the middle of it. So
//! nobody else gets an answer meanwhile, for 5 seconds at most. That is what the page allows, and
//! there is only one client.
//!
//! It waits at its Notification, outside of the loop. All signals of the server arrive there, and
//! whoever waits takes all of them. So [`Patience`] must lose none:
//!
//! | Signal | While the server waits for the disk | In the loop |
//! |---|---|---|
//! | [`INTERRUPT`] | It acknowledges it, and looks at the disk | It acknowledges it |
//! | [`ALARM`] | It checks the time. If the 5 seconds are over, the request fails | Nothing: it comes from a request that is finished |
//! | [`GONE`] | It looks whether `clock` has ended. It remembers the signal, and asks after the request which client has ended | It asks which client has ended |
//!
//! Messages wait at the Endpoint until the request is finished.
#![no_std]
#![forbid(unsafe_code)]

mod driver;
mod hardware;
mod layout;
mod patience;
mod queue;
mod registers;
mod settings;
mod trouble;

pub use driver::Disk;
pub use hardware::{ALARM, GONE, Hardware, INTERRUPT, Page, Signals};
pub use patience::{Patience, TIME_LIMIT};
pub use settings::{Mistake, Settings};
pub use trouble::Trouble;

use abi::SlotName;
use protocol::disk::{Answer, BUFFER_PAGES, DISK_FAILED, MAX_BLOCKS, READ_ONLY, Request, VERSION};
use protocol::memory::Pages;
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Outcome, Server};

/// The size of the buffer of a client.
const BUFFER: Pages = match Pages::new(BUFFER_PAGES) {
    Some(pages) => pages,
    None => panic!("a request can name 16 Pages"),
};

/// The server. `H` is the device, `S` are the signals, and `C` is the kernel, or their stand-ins
/// in a test.
#[derive(Debug)]
pub struct DiskServer<H: Hardware, S, C = SystemCalls> {
    /// The client, if there is one.
    clients: Clients<(), 1, C>,
    /// The disk.
    disk: Disk<H, C>,
    /// How the server waits for it.
    patience: Patience<S, C>,
}

impl<H: Hardware, S: Signals, C: RootCalls> DiskServer<H, S, C> {
    /// Does nothing with the disk yet. The first request gets it ready.
    ///
    /// The root program signals `notification` when a client or `clock` ends. In the program, that
    /// is a capability with the badge [`GONE`] for the Notification of the server.
    ///
    /// # Errors
    /// As for [`Root::listen`].
    pub fn new(
        root: Root<C>,
        notification: SlotName,
        disk: Disk<H, C>,
        patience: Patience<S, C>,
    ) -> Result<Self, Failure> {
        Ok(Self {
            clients: Clients::new(root, notification)?,
            disk,
            patience,
        })
    }

    /// Forgets the client if it has ended.
    fn forget_ended(&mut self) {
        self.clients.forget_ended(|_, ()| {});
    }

    /// Carries out a request, but does not clean up after it.
    fn carry_out(&mut self, request: Request, client: ProgramNumber) -> Result<Answer, Error> {
        let failed = |_: Trouble| DISK_FAILED;
        let (first, count, writes) = match request {
            Request::Describe => return Ok(Answer::Describe { version: VERSION }),
            Request::Buffer => {
                if self.clients.find(client).is_none() {
                    // The place of a client that has crashed is free at once.
                    self.forget_ended();
                }
                return self.clients.open_buffer(client, BUFFER).map(Answer::Buffer);
            }
            Request::Size => {
                let facts = self.disk.ready(&mut self.patience).map_err(failed)?;
                return Ok(Answer::Size {
                    blocks: facts.blocks,
                    is_writable: facts.is_writable,
                });
            }
            Request::Flush => {
                self.clients.buffer(client)?;
                self.disk.flush(&mut self.patience).map_err(failed)?;
                return Ok(Answer::Flush);
            }
            Request::Read { first, count } => (first, count, false),
            Request::Write { first, count } => (first, count, true),
        };
        let buffer = self.clients.buffer(client)?;
        if !(1..=MAX_BLOCKS).contains(&count) {
            return Err(Error::InvalidArgument(Argument::Word2));
        }
        let facts = self.disk.ready(&mut self.patience).map_err(failed)?;
        if first
            .checked_add(count)
            .is_none_or(|end| end > facts.blocks)
        {
            return Err(Error::InvalidArgument(Argument::Word1));
        }
        if writes {
            if !facts.is_writable {
                return Err(READ_ONLY);
            }
            #[cfg(feature = "testing")]
            if let Some(mischief) = asked_for(buffer, count) {
                self.disk.misbehave(&mut self.patience, mischief);
            }
            let result = self.disk.write(&mut self.patience, first, count, buffer);
            result.map_err(failed)?;
            Ok(Answer::Write)
        } else {
            let result = self.disk.read(&mut self.patience, first, count, buffer);
            result.map_err(failed)?;
            Ok(Answer::Read)
        }
    }
}

/// Returns what a text in the blocks that somebody writes asks the driver to do wrong.
#[cfg(feature = "testing")]
fn asked_for(buffer: &runtime::root::Mapping, count: u64) -> Option<queue::Mischief> {
    use queue::Mischief;

    /// The texts.
    const TEXTS: [(&[u8], Mischief); 2] = [
        (b"crash the driver of the disk", Mischief::Crash),
        (b"send the disk to a wrong address", Mischief::WrongAddress),
    ];
    let mut block = [0; 4_096];
    (0..count).find_map(|number| {
        // `count` is not more than what fits into the buffer.
        buffer.read(number * 4_096, &mut block).ok()?;
        let has = |text: &[u8]| block.windows(text.len()).any(|part| part == text);
        let asked = TEXTS.iter().find(|(text, _)| has(text));
        asked.map(|(_, mischief)| *mischief)
    })
}

impl<H: Hardware, S: Signals, C: RootCalls> Server for DiskServer<H, S, C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let result = self.carry_out(request, call.client());
        self.patience.end();
        if self.patience.take_ended() {
            self.forget_ended();
        }
        result.map(Outcome::Answer)
    }

    fn signal(&mut self, bits: u64, _context: &mut Context<'_, Request>) {
        if bits & INTERRUPT != 0 {
            self.patience.acknowledge();
        }
        // A signal can come without a reason, so it asks in any case.
        self.forget_ended();
    }
}
