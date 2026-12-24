//! A kernel and a memory server on paper. Both panic if they are asked for something that
//! the real ones would refuse.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::string::String;
use std::vec::Vec;

use protocol::memory::{Access, Answer, Limit, PROGRAM_PAGES, Request, VERSION};
use protocol::programs::{ObjectKind, StartAddress};
use protocol::{Error, ProgramNumber};

use crate::machine::{Borrowed, Chunk, Contents, Frame, Machine, Parts, Place};
use crate::program_machine::{CannotSignal, Capability, Connection, NewThread, ProgramMachine};
use crate::programs::memory::{Fill, MemoryServer, ObjectFrames, Others, Outcome};

/// One action, for tests about their order. Programs are named by their places.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    DestroyThread(usize),
    TakeRoot(usize),
    Disconnect(usize),
    DropNotification(usize),
    DestroyObjects(usize),
    FreeMemory(usize),
    Signal(usize),
    Answer(u64),
}

/// The events of all fakes, in one list.
pub(super) type Events = Rc<RefCell<Vec<Event>>>;

/// A capability that comes with a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Arrived {
    /// For a Notification with this number, with the Write right.
    Notification(u64),
    /// For anything that cannot be signalled.
    Useless,
}

/// What a program gets with an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Given {
    /// The Read side of its own Endpoint.
    Endpoint { of: u64 },
    /// An object of its own.
    Object { of: u64, index: usize, kind: u64 },
    /// The Write side of the Endpoint of a server.
    Connection { server: u64, badge: u64 },
}

/// The Thread of a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Thread {
    pub(super) new: NewThread,
    /// `rip`, `rsp` and `rdi` after it has started.
    pub(super) started: Option<(u64, u64, u64)>,
}

/// The kernel on paper. Every list is by place.
#[derive(Debug, Default)]
pub(super) struct Fake {
    pub(super) avx512: bool,
    pub(super) threads: BTreeMap<usize, Thread>,
    pub(super) roots: BTreeMap<usize, u64>,
    /// Which program has the Endpoint at this place.
    pub(super) endpoints: BTreeMap<usize, u64>,
    pub(super) objects: BTreeMap<(usize, usize), ObjectKind>,
    /// From the client and the index to the place of the server and the badge.
    pub(super) connections: BTreeMap<(usize, usize), (usize, u64)>,
    /// The Notifications that are kept.
    pub(super) kept: BTreeMap<usize, u64>,
    /// To which program each Notification belongs.
    pub(super) owners: BTreeMap<u64, u64>,
    /// The Notifications that nobody can signal any more.
    pub(super) revoked: BTreeSet<u64>,
    /// What is in the slot for a capability that arrives.
    pub(super) arrived: Option<Arrived>,
    /// Which Notifications were signalled.
    pub(super) signals: Vec<u64>,
    pub(super) printed: String,
    pub(super) events: Events,
}

/// The frames of a program: 3 for each place, of which the first one is never used.
fn frames(place: usize) -> ObjectFrames {
    let first = u32::try_from(3 * place).unwrap();
    ObjectFrames {
        thread: Frame(first + 1),
        objects: Frame(first + 2),
    }
}

impl Fake {
    fn note(&self, event: Event) {
        self.events.borrow_mut().push(event);
    }

    fn can_signal(&self, notification: u64) -> bool {
        !self.revoked.contains(&notification)
    }

    /// Says what a program gets with this capability, which must exist.
    pub(super) fn describe(&self, capability: Capability) -> Given {
        match capability {
            Capability::Endpoint(place) => Given::Endpoint {
                of: self.endpoints[&place.index()],
            },
            Capability::Object { place, index } => Given::Object {
                of: self.endpoints[&place.index()],
                index,
                kind: self.objects[&(place.index(), index)].number(),
            },
            Capability::Connection(Connection { client, index }) => {
                let (server, badge) = self.connections[&(client.index(), index)];
                Given::Connection {
                    server: self.endpoints[&server],
                    badge,
                }
            }
        }
    }
}

impl ProgramMachine for Fake {
    fn has_avx512(&self) -> bool {
        self.avx512
    }

    fn make_thread(&mut self, frame: Frame, place: Place, thread: NewThread) {
        let place = place.index();
        assert_eq!(frame, frames(place).thread);
        assert!(!thread.avx512 || self.avx512);
        let thread = Thread {
            new: thread,
            started: None,
        };
        assert_eq!(self.threads.insert(place, thread), None);
    }

    fn give_root(&mut self, place: Place, number: ProgramNumber) {
        assert_eq!(self.roots.insert(place.index(), number.get()), None);
    }

    fn take_root(&mut self, place: Place) {
        self.note(Event::TakeRoot(place.index()));
        assert!(self.roots.remove(&place.index()).is_some());
    }

    fn start(&mut self, place: Place, start: StartAddress, stack: u64, argument: u64) {
        let thread = self.threads.get_mut(&place.index()).unwrap();
        assert_eq!(thread.started, None);
        thread.started = Some((start.get(), stack, argument));
    }

    fn make_endpoint(&mut self, frame: Frame, place: Place) {
        let place = place.index();
        assert_eq!(frame, frames(place).objects);
        let number = self.threads[&place].new.number.get();
        assert_eq!(self.endpoints.insert(place, number), None);
    }

    fn make_object(&mut self, frame: Frame, place: Place, index: usize, kind: ObjectKind) {
        let place = place.index();
        assert_eq!(frame, frames(place).objects);
        assert!(self.endpoints.contains_key(&place), "the Endpoint is first");
        assert!(index < 32);
        assert_eq!(self.objects.insert((place, index), kind), None);
    }

    fn connect(&mut self, connection: Connection, server: Place, number: ProgramNumber) {
        let Connection { client, index } = connection;
        assert!(index < 32);
        assert!(self.endpoints.contains_key(&server.index()));
        let entry = (server.index(), number.get());
        let older = self.connections.insert((client.index(), index), entry);
        assert_eq!(older, None);
    }

    fn disconnect(&mut self, Connection { client, index }: Connection) {
        self.note(Event::Disconnect(client.index()));
        let older = self.connections.remove(&(client.index(), index));
        assert!(older.is_some());
    }

    fn keep_arrived(&mut self, place: Place) -> Result<(), CannotSignal> {
        match self.arrived.expect("a capability has arrived") {
            Arrived::Notification(number) if self.can_signal(number) => {
                self.arrived = None;
                self.signals.push(number);
                self.note(Event::Signal(place.index()));
                self.kept.insert(place.index(), number);
                Ok(())
            }
            _ => Err(CannotSignal),
        }
    }

    fn signal(&mut self, place: Place) -> Result<(), CannotSignal> {
        let number = self.kept[&place.index()];
        if self.can_signal(number) {
            self.signals.push(number);
            self.note(Event::Signal(place.index()));
            Ok(())
        } else {
            self.kept.remove(&place.index());
            Err(CannotSignal)
        }
    }

    fn drop_notification(&mut self, place: Place) {
        self.note(Event::DropNotification(place.index()));
        assert!(self.kept.remove(&place.index()).is_some());
    }

    fn discard_arrived(&mut self) {
        assert!(self.arrived.take().is_some());
    }

    fn print(&mut self, text: &str) {
        self.printed.push_str(text);
    }
}

impl Machine for Fake {
    fn clear(&mut self, block: Frame) {
        let place = usize::try_from(block.0 / 3).unwrap();
        if block == frames(place).thread {
            self.note(Event::DestroyThread(place));
            assert!(self.threads.remove(&place).is_some());
        } else {
            assert_eq!(block, frames(place).objects);
            self.note(Event::DestroyObjects(place));
            let number = self.endpoints.remove(&place).unwrap();
            self.objects.retain(|(owner, _), _| *owner != place);
            self.connections.retain(|_, (server, _)| *server != place);
            let owned = self.owners.iter().filter(|(_, owner)| **owner == number);
            self.revoked
                .extend(owned.map(|(notification, _)| *notification));
        }
    }

    // The memory server on paper needs none of these.
    fn split(&mut self, _: Chunk, _: Parts) {}
    fn join(&mut self, _: Chunk) {}
    fn make_page(&mut self, _: Frame, _: Contents) {}
    fn make_cap_table(&mut self, _: Chunk, _: Place) {}
    fn make_address_space(&mut self, _: Frame, _: Place) {}
    fn map_table(&mut self, _: Frame, _: Place, _: u64) {}
    fn map_page(&mut self, _: Frame, _: Place, _: u64, _: Access) {}
    fn make_borrowed(&mut self, _: Frame, _: Place, _: u8, _: u8) {}
    fn map_borrowed(&mut self, _: Frame, _: Borrowed, _: u64, _: Access) {}
    fn unmap_borrowed(&mut self, _: Borrowed) {}
}

/// The memory server on paper. Each program needs 80 Pages, and nothing else needs any.
#[derive(Debug, Default)]
pub(super) struct FakeMemory {
    pub(super) free: u64,
    /// The limit of each program, by place.
    pub(super) limits: BTreeMap<usize, Limit>,
    /// How many Pages of archive each program has, by place.
    pub(super) archives: BTreeMap<usize, u32>,
    /// What was copied, with the places of the target and the source.
    pub(super) fills: Vec<(usize, usize, Fill)>,
    pub(super) faults: Vec<(usize, u64, Access)>,
    pub(super) events: Events,
}

/// Addresses below this are forbidden for every program.
pub(super) const FORBIDDEN: u64 = 0x1000;

/// Filling from this address fails.
pub(super) const NO_SOURCE: u64 = 0;

/// Adding an archive of this many Pages fails.
pub(super) const HUGE_ARCHIVE: u32 = 1_000_000;

impl MemoryServer for FakeMemory {
    fn free_pages(&self) -> u64 {
        self.free
    }

    fn create(&mut self, _: &mut impl Machine, place: Place, limit: Limit) -> Result<(), Error> {
        self.free = self
            .free
            .checked_sub(PROGRAM_PAGES)
            .ok_or(Error::OutOfMemory)?;
        assert_eq!(self.limits.insert(place.index(), limit), None);
        Ok(())
    }

    fn add_archive(&mut self, _: &mut impl Machine, place: Place, pages: u32) -> Result<(), Error> {
        assert!(self.limits.contains_key(&place.index()));
        if pages >= HUGE_ARCHIVE {
            return Err(Error::LimitReached);
        }
        assert_eq!(self.archives.insert(place.index(), pages), None);
        Ok(())
    }

    fn object_frames(&self, place: Place) -> Option<ObjectFrames> {
        let place = place.index();
        self.limits.contains_key(&place).then(|| frames(place))
    }

    fn fill(
        &mut self,
        _: &mut impl Machine,
        target: Place,
        source: Place,
        fill: Fill,
    ) -> Result<(), Error> {
        let (target, source) = (target.index(), source.index());
        assert!(self.limits.contains_key(&target) && self.limits.contains_key(&source));
        if fill.source.get() == NO_SOURCE {
            return Err(Error::NotFound);
        }
        self.fills.push((target, source, fill));
        Ok(())
    }

    /// The number of a share is the place of the other program.
    fn request(
        &mut self,
        _: &mut impl Machine,
        place: Place,
        request: Request,
        others: &impl Others,
    ) -> Result<Answer, Error> {
        let limit = self.limits[&place.index()];
        match request {
            Request::Describe => Ok(Answer::Describe { version: VERSION }),
            Request::Usage => Ok(Answer::Usage {
                used: PROGRAM_PAGES,
                limit,
            }),
            Request::Share { program, .. } => {
                let other = others.find(place, program).ok_or(Error::NotFound)?;
                let share = u64::try_from(other.index()).unwrap();
                Ok(Answer::Share { share })
            }
            _ => Err(Error::LimitReached),
        }
    }

    fn fault(
        &mut self,
        _: &mut impl Machine,
        place: Place,
        address: u64,
        access: Access,
    ) -> Outcome {
        assert!(self.limits.contains_key(&place.index()));
        self.faults.push((place.index(), address, access));
        if address < FORBIDDEN {
            Outcome::Crashed
        } else {
            Outcome::Continue
        }
    }

    fn end(&mut self, _: &mut impl Machine, place: Place) {
        let event = Event::FreeMemory(place.index());
        self.events.borrow_mut().push(event);
        assert!(self.limits.remove(&place.index()).is_some());
        self.archives.remove(&place.index());
        self.free += PROGRAM_PAGES;
    }
}
