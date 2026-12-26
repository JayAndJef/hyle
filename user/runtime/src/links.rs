//! The servers that a program talks to, with one connection for each.
//!
//! A program can have only one connection to a server: a second one ends the first. But
//! several parts of it can need the same server. For example, `cat` reads a file from `files`,
//! and prints into another one there. So all of them ask here.

use core::cell::OnceCell;
use core::num::NonZeroU16;

use abi::SlotName;
use protocol::programs::{self, LAST_SLOT};
use protocol::{Error, Failure, Name, TypedRequest};

use crate::calls::SystemCalls;
use crate::client::Connection;
use crate::root::{Mapping, Root, RootCalls};

/// How many servers a program can talk to through [`Links`].
pub const MAX_LINKS: usize = 12;

/// The slots for their capabilities, directly before that of the log server.
/// [`FreeSlots`](crate::slots::FreeSlots) never hands them out.
pub const LINK_SLOTS: [SlotName; MAX_LINKS] = {
    // One after the other. The last slot is far above 12, so none of these overflows.
    let first = LAST_SLOT.raw() - 12;
    [
        SlotName::from_raw(first),
        SlotName::from_raw(first + 1),
        SlotName::from_raw(first + 2),
        SlotName::from_raw(first + 3),
        SlotName::from_raw(first + 4),
        SlotName::from_raw(first + 5),
        SlotName::from_raw(first + 6),
        SlotName::from_raw(first + 7),
        SlotName::from_raw(first + 8),
        SlotName::from_raw(first + 9),
        SlotName::from_raw(first + 10),
        SlotName::from_raw(first + 11),
    ]
};

/// One [`Link`] for each server that a program needs. It makes them when somebody asks for
/// them, and keeps them until the program ends.
#[derive(Debug)]
pub struct Links<C = SystemCalls> {
    /// Finds the servers.
    root: Root<C>,
    /// The links so far. Those that are filled are at the front.
    links: [OnceCell<Link<C>>; MAX_LINKS],
}

impl<C> Links<C> {
    /// Knows no server yet.
    #[must_use]
    pub const fn new(root: Root<C>) -> Self {
        Self {
            root,
            links: [const { OnceCell::new() }; MAX_LINKS],
        }
    }
}

impl<C: RootCalls> Links<C> {
    /// Returns the link to a service. It connects at the first request, so this works also if
    /// there is no such service.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if there are links to [`MAX_LINKS`] others.
    pub fn get(&self, service: Name) -> Result<&Link<C>, Failure> {
        for (place, slot) in self.links.iter().zip(LINK_SLOTS) {
            let link = place.get_or_init(|| Link {
                root: self.root,
                service,
                slot,
                buffer: OnceCell::new(),
            });
            if link.service == service {
                return Ok(link);
            }
        }
        Err(Error::LimitReached.into())
    }

    /// Gives up the connection to a service, with its buffer. The next request connects again.
    ///
    /// Only a program that outlives its servers needs this, such as `init`: a link with a buffer
    /// never finds the next server by itself.
    pub fn reset(&mut self, service: Name) {
        let mut links = self.links.iter_mut().filter_map(OnceCell::get_mut);
        let Some(link) = links.find(|link| link.service == service) else {
            return;
        };
        { link.root.calls() }.delete(link.slot);
        if let Some(buffer) = link.buffer.take() {
            // It fails only if the server has taken the Pages with it. They are gone then.
            let _ = link.root.unmap(buffer);
        }
    }
}

/// The connection to one server, with its buffer.
///
/// It connects by itself, and connects again if the server has ended and there is a new one.
/// But once it has a buffer, it stays with its server: a new one would know nothing of what
/// the program has opened there. Every request returns [`Error::Gone`] then.
#[derive(Debug)]
pub struct Link<C = SystemCalls> {
    /// Finds the server, and maps the buffer.
    root: Root<C>,
    /// The name of the service.
    service: Name,
    /// The slot for its capability.
    slot: SlotName,
    /// The buffer, if somebody has needed it.
    buffer: OnceCell<Mapping>,
}

impl<C: RootCalls> Link<C> {
    /// Sends a request and waits for the answer.
    ///
    /// # Errors
    /// - Those of [`Connection::ask`].
    /// - [`Error::NotAllowed`] also if this program may not connect to the service.
    /// - [`Error::NotFound`] also if there is no such service.
    pub fn ask<R: TypedRequest>(&self, request: &R) -> Result<R::Answer, Failure> {
        let connection = Connection::with_calls(self.root.calls(), self.slot, None);
        match connection.ask(request) {
            // The slot is empty, or the server has ended.
            Err(Failure::Error(Error::Gone)) if self.buffer.get().is_none() => {
                self.connect()?;
                connection.ask(request)
            }
            result => result,
        }
    }

    /// Returns the buffer, and asks for it the first time. `protocol` is any protocol of the
    /// server that has one.
    ///
    /// # Errors
    /// Those of [`ask`](Self::ask) and of [`Connection::open_buffer`].
    pub fn buffer(&self, protocol: NonZeroU16) -> Result<&Mapping, Failure> {
        if let Some(buffer) = self.buffer.get() {
            return Ok(buffer);
        }
        let connection = Connection::with_calls(self.root.calls(), self.slot, None);
        let buffer = match connection.open_buffer(&self.root, protocol) {
            Err(Failure::Error(Error::Gone)) => {
                self.connect()?;
                connection.open_buffer(&self.root, protocol)?
            }
            result => result?,
        };
        Ok(self.buffer.get_or_init(|| buffer))
    }

    /// Connects once more, to find out whether the service can be reached at all. The errors
    /// [`Error::NotFound`] and [`Error::NotAllowed`] of [`ask`](Self::ask) can come from the
    /// server too.
    ///
    /// # Errors
    /// - [`Error::Gone`] if there is a buffer already, because the link then stays with its server.
    /// - [`Error::NotAllowed`] if this program may not connect to the service.
    /// - [`Error::NotFound`] if there is no such service.
    pub fn connect_again(&self) -> Result<(), Failure> {
        if self.buffer.get().is_some() {
            return Err(Error::Gone.into());
        }
        self.connect()
    }

    /// Puts a capability for the service into the slot.
    fn connect(&self) -> Result<(), Failure> {
        // After the end of a server, the slot is empty already.
        { self.root.calls() }.delete(self.slot);
        let request = programs::Request::Connect { name: self.service };
        let root = self.root.connection();
        root.ask_for_capability(&request, self.slot).map(drop)
    }
}
