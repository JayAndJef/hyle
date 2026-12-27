//! What a server keeps for each of its clients, and how it hears that one has ended.

use alloc::vec::Vec;

use abi::SlotName;
use protocol::common::Buffer;
use protocol::memory::{Access, Pages, SharedAccess};
use protocol::{Error, Failure, Name, ProgramNumber};

use crate::calls::SystemCalls;
use crate::root::{Mapping, Root, RootCalls};

/// The clients of a server for which it keeps something: a value of the type `T`, and a
/// buffer if the client has asked for one. There is room for `PLACES` clients.
///
/// The rules of `docs/spec/protocol.md` that it follows:
/// - Before it keeps anything for a client, it asks the root program to be told when that one
///   ends. If it has ended already, the client is refused with [`Error::Gone`].
/// - Every buffer consists of new Pages, so no client sees what another one has written.
/// - The Pages belong to the server, and count towards its limit.
///
/// The server has to do two things: pass its Notification to [`Clients::new`] and to its
/// [`Loop`](crate::server::Loop), and call [`forget_ended`](Self::forget_ended) after each
/// signal.
///
/// # Examples
/// A server that counts the requests of each client.
/// ```
/// use protocol::example::{Answer, Request};
/// use protocol::{Error, Name};
/// use runtime::clients::Clients;
/// use runtime::root::{Root, RootCalls};
/// use runtime::server::{Call, Context, Outcome, Server};
/// use runtime::stand_in::StandIn;
///
/// struct Counter<C: RootCalls> {
///     counts: Clients<u64, 10, C>,
/// }
///
/// impl<C: RootCalls> Server for Counter<C> {
///     type Request = Request;
///
///     fn request(
///         &mut self,
///         _: Request,
///         call: &mut Call<'_, Request>,
///     ) -> Result<Outcome<Answer>, Error> {
///         let count = self.counts.find_or_add(call.client())?;
///         *count += 1;
///         Ok(Outcome::Answer(Answer::Recall { number: *count }))
///     }
///
///     fn signal(&mut self, _: u64, _: &mut Context<'_, Request>) {
///         self.counts.forget_ended(|_, _| {});
///     }
/// }
///
/// // The server is program 7.
/// let root = StandIn::root();
/// let notification = root.notification();
/// let counts = Clients::new(Root::with_calls(root.client(7)), notification)?;
/// let server = StandIn::new(Counter { counts });
///
/// let request = Request::Recall { name: Name::new("any").unwrap() };
/// assert_eq!(server.client(12).ask(request), Ok(Answer::Recall { number: 1 }));
/// assert_eq!(server.client(12).ask(request), Ok(Answer::Recall { number: 2 }));
/// assert_eq!(server.client(13).ask(request), Ok(Answer::Recall { number: 1 }));
///
/// // Program 12 ends, and a request of it arrives late.
/// root.end(12);
/// server.signal(1);
/// assert_eq!(server.client(12).ask(request), Err(Error::Gone.into()));
/// # Ok::<(), protocol::Failure>(())
/// ```
#[derive(Debug)]
pub struct Clients<T, const PLACES: usize, C = SystemCalls> {
    /// Gives memory, and says who has ended.
    root: Root<C>,
    /// The clients. No two entries have the same number.
    places: Vec<Option<Client<T>>>,
}

/// A client for which the server keeps something.
#[derive(Debug)]
struct Client<T> {
    /// Its number.
    number: ProgramNumber,
    /// What the server keeps.
    kept: T,
    /// Its buffer, and the number with which it can map it.
    buffer: Option<(u64, Mapping)>,
}

impl<T: Default, const PLACES: usize, C: RootCalls> Clients<T, PLACES, C> {
    /// Tells the root program to signal this Notification when a client ends. A server names
    /// the same one in its [`Slots`](crate::server::Slots).
    ///
    /// To tell these signals apart from others, for example of a device, pass a copy of the
    /// capability with a badge of its own.
    ///
    /// # Errors
    /// As for [`Root::listen`].
    pub fn new(root: Root<C>, notification: SlotName) -> Result<Self, Failure> {
        root.listen(notification)?;
        Ok(Self {
            root,
            // All at once, so that no client can fail later because of this. On the stack, the table
            // of a server with 256 places would need a good part of it.
            places: (0..PLACES).map(|_| None).collect(),
        })
    }

    /// Returns what the server keeps for a client, or `None` if that is nothing.
    pub fn find(&mut self, client: ProgramNumber) -> Option<&mut T> {
        self.entry(client).map(|entry| &mut entry.kept)
    }

    /// Does the same, but for a new client it begins with `T::default()`.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::LimitReached`] if there is no place for a new client.
    /// - [`Error::Gone`] if the client has ended already.
    pub fn find_or_add(&mut self, client: ProgramNumber) -> Result<&mut T, Error> {
        self.entry_or_add(client).map(|entry| &mut entry.kept)
    }

    /// Returns what the server keeps for each client.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.places.iter().flatten().map(|entry| &entry.kept)
    }

    /// Returns every client, and what the server keeps for it.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (ProgramNumber, &mut T)> {
        let entries = self.places.iter_mut().flatten();
        entries.map(|entry| (entry.number, &mut entry.kept))
    }

    /// Forgets a client that still runs, and returns what the server has kept for it. So its
    /// place is free for another one. A server that keeps something only for a while needs this.
    ///
    /// If the client has a buffer, it stays a client, and this returns `None`: the client would
    /// not expect to lose the buffer.
    pub fn forget(&mut self, client: ProgramNumber) -> Option<T> {
        self.entry(client).filter(|entry| entry.buffer.is_none())?;
        let entry = self.remove(client)?;
        // It can have ended a moment ago. Then `next_gone` names it, and nobody knows it.
        let _ = self.root.unwatch(client);
        Some(entry.kept)
    }

    /// Returns who has created a client, or `None` for `init`.
    ///
    /// # Errors
    /// [`Error::Gone`] if the client has ended.
    pub fn creator(&self, client: ProgramNumber) -> Result<Option<ProgramNumber>, Error> {
        self.root.creator(client).map_err(|_| Error::Gone)
    }

    /// Returns whether a client may connect to a name that this server may offer. See
    /// [`Root::may_connect`]. It never changes, so keep it with the client.
    ///
    /// # Errors
    /// - [`Error::NotAllowed`] if this server may not offer the name.
    /// - [`Error::Gone`] if the client has ended.
    pub fn may_connect(&self, client: ProgramNumber, name: Name) -> Result<bool, Error> {
        self.root
            .may_connect(client, name)
            .map_err(|failure| match failure {
                Failure::Error(Error::NotAllowed) => Error::NotAllowed,
                _ => Error::Gone,
            })
    }

    /// Returns the answer to a client that asks for its [buffer](crate::client::Connection::open_buffer).
    /// The first time, it makes one with `pages` Pages. After that, it is always the same.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::LimitReached`] if there is no place for a new client.
    /// - [`Error::Gone`] if the client has ended already.
    /// - [`Error::LimitReached`] if the server can get no memory for the buffer, or shares 128
    ///   ranges already.
    pub fn open_buffer(&mut self, client: ProgramNumber, pages: Pages) -> Result<Buffer, Error> {
        let root = self.root;
        let is_new = self.entry(client).is_none();
        let entry = self.entry_or_add(client)?;
        let (number, mapping) = match entry.buffer.take() {
            Some(buffer) => buffer,
            None => match make_buffer(root, client, pages) {
                Ok(buffer) => buffer,
                Err(error) => {
                    // A client without a buffer or anything else needs no place.
                    if is_new {
                        self.remove(client);
                    }
                    return Err(error);
                }
            },
        };
        let answer = Buffer {
            number,
            pages: mapping.pages(),
        };
        entry.buffer = Some((number, mapping));
        Ok(answer)
    }

    /// Returns the buffer of a client. Copy out what you want to check, and use only the copy:
    /// the client can change the buffer at any time.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if the client has not asked for one yet, as the protocol demands.
    pub fn buffer(&mut self, client: ProgramNumber) -> Result<&Mapping, Error> {
        let buffer = self.entry(client).and_then(|entry| entry.buffer.as_ref());
        buffer.map(|(_, mapping)| mapping).ok_or(Error::NotAllowed)
    }

    /// Returns how many clients have a buffer with at least so many Pages.
    pub fn count_buffers(&self, pages: Pages) -> usize {
        let buffers = self.places.iter().flatten();
        let buffers = buffers.filter_map(|entry| entry.buffer.as_ref());
        buffers
            .filter(|(_, mapping)| mapping.pages() >= pages.get())
            .count()
    }

    /// Asks which clients have ended, frees their buffers, and passes on what the server has
    /// kept for each. Call it after each signal. If nobody has ended, nothing happens.
    ///
    /// If the value contains a [`Kept`](crate::server::Kept), answer it with
    /// [`Error::Gone`]. Nobody gets the answer, but without it, the Reply stays in use for
    /// ever.
    pub fn forget_ended(&mut self, mut ended: impl FnMut(ProgramNumber, T)) {
        while let Ok(Some(client)) = self.root.next_gone() {
            if let Some(kept) = self.forget_one(client) {
                ended(client, kept);
            }
        }
    }

    /// Does the same for one client, of which the server knows from
    /// [`Root::next_gone`] that it has ended. Returns `None` if nothing was kept for it.
    ///
    /// It is for a server that watches other programs too, for a reason of its own. Such a
    /// server calls `next_gone` itself, because each end is told only once.
    pub fn forget_one(&mut self, ended: ProgramNumber) -> Option<T> {
        let entry = self.remove(ended)?;
        if let Some((_, mapping)) = entry.buffer {
            // If this fails, the server loses the Pages, but the client has none any more.
            let _ = self.root.unmap(mapping);
        }
        Some(entry.kept)
    }

    /// Watches a program that is to become a client later, such as one that somebody has admitted.
    /// Its end then comes with [`next_gone`](Self::next_gone). Returns `false` if it does not run,
    /// or if none of the clients has created it.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if the server watches too many.
    pub fn expect(&self, program: ProgramNumber) -> Result<bool, Error> {
        match self.root.watch(program) {
            Ok(()) => Ok(true),
            Err(Failure::Error(Error::LimitReached)) => Err(Error::LimitReached),
            Err(_) => Ok(false),
        }
    }

    /// Ends what [`expect`](Self::expect) has begun, because the program is not to become a client
    /// any more. If it is one, nothing changes.
    ///
    /// A server that watches a program for a reason of its own must not pass it here.
    pub fn stop_expecting(&mut self, program: ProgramNumber) {
        if self.entry(program).is_none() {
            // It can have ended a moment ago. Then `next_gone` names it, and nobody knows it.
            let _ = self.root.unwatch(program);
        }
    }

    /// Returns the next program that has ended, also one that is no client. A server that calls
    /// this has to call [`forget_one`](Self::forget_one) too.
    pub fn next_gone(&self) -> Option<ProgramNumber> {
        self.root.next_gone().ok().flatten()
    }

    /// Returns the entry of a client.
    fn entry(&mut self, client: ProgramNumber) -> Option<&mut Client<T>> {
        let mut entries = self.places.iter_mut().flatten();
        entries.find(|entry| entry.number == client)
    }

    /// Returns the entry of a client, and makes one for a new client.
    fn entry_or_add(&mut self, client: ProgramNumber) -> Result<&mut Client<T>, Error> {
        let is_place =
            |place: &Option<Client<T>>| place.as_ref().is_some_and(|entry| entry.number == client);
        let index = match self.places.iter().position(is_place) {
            Some(index) => index,
            None => {
                let index = self.places.iter().position(Option::is_none);
                let index = index.ok_or(Error::LimitReached)?;
                // Before anything is kept. Otherwise nobody would say that it can go.
                self.root.watch(client).map_err(|failure| match failure {
                    Failure::Error(Error::LimitReached) => Error::LimitReached,
                    _ => Error::Gone,
                })?;
                index
            }
        };
        let place = self.places.get_mut(index).ok_or(Error::LimitReached)?;
        Ok(place.get_or_insert_with(|| Client {
            number: client,
            kept: T::default(),
            buffer: None,
        }))
    }

    /// Takes the entry of a client out.
    fn remove(&mut self, client: ProgramNumber) -> Option<Client<T>> {
        let mut places = self.places.iter_mut();
        let is_place = |place: &&mut Option<Client<T>>| {
            place.as_ref().is_some_and(|entry| entry.number == client)
        };
        places.find(is_place)?.take()
    }
}

/// Gets Pages and shares them with a client.
fn make_buffer(
    root: Root<impl RootCalls>,
    client: ProgramNumber,
    pages: Pages,
) -> Result<(u64, Mapping), Error> {
    let error = |failure| match failure {
        // The client cannot do anything about the RAM, but can try again later.
        Failure::Error(Error::LimitReached | Error::OutOfMemory) => Error::LimitReached,
        _ => Error::Gone,
    };
    let mapping = root.map(pages.get(), Access::ReadWrite).map_err(error)?;
    match root.share(&mapping, SharedAccess::ReadWrite, client) {
        Ok(number) => Ok((number, mapping)),
        Err(failure) => {
            let _ = root.unmap(mapping);
            Err(error(failure))
        }
    }
}
