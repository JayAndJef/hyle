//! A kernel and a memory server on paper. Both panic if they are asked for something that
//! the real ones would refuse.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::vec::Vec;

use protocol::memory::{Access, Answer, Limit, PROGRAM_PAGES, Request, VERSION};
use protocol::programs::{ObjectKind, PortRange, StartAddress};
use protocol::{Error, ProgramNumber};

use crate::machine::{Borrowed, Chunk, Contents, Frame, Machine, Parts, Place};
use crate::memory::Memory;
use crate::program_machine::{CannotSignal, Capability, Connection, NewThread, ProgramMachine};
use crate::programs::memory::{Fill, MemoryServer, ObjectFrames, Others, Outcome};

/// One action, for tests about their order. Programs are named by their places.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    DestroyThread(usize),
    TakeRoot(usize),
    TakePorts(usize),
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

/// What is made in a frame that belongs to the process server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Block {
    Thread(usize),
    Objects(usize),
}

/// The kernel on paper. Every list is by place.
#[derive(Debug, Default)]
pub(super) struct Fake {
    pub(super) avx512: bool,
    /// What the real memory server has made. With the one on paper, there is nothing.
    pub(super) ram: Option<crate::fake::Fake>,
    /// The frames of all Threads and objects.
    pub(super) blocks: BTreeMap<Frame, Block>,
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
    /// The ports of each program that has some.
    pub(super) ports: BTreeMap<usize, PortRange>,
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

    /// Notes what is made in a frame. It is free until then.
    fn make(&mut self, frame: Frame, block: Block) {
        assert_eq!(self.blocks.insert(frame, block), None);
        if let Some(ram) = &mut self.ram {
            ram.make_other(frame);
        }
    }

    /// Returns what the real memory server uses.
    fn ram(&mut self) -> &mut crate::fake::Fake {
        self.ram.as_mut().expect("the real memory server")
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
        self.make(frame, Block::Thread(place));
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

    fn give_ports(&mut self, place: Place, ports: PortRange) {
        let thread = self.threads[&place.index()];
        assert_eq!(thread.started, None, "slot 2 belongs to the program now");
        assert_eq!(self.ports.insert(place.index(), ports), None);
    }

    fn take_ports(&mut self, place: Place) {
        self.note(Event::TakePorts(place.index()));
        assert!(self.ports.remove(&place.index()).is_some());
    }

    fn start(&mut self, place: Place, start: StartAddress, stack: u64, argument: u64) {
        let thread = self.threads.get_mut(&place.index()).unwrap();
        assert_eq!(thread.started, None);
        thread.started = Some((start.get(), stack, argument));
    }

    fn make_endpoint(&mut self, frame: Frame, place: Place) {
        let place = place.index();
        self.make(frame, Block::Objects(place));
        let number = self.threads[&place].new.number.get();
        assert_eq!(self.endpoints.insert(place, number), None);
    }

    fn make_object(&mut self, frame: Frame, place: Place, index: usize, kind: ObjectKind) {
        let place = place.index();
        assert_eq!(self.blocks.get(&frame), Some(&Block::Objects(place)));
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
}

impl Machine for Fake {
    fn clear(&mut self, block: Frame) {
        match self.blocks.remove(&block) {
            Some(Block::Thread(place)) => {
                self.note(Event::DestroyThread(place));
                assert!(self.threads.remove(&place).is_some());
            }
            Some(Block::Objects(place)) => {
                self.note(Event::DestroyObjects(place));
                let number = self.endpoints.remove(&place).unwrap();
                self.objects.retain(|(owner, _), _| *owner != place);
                self.connections.retain(|_, (server, _)| *server != place);
                let owned = self.owners.iter().filter(|(_, owner)| **owner == number);
                self.revoked
                    .extend(owned.map(|(notification, _)| *notification));
            }
            None => {}
        }
        if let Some(ram) = &mut self.ram {
            ram.clear(block);
        }
    }

    fn split(&mut self, chunk: Chunk, parts: Parts) {
        self.ram().split(chunk, parts);
    }

    fn join(&mut self, chunk: Chunk) {
        self.ram().join(chunk);
    }

    fn make_page(&mut self, frame: Frame, contents: Contents) {
        self.ram().make_page(frame, contents);
    }

    fn make_kept_table(&mut self, block: Frame, place: Place) {
        self.ram().make_kept_table(block, place);
    }

    fn make_cap_table(&mut self, chunk: Chunk, place: Place) {
        self.ram().make_cap_table(chunk, place);
    }

    fn make_address_space(&mut self, block: Frame, place: Place) {
        self.ram().make_address_space(block, place);
    }

    fn map_table(&mut self, block: Frame, place: Place, address: u64) {
        self.ram().map_table(block, place, address);
    }

    fn map_page(&mut self, page: Frame, place: Place, address: u64, access: Access) {
        self.ram().map_page(page, place, address, access);
    }

    fn make_borrowed(&mut self, frame: Frame, place: Place, range: u8, number: u8) {
        self.ram().make_borrowed(frame, place, range, number);
    }

    fn map_borrowed(&mut self, page: Frame, to: Borrowed, address: u64, access: Access) {
        self.ram().map_borrowed(page, to, address, access);
    }
}

/// What the tests need to know about a memory server.
pub(super) trait Checked: MemoryServer {
    /// Checks its notes, and that it has a program at exactly these places.
    fn check(&self, machine: &Fake, places: &BTreeSet<usize>);
}

impl Checked for FakeMemory {
    fn check(&self, _: &Fake, places: &BTreeSet<usize>) {
        assert!(self.limits.keys().eq(places));
    }
}

impl Checked for Memory<'_> {
    fn check(&self, machine: &Fake, places: &BTreeSet<usize>) {
        // This also checks that nothing is left at an empty place.
        self.check(machine.ram.as_ref().unwrap());
        let has_frames = |place: &usize| self.object_frames(Place::new(*place).unwrap()).is_some();
        let found: BTreeSet<usize> = (0..self.places()).filter(has_frames).collect();
        assert_eq!(found, *places);
    }
}

/// The memory server on paper. Each program needs 80 Pages, and nothing else needs any.
#[derive(Debug, Default)]
pub(super) struct FakeMemory {
    pub(super) free: u64,
    /// How many more steps the end of the memory of each program takes. Without an entry, it
    /// is one.
    pub(super) steps: BTreeMap<usize, u32>,
    /// How many Pages count for a program because of those that it has created, by place.
    pub(super) given: BTreeMap<usize, u64>,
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

    fn create(
        &mut self,
        _: &mut impl Machine,
        place: Place,
        limit: Limit,
        creator: Option<Place>,
    ) -> Result<(), Error> {
        if let Some(creator) = creator {
            let given = self.given[&creator.index()] + limit.get();
            if PROGRAM_PAGES + given > self.limits[&creator.index()].get() {
                return Err(Error::LimitReached);
            }
        }
        let free = self.free.checked_sub(PROGRAM_PAGES);
        self.free = free.ok_or(Error::OutOfMemory)?;
        assert_eq!(self.limits.insert(place.index(), limit), None);
        assert_eq!(self.given.insert(place.index(), 0), None);
        if let Some(creator) = creator {
            *self.given.get_mut(&creator.index()).unwrap() += limit.get();
        }
        Ok(())
    }

    fn count_less(&mut self, creator: Place, pages: u64) {
        let given = self.given.get_mut(&creator.index()).unwrap();
        *given = given.checked_sub(pages).expect("it has not given so much");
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
                used: PROGRAM_PAGES + self.given[&place.index()],
                limit,
                given: self.given[&place.index()],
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

    fn end(&mut self, _: &mut impl Machine, place: Place) -> bool {
        if let Some(steps) = self.steps.get_mut(&place.index()) {
            *steps -= 1;
            if *steps == 0 {
                self.steps.remove(&place.index());
            }
            return false;
        }
        let event = Event::FreeMemory(place.index());
        self.events.borrow_mut().push(event);
        assert!(self.limits.remove(&place.index()).is_some());
        assert_eq!(self.given.remove(&place.index()), Some(0));
        self.archives.remove(&place.index());
        self.free += PROGRAM_PAGES;
        true
    }
}
