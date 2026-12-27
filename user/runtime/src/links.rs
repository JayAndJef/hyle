//! The servers that a program talks to, with one connection for each.
//!
//! A program can have only one connection to a server: a second one ends the first. But
//! several parts of it can need the same server. For example, `cat` reads a file from `files`,
//! and prints into another one there. So all of them ask here.

use core::cell::{Cell, OnceCell, RefCell};
use core::num::NonZeroU16;

use abi::SlotName;
use protocol::programs::{self, LAST_SLOT};
use protocol::{Error, Failure, Name, ProgramNumber, TypedRequest};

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
                server: Cell::new(None),
                first: Cell::new(None),
                buffer: OnceCell::new(),
                spare: RefCell::new(None),
            });
            if link.service == service {
                return Ok(link);
            }
        }
        Err(Error::LimitReached.into())
    }

    /// Fills all buffers with zeros. The servers keep them, and
    /// [another program](crate::root::Root::become_program) could read them otherwise.
    pub fn clear_buffers(&self) {
        for link in self.links.iter().filter_map(OnceCell::get) {
            for buffer in link.buffer.get().into_iter().chain(&*link.spare.borrow()) {
                let mut place = 0;
                // The end of the buffer ends this.
                while buffer.write(place, &[0; 256]).is_ok() {
                    place = place.saturating_add(256);
                }
            }
        }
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
        link.server.set(None);
        link.first.set(None);
        for buffer in [link.buffer.take(), link.spare.take()] {
            link.give_up(buffer);
        }
    }
}

/// The connection to one server, with its buffer.
///
/// It connects by itself, and connects again if the server has ended and there is a new one.
/// But once it has a buffer, it stays with its server: a new one would know nothing of what
/// the program has opened there. Every request returns [`Error::Gone`] then. Only
/// [`Network`](crate::network::Network) goes on with the next server, because it knows which
/// streams were at the last one.
#[derive(Debug)]
pub struct Link<C = SystemCalls> {
    /// Finds the server, and maps the buffer.
    root: Root<C>,
    /// The name of the service.
    service: Name,
    /// The slot for its capability.
    slot: SlotName,
    /// The server to which it was connected last.
    server: Cell<Option<ProgramNumber>>,
    /// The first server, if [`reach`](Self::reach) has been used.
    first: Cell<Option<ProgramNumber>>,
    /// The buffer, if somebody has got a reference to it. It stays until the end.
    buffer: OnceCell<Mapping>,
    /// The buffer, as long as only [`with_buffer`](Self::with_buffer) has needed it. So the link
    /// can give it up.
    spare: RefCell<Option<Mapping>>,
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
            Err(Failure::Error(Error::Gone)) if !self.has_buffer() => {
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
        let buffer = match self.spare.take() {
            Some(buffer) => buffer,
            None => self.open_buffer(protocol)?,
        };
        Ok(self.buffer.get_or_init(|| buffer))
    }

    /// Does something with the buffer, and asks for it the first time. In contrast to
    /// [`buffer`](Self::buffer), nobody keeps a reference to it. So
    /// [`reach`](Self::reach) can still go on with another server.
    ///
    /// # Errors
    /// Those of [`buffer`](Self::buffer).
    pub(crate) fn with_buffer<T>(
        &self,
        protocol: NonZeroU16,
        work: impl FnOnce(&Mapping) -> T,
    ) -> Result<T, Failure> {
        if let Some(buffer) = self.buffer.get() {
            return Ok(work(buffer));
        }
        let buffer = match self.spare.take() {
            Some(buffer) => buffer,
            None => self.open_buffer(protocol)?,
        };
        let result = work(&buffer);
        self.spare.replace(Some(buffer));
        Ok(result)
    }

    /// Returns the server at the other end. `None` if it has ended, or if nobody has asked it
    /// for anything yet.
    pub fn server(&self) -> Option<ProgramNumber> {
        let server = self.server.get()?;
        // The slot becomes empty when the server ends.
        (!{ self.root.calls() }.is_empty(self.slot)).then_some(server)
    }

    /// Returns whether there was a server that has ended.
    pub fn has_ended(&self) -> bool {
        self.server.get().is_some() && self.server().is_none()
    }

    /// Returns whether there is a buffer.
    fn has_buffer(&self) -> bool {
        self.buffer.get().is_some() || self.spare.borrow().is_some()
    }

    /// Asks the server for the buffer.
    fn open_buffer(&self, protocol: NonZeroU16) -> Result<Mapping, Failure> {
        let connection = Connection::with_calls(self.root.calls(), self.slot, None);
        match connection.open_buffer(&self.root, protocol) {
            Err(Failure::Error(Error::Gone)) => {
                self.connect()?;
                connection.open_buffer(&self.root, protocol)
            }
            result => result,
        }
    }

    /// Unmaps a buffer that nobody uses any more.
    fn give_up(&self, buffer: Option<Mapping>) {
        if let Some(buffer) = buffer {
            // It fails only if the server has taken the Pages with it. They are gone then.
            let _ = self.root.unmap(buffer);
        }
    }

    /// Makes sure that there is a connection, and returns the server. If the last one has
    /// ended, this gives up its buffer and connects to the next one.
    ///
    /// # Errors
    /// - [`Error::Gone`] if the server has ended, and somebody has a reference to its buffer.
    /// - [`Error::NotAllowed`] if this program may not connect to the service.
    /// - [`Error::NotFound`] if there is no such service.
    pub(crate) fn reach(&self) -> Result<ProgramNumber, Failure> {
        let last = self.server.get();
        self.first.set(self.first.get().or(last));
        // The slot becomes empty when the server ends.
        if let Some(server) = last
            && !{ self.root.calls() }.is_empty(self.slot)
        {
            return Ok(server);
        }
        if self.buffer.get().is_some() {
            return Err(Error::Gone.into());
        }
        self.give_up(self.spare.take());
        let server = self.connect()?;
        self.first.set(self.first.get().or(Some(server)));
        Ok(server)
    }

    /// Sends a request about something that belongs to a server, such as a stream. With `None`,
    /// that is the first server of this link.
    ///
    /// # Errors
    /// Those of [`ask`](Self::ask), and [`Error::Gone`] if the link leads to another server now.
    /// The number would mean something else there.
    pub(crate) fn ask_at<R: TypedRequest>(
        &self,
        server: Option<ProgramNumber>,
        request: &R,
    ) -> Result<R::Answer, Failure> {
        let Some(server) = server.or(self.first.get()) else {
            // Only `reach` goes on with another server.
            return self.ask(request);
        };
        if self.server.get() != Some(server) {
            return Err(Error::Gone.into());
        }
        Connection::with_calls(self.root.calls(), self.slot, None).ask(request)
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
        if self.has_buffer() {
            return Err(Error::Gone.into());
        }
        self.connect().map(drop)
    }

    /// Puts a capability for the service into the slot. Returns the server.
    fn connect(&self) -> Result<ProgramNumber, Failure> {
        // After the end of a server, the slot is empty already.
        { self.root.calls() }.delete(self.slot);
        let request = programs::Request::Connect { name: self.service };
        let root = self.root.connection();
        let answer = root.ask_for_capability(&request, self.slot)?;
        let programs::Answer::Connect { server, .. } = answer else {
            return Err(Failure::Malformed);
        };
        self.server.set(Some(server));
        Ok(server)
    }
}
