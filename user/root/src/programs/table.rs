//! What the process server knows about each program.
//!
//! The programs that belong together are connected by lists that run through the notes. So
//! nobody has to look at all programs to find them:
//!
//! | From | Leads to |
//! |---|---|
//! | A creator | Its programs: those that are not gone yet, and those that have a result |
//! | A server | The connections of its clients |
//! | A program | Everybody who watches it |
//! | The first program of a pot | All programs of the pot |
//!
//! One more list leads to all programs that may use device memory. Only `init` can add one.
//!
//! Four short lists hold one number for each place or service: the numbers of all programs, their
//! groups, the services, and the programs that wait for a service. The last two are in the order
//! of the names, so a name is found in at most 14 steps.

use protocol::memory::{DeviceRange, Limit};
use protocol::programs::{
    Ending, Interrupt, MAX_CONNECTIONS, MAX_DEVICE_GRANTS, MAX_INTERRUPTS, MAX_NAMES, MAX_OBJECTS,
    MAX_POT, MAX_SERVICES, MAX_WATCHED, MORE_PORTS_SLOTS, Permission, Priority, SignalSet,
    StartAddress,
};
use protocol::{Error, Name, ProgramNumber};

use super::memory::Others;
use crate::chain::{Chain, Linked, Links};
use crate::machine::{PLACES, Place};
use crate::program_machine::{Connection, ShareNumber};

/// Turns a limit of the protocol into the length of a list.
const fn length(limit: u64) -> usize {
    assert!(limit <= 256, "every list is short");
    #[expect(
        clippy::as_conversions,
        reason = "the number is small, as checked above"
    )]
    let length = limit as usize;
    length
}

/// How many services a program can offer.
const SERVICES: usize = length(MAX_SERVICES);

/// With how many servers a program can be connected.
const CONNECTIONS: usize = length(MAX_CONNECTIONS);

/// How many programs a program can watch.
const WATCHED: usize = length(MAX_WATCHED);

/// How many programs a pot can have.
const POT: usize = length(MAX_POT);

/// How far a program has come in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    /// There is no program at this place.
    Free,
    /// It has memory, but does not run yet.
    New,
    /// It runs.
    Running,
    /// Its Thread is destroyed, and the rest is being taken back.
    Ending(Phase),
    /// Only its number and its result are left.
    Ended,
}

/// What comes next for a program that is ending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    /// The programs that it has created have to be stopped. It is in the first list.
    Children,
    /// Those have to be gone. It is in no list.
    Waiting,
    /// From here on, it is in the second list. Its capabilities have to be taken back.
    Capabilities,
    /// Its services, its Endpoint and its objects have to go.
    Objects,
    /// Its clients have to forget their connections.
    Clients,
    /// Its memory has to be freed.
    Memory,
    /// Those who watch it have to hear of its end.
    Watchers,
}

/// What takes the place of a program after `become`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Replacement {
    /// Where the new program is. It is hidden.
    pub(super) new: Place,
    /// Where its first instruction is.
    pub(super) start: StartAddress,
    /// What `rdi` holds at the start.
    pub(super) argument: u64,
    /// What comes next: [`Phase::Capabilities`], [`Phase::Memory`] or [`Phase::Watchers`], which
    /// is about those who watch the new one.
    pub(super) phase: Phase,
}

/// What a program waits for, whose request is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kept {
    /// The end of the program at this place, or of whichever ends first.
    Wait(Option<Place>),
    /// A service with this name.
    Connect(Name),
}

/// What the creator of a program has allowed it for one name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Allowed {
    /// The name.
    pub(super) name: Name,
    /// Whether it may connect to it.
    pub(super) connect: bool,
    /// Whether it may offer it.
    pub(super) offer: bool,
}

/// A service that a program offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Service {
    /// Its name.
    pub(super) name: Name,
    /// Whether everybody who has waited for it has an answer.
    pub(super) is_announced: bool,
}

/// One connection of a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Connected {
    /// The server, or `None` if this entry is free.
    pub(super) server: Option<Place>,
    /// Its neighbours among all connections with this server.
    links: Links,
}

/// A program that another one watches, or that has ended after that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Watched {
    /// Its number, or `None` if this entry is free.
    pub(super) number: Option<ProgramNumber>,
    /// Where it is, or `None` if it has ended and the watcher has not asked for it yet.
    pub(super) place: Option<Place>,
    /// Its neighbours. If the program still runs, this is among all who watch it. If it has
    /// ended, this is among all news of the watcher.
    links: Links,
}

impl Watched {
    /// An entry that is free.
    const FREE: Self = Self {
        number: None,
        place: None,
        links: Links::NONE,
    };
}

/// What the process server knows about one program. It takes about 8 KiB.
#[derive(Clone, Copy, Debug)]
pub struct Program {
    /// Its number.
    pub(super) number: ProgramNumber,
    /// The program that has created it, which is always there. `init` has none.
    pub(super) creator: Option<Place>,
    /// How many Pages its pot may have. This only means something for the first program there.
    pub(super) limit: Limit,
    /// The priority of its Thread.
    pub(super) priority: Priority,
    /// How far it has come.
    pub(super) state: State,
    /// How it has ended, if it has.
    pub(super) ending: Ending,
    /// Whether its creator waits for its memory. If not, it ends only because its creator
    /// does.
    pub(super) is_first: bool,

    /// Its neighbours among the programs of its creator, or among the free places.
    siblings: Links,
    /// The programs that it has created and that are not gone yet.
    pub(super) children: Chain,
    /// Those of its programs that have a result. The first one has ended first.
    pub(super) results: Chain,
    /// How many programs of both lists are not new.
    pub(super) begun: usize,
    /// While its programs are being stopped: the next one to look at.
    pub(super) next_child: Option<Place>,
    /// Its neighbours in one of the two lists of programs that are ending. One that is being
    /// replaced is in the second list too.
    queue: Links,

    /// The first program of its pot, which is often itself.
    pub(super) first: Place,
    /// If it is the first one: all programs of the pot, also itself.
    members: Chain,
    /// Its neighbours in that list.
    potmates: Links,
    /// Whether it may copy and replace itself.
    pub(super) may_copy: bool,
    /// Whether its Thread can use AVX-512.
    pub(super) avx512: bool,
    /// If it is a copy that is not complete: the next Page to copy.
    pub(super) copying: Option<u64>,
    /// What takes its place at the moment. It has no Thread then.
    pub(super) replacement: Option<Replacement>,
    /// Whether it is about to take the place of its creator, and has lost its number.
    pub(super) is_hidden: bool,
    /// Which signals it handles. Never the one that always ends a program.
    pub(super) handled: SignalSet,
    /// Which signals wait for it. If it runs, it handles all of them.
    pub(super) pending: SignalSet,

    /// What it may connect to and offer.
    pub(super) names: [Option<Allowed>; length(MAX_NAMES)],
    /// The services that it offers.
    pub(super) services: [Option<Service>; SERVICES],
    /// Its neighbours in the list of servers that still have to answer clients.
    announcing: Links,
    /// The servers to which it is connected. No two are the same.
    pub(super) servers: [Connected; CONNECTIONS],
    /// The connections of its clients.
    pub(super) clients: Chain,
    /// Whether its Endpoint exists, and with it the capabilities of its clients.
    pub(super) has_endpoint: bool,
    /// Whether it has its capability for the root program.
    pub(super) has_root: bool,
    /// Whether it has got ports.
    pub(super) has_ports: bool,
    /// How many other ranges of ports it has got. They lie in a row from the first index on.
    pub(super) more_ports: usize,
    /// The interrupts that it has got, in this order.
    pub(super) interrupts: [Option<Interrupt>; length(MAX_INTERRUPTS)],
    /// Its name for people, if it has one.
    pub(super) name: Option<Name>,
    /// The share of the processor's time that it uses: its own one, or that of its creator.
    /// It has none any more when its memory is free.
    pub(super) share: Option<ShareNumber>,
    /// Whether it may look at other programs.
    pub(super) may_inspect: bool,
    /// Whether it is untrusted. Its Thread then has its mark in the kernel already.
    pub(super) is_untrusted: bool,
    /// Whether its creator had no mark when it has begun. If that one gets it later, this program
    /// can go on without.
    #[cfg(test)]
    pub(super) has_begun_in_trust: bool,
    /// The device memory that it may use, in the order in which `init` has permitted it.
    pub(super) grants: [Option<DeviceRange>; length(MAX_DEVICE_GRANTS)],
    /// Its neighbours in the list of all programs with such a permission.
    grantees: Links,
    /// How many objects it has from `make`.
    pub(super) objects: usize,

    /// Whether the root program keeps a Notification for it.
    pub(super) listens: bool,
    /// The programs that it watches, and those of them that have ended.
    pub(super) watched: [Watched; WATCHED],
    /// Those of them that have ended. The first one has ended first.
    pub(super) news: Chain,
    /// Everybody who watches it.
    pub(super) watchers: Chain,
    /// Its request that is still without an answer.
    pub(super) kept: Option<Kept>,
}

/// The least that a program can have, for [`Program::EMPTY`].
const LEAST: Limit = Limit::new(protocol::memory::PROGRAM_PAGES).unwrap();

impl Program {
    /// A value to fill new space with: no program.
    pub const EMPTY: Self = Self {
        number: ProgramNumber::INIT,
        creator: None,
        limit: LEAST,
        priority: Priority::INIT,
        state: State::Free,
        ending: Ending::Stopped,
        is_first: false,
        siblings: Links::NONE,
        children: Chain::EMPTY,
        results: Chain::EMPTY,
        begun: 0,
        next_child: None,
        queue: Links::NONE,
        first: Place::FIRST,
        members: Chain::EMPTY,
        potmates: Links::NONE,
        may_copy: false,
        avx512: false,
        copying: None,
        replacement: None,
        is_hidden: false,
        handled: SignalSet::EMPTY,
        pending: SignalSet::EMPTY,
        names: [None; _],
        services: [None; _],
        announcing: Links::NONE,
        servers: [Connected {
            server: None,
            links: Links::NONE,
        }; _],
        clients: Chain::EMPTY,
        has_endpoint: false,
        has_root: false,
        has_ports: false,
        more_ports: 0,
        interrupts: [None; _],
        name: None,
        share: None,
        may_inspect: false,
        is_untrusted: false,
        #[cfg(test)]
        has_begun_in_trust: false,
        grants: [None; _],
        grantees: Links::NONE,
        objects: 0,
        listens: false,
        watched: [Watched::FREE; _],
        news: Chain::EMPTY,
        watchers: Chain::EMPTY,
        kept: None,
    };

    /// Returns whether it may connect to this name.
    pub(super) fn may_connect(&self, name: &Name) -> bool {
        self.number == ProgramNumber::INIT
            || self
                .names
                .iter()
                .flatten()
                .any(|allowed| allowed.connect && allowed.name == *name)
    }

    /// Returns whether it may offer this name.
    pub(super) fn may_offer(&self, name: &Name) -> bool {
        self.number == ProgramNumber::INIT
            || self.owns(name)
            || self
                .names
                .iter()
                .flatten()
                .any(|allowed| allowed.offer && allowed.name == *name)
    }

    /// Returns whether a name starts with the number of this program and `/`.
    fn owns(&self, name: &Name) -> bool {
        // `parse` also accepts `+4` and `04`, but no number of a program starts like that.
        name.as_str().split_once('/').is_some_and(|(number, _)| {
            !number.starts_with(['0', '+']) && number.parse() == Ok(self.number.get())
        })
    }

    /// Returns whether it may give this permission to a program that it has created.
    pub(super) fn may_pass_on(&self, permission: Permission, name: &Name) -> bool {
        let offer = self.may_offer(name);
        match permission {
            Permission::Connect => offer || self.may_connect(name),
            // Whoever may offer a name may also pass on connecting to it.
            Permission::Offer | Permission::ConnectAndOffer => offer,
        }
    }

    /// Adds a permission.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if the name is new and there are 16 already.
    pub(super) fn allow(&mut self, permission: Permission, name: Name) -> Result<(), Error> {
        let known = |entry: &Option<Allowed>| entry.is_some_and(|allowed| allowed.name == name);
        let index = self
            .names
            .iter()
            .position(known)
            .or_else(|| self.names.iter().position(Option::is_none))
            .ok_or(Error::LimitReached)?;
        let entry = self.names.get_mut(index).ok_or(Error::LimitReached)?;
        let allowed = entry.get_or_insert(Allowed {
            name,
            connect: false,
            offer: false,
        });
        allowed.connect |= permission != Permission::Offer;
        allowed.offer |= permission != Permission::Connect;
        Ok(())
    }

    /// Notes that it gets another range of ports, and returns the index of that one.
    ///
    /// # Errors
    /// - [`Error::NotFound`] if it has no ports from `give_ports`.
    /// - [`Error::LimitReached`] if it has 3 other ranges.
    pub(super) fn add_ports(&mut self) -> Result<usize, Error> {
        if !self.has_ports {
            return Err(Error::NotFound);
        }
        let index = self.more_ports;
        if index >= MORE_PORTS_SLOTS.len() {
            return Err(Error::LimitReached);
        }
        self.more_ports = index.saturating_add(1);
        Ok(index)
    }

    /// Notes another interrupt, and returns its index.
    ///
    /// # Errors
    /// - [`Error::AlreadyExists`] if the program has this one already.
    /// - [`Error::LimitReached`] if it has 4 others.
    pub(super) fn add_interrupt(&mut self, interrupt: Interrupt) -> Result<usize, Error> {
        if self.interrupts.contains(&Some(interrupt)) {
            return Err(Error::AlreadyExists);
        }
        let mut entries = self.interrupts.iter_mut().enumerate();
        let free = entries.find(|(_, entry)| entry.is_none());
        let (index, entry) = free.ok_or(Error::LimitReached)?;
        *entry = Some(interrupt);
        Ok(index)
    }

    /// Returns whether it has this interrupt from `init`.
    pub(super) fn has_interrupt(&self, interrupt: Interrupt) -> bool {
        self.interrupts.contains(&Some(interrupt))
    }

    /// Returns whether it offers a service with this name.
    pub(super) fn offers(&self, name: &Name) -> bool {
        let mut services = self.services.iter().flatten();
        services.any(|service| service.name == *name)
    }

    /// Returns the name of the first service for which somebody may still wait.
    pub(super) fn next_announcement(&self) -> Option<Name> {
        let mut services = self.services.iter().flatten();
        services
            .find(|service| !service.is_announced)
            .map(|service| service.name)
    }

    /// Notes that everybody who has waited for a service has an answer.
    pub(super) fn set_announced(&mut self, name: &Name) {
        let mut services = self.services.iter_mut().flatten();
        if let Some(service) = services.find(|service| service.name == *name) {
            service.is_announced = true;
        }
    }

    /// Returns whether it can get another object from `make`.
    pub(super) const fn has_room_for_object(&self) -> bool {
        self.objects < length(MAX_OBJECTS)
    }

    /// Returns whether it is connected to the server at this place.
    pub(super) fn is_connected_to(&self, server: Place) -> bool {
        let mut servers = self.servers.iter();
        servers.any(|entry| entry.server == Some(server))
    }

    /// Returns whether it has something that only one program can have, so that it can neither be
    /// copied nor replaced. Its device and its share are known elsewhere.
    pub(super) fn is_fixed(&self) -> bool {
        self.number == ProgramNumber::INIT
            || self.has_ports
            || self.interrupts.iter().any(Option::is_some)
            || self.grants.iter().any(Option::is_some)
            || self.services.iter().any(Option::is_some)
    }

    /// Returns whether it is ending, and has reached this phase.
    pub(super) fn is_in(&self, phase: Phase) -> bool {
        self.state == State::Ending(phase)
    }
}

/// The notes about all programs, as a list by [`Program::siblings`]. Its items are places,
/// like those of the next four.
struct Siblings<'t>(&'t mut [Program]);

/// The same by [`Program::queue`].
pub(super) struct Queue<'t>(&'t mut [Program]);

/// The same by [`Program::announcing`].
pub(super) struct Announcing<'t>(&'t mut [Program]);

/// The same by [`Program::grantees`].
struct Grantees<'t>(&'t mut [Program]);

/// The same by [`Program::potmates`].
struct Potmates<'t>(&'t mut [Program]);

/// The same by [`Connected::links`]. Its items are the connections of all programs, counted
/// in a row.
struct Clients<'t>(&'t mut [Program]);

/// The same by [`Watched::links`]. Its items are the entries for watched programs, counted in
/// a row.
struct Watches<'t>(&'t mut [Program]);

/// Returns the program with this number of a place.
fn at(programs: &mut [Program], place: u32) -> Option<&mut Program> {
    programs.get_mut(usize::try_from(place).ok()?)
}

/// Splits the number of an entry into the place and the index there, if each place has
/// `count` entries.
fn split(item: u32, count: usize) -> Option<(Place, usize)> {
    let item = usize::try_from(item).ok()?;
    let place = Place::new(item.checked_div(count)?)?;
    Some((place, item.checked_rem(count)?))
}

/// Undoes [`split`].
fn join(place: Place, index: usize, count: usize) -> Option<u32> {
    let before = place.index().checked_mul(count)?;
    u32::try_from(before.checked_add(index)?).ok()
}

impl Linked for Siblings<'_> {
    fn links(&mut self, item: u32) -> Option<&mut Links> {
        at(self.0, item).map(|program| &mut program.siblings)
    }
}

impl Linked for Queue<'_> {
    fn links(&mut self, item: u32) -> Option<&mut Links> {
        at(self.0, item).map(|program| &mut program.queue)
    }
}

impl Linked for Announcing<'_> {
    fn links(&mut self, item: u32) -> Option<&mut Links> {
        at(self.0, item).map(|program| &mut program.announcing)
    }
}

impl Linked for Grantees<'_> {
    fn links(&mut self, item: u32) -> Option<&mut Links> {
        at(self.0, item).map(|program| &mut program.grantees)
    }
}

impl Linked for Potmates<'_> {
    fn links(&mut self, item: u32) -> Option<&mut Links> {
        at(self.0, item).map(|program| &mut program.potmates)
    }
}

impl Linked for Clients<'_> {
    fn links(&mut self, item: u32) -> Option<&mut Links> {
        let (client, index) = split(item, CONNECTIONS)?;
        let entry = self.0.get_mut(client.index())?.servers.get_mut(index)?;
        Some(&mut entry.links)
    }
}

impl Linked for Watches<'_> {
    fn links(&mut self, item: u32) -> Option<&mut Links> {
        let (watcher, index) = split(item, WATCHED)?;
        let entry = self.0.get_mut(watcher.index())?.watched.get_mut(index)?;
        Some(&mut entry.links)
    }
}

/// A list of small numbers that is kept in some order. To add or take out one moves all
/// numbers after it, which are at most 32 KiB.
#[derive(Debug)]
struct Sorted<'a> {
    /// The numbers, and then values without a meaning.
    items: &'a mut [u16],
    /// How many numbers there are.
    length: usize,
}

impl<'a> Sorted<'a> {
    /// Starts with no number.
    fn new(items: &'a mut [u16]) -> Self {
        Self { items, length: 0 }
    }

    /// Returns all numbers.
    fn as_slice(&self) -> &[u16] {
        self.items.get(..self.length).unwrap_or_default()
    }

    /// Puts a number in front of the one with this index, or at the end. Returns `None`
    /// without doing anything if there is no space.
    fn insert(&mut self, index: usize, item: u16) -> Option<()> {
        let length = self.length.checked_add(1)?;
        self.items.get(index..length)?;
        self.items
            .copy_within(index..self.length, index.checked_add(1)?);
        *self.items.get_mut(index)? = item;
        self.length = length;
        Some(())
    }

    /// Takes out the number with this index.
    fn remove(&mut self, index: usize) {
        let after = index.saturating_add(1);
        if after <= self.length {
            self.items.copy_within(after..self.length, index);
            self.length = self.length.saturating_sub(1);
        }
    }
}

/// Returns whether two ranges of device memory have a Page in common.
fn overlap(one: DeviceRange, other: DeviceRange) -> bool {
    one.address().get() < other.end() && other.address().get() < one.end()
}

/// How many entries each part of [`Storage`] must have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sizes {
    /// For [`Storage::programs`].
    pub programs: usize,
    /// For [`Storage::numbers`].
    pub numbers: usize,
    /// For [`Storage::groups`].
    pub groups: usize,
    /// For [`Storage::services`].
    pub services: usize,
    /// For [`Storage::waiting`].
    pub waiting: usize,
}

impl Sizes {
    /// Returns the sizes for this many places. There can be from 1 to [`PLACES`], and `None`
    /// is for any other number.
    #[must_use]
    pub fn new(places: usize) -> Option<Self> {
        (1..=PLACES).contains(&places).then_some(Self {
            programs: places,
            numbers: places,
            groups: places,
            services: places.checked_mul(SERVICES)?,
            waiting: places,
        })
    }
}

/// The space in which [`Programs`](super::Programs) keeps its notes. What it holds at first
/// does not matter. [`Sizes`] says how much is needed.
///
/// # Examples
/// ```
/// use root::programs::{Program, Programs, Sizes, Storage};
///
/// let sizes = Sizes::new(128).unwrap();
/// let programs = Programs::new(Storage {
///     programs: &mut vec![Program::EMPTY; sizes.programs],
///     numbers: &mut vec![0; sizes.numbers],
///     groups: &mut vec![0; sizes.groups],
///     services: &mut vec![0; sizes.services],
///     waiting: &mut vec![0; sizes.waiting],
/// })
/// .map(|programs| programs.is_over());
/// assert_eq!(programs, Some(false));
/// ```
#[derive(Debug)]
pub struct Storage<'a> {
    /// One for each place.
    pub programs: &'a mut [Program],
    /// One for each place too.
    pub numbers: &'a mut [u64],
    /// And one more for each place.
    pub groups: &'a mut [u64],
    /// Four for each place.
    pub services: &'a mut [u16],
    /// One for each place.
    pub waiting: &'a mut [u16],
}

/// All programs.
#[derive(Debug)]
pub(super) struct Table<'a> {
    /// One for each place.
    programs: &'a mut [Program],
    /// The number of the program at each place, or 0. A search looks only at these. A hidden
    /// program has none.
    numbers: &'a mut [u64],
    /// The group of the program at each place, or 0 as for the numbers.
    groups: &'a mut [u64],
    /// The places without a program.
    free: Chain,
    /// All services by their names: the place of the server × 4 + the index there.
    services: Sorted<'a>,
    /// The places of all programs that wait for a service, by its name. Those with the same
    /// one are in the order in which they came.
    waiting: Sorted<'a>,
    /// The programs that may use device memory.
    grantees: Chain,
}

/// What the order of names is made from.
type NameKey = [u64; 3];

/// Returns for which name a program waits.
fn wanted_name(programs: &[Program], place: u16) -> Option<NameKey> {
    match programs.get(usize::from(place))?.kept? {
        Kept::Connect(name) => Some(name.words()),
        Kept::Wait(_) => None,
    }
}

/// Returns the name of a service.
fn service_name(programs: &[Program], service: u16) -> Option<NameKey> {
    let (place, index) = split(service.into(), SERVICES)?;
    let services = &programs.get(place.index())?.services;
    let service = services.get(index)?.as_ref()?;
    Some(service.name.words())
}

impl<'a> Table<'a> {
    /// Starts without programs. Returns `None` if the storage does not have the right sizes.
    pub(super) fn new(storage: Storage<'a>) -> Option<Self> {
        let Storage {
            programs,
            numbers,
            groups,
            services,
            waiting,
        } = storage;
        let found = Sizes {
            programs: programs.len(),
            numbers: numbers.len(),
            groups: groups.len(),
            services: services.len(),
            waiting: waiting.len(),
        };
        if Sizes::new(programs.len())? != found {
            return None;
        }
        numbers.fill(0);
        groups.fill(0);
        let mut free = Chain::EMPTY;
        for (index, number) in (0..programs.len()).zip(0..) {
            programs.get_mut(index)?.state = State::Free;
            free.push(&mut Siblings(programs), number);
        }
        Some(Self {
            programs,
            numbers,
            groups,
            free,
            services: Sorted::new(services),
            waiting: Sorted::new(waiting),
            grantees: Chain::EMPTY,
        })
    }

    /// Returns the program at this place.
    pub(super) fn get(&self, place: Place) -> Option<&Program> {
        let program = self.programs.get(place.index())?;
        (program.state != State::Free).then_some(program)
    }

    /// Returns the program at this place, to change it.
    pub(super) fn get_mut(&mut self, place: Place) -> Option<&mut Program> {
        let program = self.programs.get_mut(place.index())?;
        (program.state != State::Free).then_some(program)
    }

    /// Returns the program that has sent a request.
    ///
    /// # Errors
    /// [`Error::Gone`] if there is none. The caller has checked that before.
    pub(super) fn caller(&self, place: Place) -> Result<&Program, Error> {
        self.get(place).ok_or(Error::Gone)
    }

    /// Returns the program that has sent a request, to change it.
    ///
    /// # Errors
    /// As [`caller`](Self::caller).
    pub(super) fn caller_mut(&mut self, place: Place) -> Result<&mut Program, Error> {
        self.get_mut(place).ok_or(Error::Gone)
    }

    /// Returns the place that the next program gets.
    pub(super) fn free(&self) -> Option<Place> {
        Place::from_number(self.free.first()?)
    }

    /// Notes a new program at the place from [`free`](Self::free). It uses the share of its
    /// creator, which cannot change any more, because only a new program gets one. For the same
    /// reason, it is untrusted if its creator is.
    ///
    /// It begins a new pot with this limit.
    pub(super) fn add(
        &mut self,
        number: ProgramNumber,
        creator: Option<Place>,
        limit: Limit,
        priority: Priority,
    ) -> Option<()> {
        let place = self.enter(number, creator, limit, priority)?;
        self.join_pot(place, place)
    }

    /// The same as [`add`](Self::add), but the new program joins the pot of its creator.
    pub(super) fn add_here(
        &mut self,
        number: ProgramNumber,
        creator: Place,
        priority: Priority,
    ) -> Option<()> {
        let first = self.get(creator)?.first;
        let place = self.enter(number, Some(creator), LEAST, priority)?;
        self.join_pot(place, first)
    }

    /// Puts a program into the pot of the one at `first`.
    fn join_pot(&mut self, place: Place, first: Place) -> Option<()> {
        self.get_mut(place)?.first = first;
        let mut members = self.get(first)?.members;
        members.push(&mut Potmates(self.programs), place.number());
        self.get_mut(first)?.members = members;
        Some(())
    }

    /// Notes a new program that is in no pot yet, and returns its place.
    fn enter(
        &mut self,
        number: ProgramNumber,
        creator: Option<Place>,
        limit: Limit,
        priority: Priority,
    ) -> Option<Place> {
        let item = self.free.pop(&mut Siblings(self.programs))?;
        let place = Place::from_number(item)?;
        let above = creator.and_then(|creator| self.get(creator));
        let share = above.and_then(|creator| creator.share);
        let is_untrusted = above.is_some_and(|creator| creator.is_untrusted);
        let program = self.programs.get_mut(place.index())?;
        program.clone_from(&Program::EMPTY);
        program.share = share;
        program.is_untrusted = is_untrusted;
        program.number = number;
        program.creator = creator;
        program.limit = limit;
        program.priority = priority;
        program.state = State::New;
        program.has_endpoint = true;
        program.has_root = true;
        *self.numbers.get_mut(place.index())? = number.get();
        self.set_group(place, number.get());
        if let Some(creator) = creator {
            let mut children = self.get(creator)?.children;
            children.push(&mut Siblings(self.programs), item);
            self.get_mut(creator)?.children = children;
        }
        Some(place)
    }

    /// Moves a program from the list of those that are not gone yet to the results.
    pub(super) fn add_result(&mut self, place: Place) -> Option<()> {
        let creator = self.get(place)?.creator?;
        let Program {
            mut children,
            mut results,
            ..
        } = *self.get(creator)?;
        children.remove(&mut Siblings(self.programs), place.number());
        results.push(&mut Siblings(self.programs), place.number());
        let creator = self.get_mut(creator)?;
        creator.children = children;
        creator.results = results;
        self.get_mut(place)?.state = State::Ended;
        Some(())
    }

    /// Forgets a program of which nothing is left but its result, or not even that. Its place
    /// is free afterwards.
    pub(super) fn forget(&mut self, place: Place) -> Option<()> {
        let program = self.get(place)?;
        let (creator, state, first) = (program.creator, program.state, program.first);
        let mut members = self.get(first)?.members;
        members.remove(&mut Potmates(self.programs), place.number());
        self.get_mut(first)?.members = members;
        if let Some(creator) = creator {
            let Program {
                mut children,
                mut results,
                ..
            } = *self.get(creator)?;
            let list = if state == State::Ended {
                &mut results
            } else {
                &mut children
            };
            list.remove(&mut Siblings(self.programs), place.number());
            let creator = self.get_mut(creator)?;
            creator.children = children;
            creator.results = results;
        }
        self.get_mut(place)?.state = State::Free;
        *self.numbers.get_mut(place.index())? = 0;
        self.set_group(place, 0);
        self.free.push(&mut Siblings(self.programs), place.number());
        Some(())
    }

    /// Takes the number of a new program away, because it is about to replace its creator. From
    /// here on, nobody finds it.
    pub(super) fn hide(&mut self, place: Place) {
        if let Some(program) = self.get_mut(place) {
            program.is_hidden = true;
        }
        if let Some(number) = self.numbers.get_mut(place.index()) {
            *number = 0;
        }
        self.set_group(place, 0);
    }

    /// Returns the first program in the pot of this one.
    pub(super) fn first_member(&self, place: Place) -> Option<Place> {
        let first = self.get(self.get(place)?.first)?;
        Place::from_number(first.members.first()?)
    }

    /// Returns the program after this one in the list of its pot.
    pub(super) fn next_member(&self, place: Place) -> Option<Place> {
        Place::from_number(self.get(place)?.potmates.next()?)
    }

    /// Returns all programs in the pot of this one, which are at most 64.
    fn members(&self, place: Place) -> impl Iterator<Item = Place> + '_ {
        core::iter::successors(self.first_member(place), |member| self.next_member(*member))
    }

    /// Returns whether no other program can join the pot of this one.
    pub(super) fn pot_is_full(&self, place: Place) -> bool {
        self.members(place).count() >= POT
    }

    /// Returns the group of the program at this place, or 0 if it has none.
    pub(super) fn group_at(&self, place: Place) -> u64 {
        self.groups.get(place.index()).copied().unwrap_or(0)
    }

    /// Puts a program into a group. The caller has checked that all others there are in the same
    /// pot.
    pub(super) fn set_group(&mut self, place: Place, group: u64) {
        if let Some(entry) = self.groups.get_mut(place.index()) {
            *entry = group;
        }
    }

    /// Returns some program of this group. All others are in the same pot.
    pub(super) fn find_group(&self, group: u64) -> Option<Place> {
        // The group of a free place is 0.
        let group = ProgramNumber::new(group)?.get();
        Place::new(self.groups.iter().position(|found| *found == group)?)
    }

    /// Returns whether another program in the pot of this one is in this group.
    pub(super) fn has_other_in_group(&self, place: Place, group: u64) -> bool {
        let mut members = self.members(place);
        members.any(|member| member != place && self.group_at(member) == group)
    }

    /// Returns the program after this one in the list of its creator.
    pub(super) fn next_sibling(&self, place: Place) -> Option<Place> {
        Place::from_number(self.get(place)?.siblings.next()?)
    }

    /// Returns the notes as a list of programs that are ending.
    pub(super) fn queue(&mut self) -> Queue<'_> {
        Queue(self.programs)
    }

    /// Returns the notes as a list of servers that still have to answer clients.
    pub(super) fn announcing(&mut self) -> Announcing<'_> {
        Announcing(self.programs)
    }

    /// Returns where the program with this number is, in any state.
    pub(super) fn find(&self, number: u64) -> Option<Place> {
        // The number of a free place is 0.
        let number = ProgramNumber::new(number)?.get();
        Place::new(self.numbers.iter().position(|found| *found == number)?)
    }

    /// Returns whether the program with this number is being taken apart at the moment.
    pub(super) fn is_ending(&self, number: u64) -> bool {
        let program = self.find(number).and_then(|place| self.get(place));
        program.is_some_and(|program| matches!(program.state, State::Ending(_)))
    }

    /// Returns where the program with the lowest number above this one is, in any state.
    pub(super) fn next_after(&self, number: u64) -> Option<Place> {
        // The number of a free place is 0, so it is never above.
        let numbers = self.numbers.iter().enumerate();
        let above = numbers.filter(|(_, found)| **found > number);
        let (index, _) = above.min_by_key(|(_, found)| **found)?;
        Place::new(index)
    }

    /// Returns how many programs there are, in all states, and how many there can be.
    pub(super) fn counts(&self) -> (usize, usize) {
        let used = self.numbers.iter().filter(|number| **number != 0);
        (used.count(), self.numbers.len())
    }

    /// Returns where the program with this number is, if it runs.
    pub(super) fn running(&self, number: u64) -> Option<Place> {
        let place = self.find(number)?;
        (self.get(place)?.state == State::Running).then_some(place)
    }

    /// Returns the program with this number, in any state, if `caller` has created it.
    ///
    /// # Errors
    /// [`Error::NotFound`] otherwise.
    pub(super) fn child(&self, caller: Place, number: u64) -> Result<Place, Error> {
        self.find(number)
            .filter(|place| self.get(*place).and_then(|program| program.creator) == Some(caller))
            .ok_or(Error::NotFound)
    }

    /// The same as [`child`](Self::child), for a program that has not begun.
    ///
    /// # Errors
    /// - [`Error::NotFound`] if `caller` has not created it.
    /// - [`Error::NotAllowed`] if it is not new any more, or a copy that is not complete.
    pub(super) fn new_child(&self, caller: Place, number: u64) -> Result<Place, Error> {
        let place = self.child(caller, number)?;
        match self.get(place) {
            Some(program) if program.state == State::New && program.copying.is_none() => Ok(place),
            _ => Err(Error::NotAllowed),
        }
    }

    /// Checks that the caller is `init`.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if it is not.
    pub(super) fn needs_init(&self, caller: Place) -> Result<(), Error> {
        if self.caller(caller)?.number == ProgramNumber::INIT {
            Ok(())
        } else {
            Err(Error::NotAllowed)
        }
    }

    /// Returns where a service is in the list, or where it would be.
    ///
    /// # Errors
    /// The second one, if there is no such service.
    fn find_service(&self, name: &Name) -> Result<usize, usize> {
        let services = self.services.as_slice();
        services.binary_search_by_key(&Some(name.words()), |service| {
            service_name(self.programs, *service)
        })
    }

    /// Returns which program offers this service.
    pub(super) fn server(&self, name: &Name) -> Option<Place> {
        let index = self.find_service(name).ok()?;
        let service = self.services.as_slice().get(index)?;
        split((*service).into(), SERVICES).map(|(place, _)| place)
    }

    /// Notes a new service, and returns its index in the list of the server.
    ///
    /// # Errors
    /// - [`Error::AlreadyExists`] if somebody offers it already.
    /// - [`Error::LimitReached`] if the server offers 4 services.
    pub(super) fn add_service(&mut self, server: Place, name: Name) -> Result<usize, Error> {
        let Err(position) = self.find_service(&name) else {
            return Err(Error::AlreadyExists);
        };
        let services = &mut self.caller_mut(server)?.services;
        let index = services.iter().position(Option::is_none);
        let index = index.ok_or(Error::LimitReached)?;
        *services.get_mut(index).ok_or(Error::LimitReached)? = Some(Service {
            name,
            is_announced: false,
        });
        let item = join(server, index, SERVICES).and_then(|item| u16::try_from(item).ok());
        let item = item.ok_or(Error::LimitReached)?;
        // There is space for 4 of every program.
        let added = self.services.insert(position, item);
        added.map(|()| index).ok_or(Error::LimitReached)
    }

    /// Ends all services of a program.
    pub(super) fn remove_services(&mut self, server: Place) {
        for index in 0..SERVICES {
            let service = self.get(server).and_then(|own| *own.services.get(index)?);
            if let Some(service) = service {
                if let Ok(position) = self.find_service(&service.name) {
                    self.services.remove(position);
                }
                let own = self.get_mut(server);
                if let Some(entry) = own.and_then(|own| own.services.get_mut(index)) {
                    *entry = None;
                }
            }
        }
    }

    /// Notes for what the kept request of a program waits. It has no older one.
    ///
    /// # Errors
    /// [`Error::Gone`] if there is no such program.
    pub(super) fn keep(&mut self, place: Place, kept: Kept) -> Result<(), Error> {
        if let Kept::Connect(name) = kept {
            let wanted = Some(name.words());
            let waiting = self.waiting.as_slice();
            let position =
                waiting.partition_point(|other| wanted_name(self.programs, *other) <= wanted);
            let item = u16::try_from(place.number()).map_err(|_| Error::Gone)?;
            // There is space for one of every program.
            self.waiting.insert(position, item).ok_or(Error::Gone)?;
        }
        self.caller_mut(place)?.kept = Some(kept);
        Ok(())
    }

    /// Returns where those that wait for this name start in the list.
    fn first_position(&self, name: &Name) -> usize {
        let wanted = Some(name.words());
        let waiting = self.waiting.as_slice();
        waiting.partition_point(|other| wanted_name(self.programs, *other) < wanted)
    }

    /// Returns the program that has waited longest for this service.
    pub(super) fn first_waiting(&self, name: &Name) -> Option<Place> {
        let first = *self.waiting.as_slice().get(self.first_position(name))?;
        let is_right = wanted_name(self.programs, first) == Some(name.words());
        Place::from_number(first.into()).filter(|_| is_right)
    }

    /// Forgets the kept request of a program. Returns whether there was one.
    pub(super) fn drop_kept(&mut self, place: Place) -> bool {
        let Some(kept) = self.get(place).and_then(|program| program.kept) else {
            return false;
        };
        if let Kept::Connect(name) = kept {
            let first = self.first_position(&name);
            let mut waiting = self.waiting.as_slice().iter().skip(first);
            let offset = waiting.position(|other| u32::from(*other) == place.number());
            if let Some(offset) = offset {
                self.waiting.remove(first.saturating_add(offset));
            }
        }
        if let Some(program) = self.get_mut(place) {
            program.kept = None;
        }
        true
    }

    /// Permits a program to use device memory. This looks at each program that may already use
    /// some.
    ///
    /// # Errors
    /// - [`Error::AlreadyExists`] if a program may use a part of it already.
    /// - [`Error::LimitReached`] if this one has 8 ranges.
    pub(super) fn add_grant(&mut self, place: Place, range: DeviceRange) -> Result<(), Error> {
        let mut next = self.grantees.first().and_then(Place::from_number);
        while let Some(program) = next.and_then(|place| self.get(place)) {
            let mut grants = program.grants.iter().flatten();
            if grants.any(|grant| overlap(*grant, range)) {
                return Err(Error::AlreadyExists);
            }
            next = program.grantees.next().and_then(Place::from_number);
        }
        let grants = &mut self.caller_mut(place)?.grants;
        let index = grants.iter().position(Option::is_none);
        let index = index.ok_or(Error::LimitReached)?;
        *grants.get_mut(index).ok_or(Error::LimitReached)? = Some(range);
        if index == 0 {
            self.grantees
                .push(&mut Grantees(self.programs), place.number());
        }
        Ok(())
    }

    /// Ends what [`add_grant`](Self::add_grant) has permitted a program. None of that memory is
    /// mapped any more.
    pub(super) fn remove_grants(&mut self, place: Place) {
        let Some(program) = self.get_mut(place) else {
            return;
        };
        let grants = core::mem::take(&mut program.grants);
        if grants.iter().any(Option::is_some) {
            self.grantees
                .remove(&mut Grantees(self.programs), place.number());
        }
    }

    /// Notes that a client is connected to a server, in an entry of its list that is free.
    pub(super) fn add_connection(&mut self, connection: Connection, server: Place) -> Option<()> {
        let Connection { client, index } = connection;
        let item = join(client, index, CONNECTIONS)?;
        self.get_mut(client)?.servers.get_mut(index)?.server = Some(server);
        let mut clients = self.get(server)?.clients;
        clients.push(&mut Clients(self.programs), item);
        self.get_mut(server)?.clients = clients;
        Some(())
    }

    /// Forgets a connection of a client. Returns the server, if there was one.
    pub(super) fn remove_connection(&mut self, connection: Connection) -> Option<Place> {
        let Connection { client, index } = connection;
        let item = join(client, index, CONNECTIONS)?;
        let entry = self.get_mut(client)?.servers.get_mut(index)?;
        let server = entry.server.take()?;
        let mut clients = self.get(server)?.clients;
        clients.remove(&mut Clients(self.programs), item);
        self.get_mut(server)?.clients = clients;
        Some(server)
    }

    /// Returns the first connection of the clients of a server.
    pub(super) fn first_client(&self, server: Place) -> Option<Connection> {
        let (client, index) = split(self.get(server)?.clients.first()?, CONNECTIONS)?;
        Some(Connection { client, index })
    }

    /// Returns where a program is that the caller may watch: one that it [finds](Others::find), or
    /// one that a client of the caller has created, also if that is still new.
    pub(super) fn find_to_watch(&self, caller: Place, number: u64) -> Option<Place> {
        let known = Others::find(self, caller, number);
        known.or_else(|| {
            let place = self.find(number)?;
            let program = self.get(place)?;
            let is_there = matches!(program.state, State::New | State::Running);
            let creator = self.get(program.creator?)?;
            (is_there && creator.is_connected_to(caller)).then_some(place)
        })
    }

    /// Notes that a program watches another one.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if it watches 256, with those that have ended.
    pub(super) fn add_watch(&mut self, watcher: Place, place: Place) -> Result<(), Error> {
        let number = self.caller(place)?.number;
        let watched = &mut self.caller_mut(watcher)?.watched;
        if watched.iter().any(|entry| entry.number == Some(number)) {
            return Ok(());
        }
        let index = watched.iter().position(|entry| entry.number.is_none());
        let index = index.ok_or(Error::LimitReached)?;
        let item = join(watcher, index, WATCHED).ok_or(Error::LimitReached)?;
        *watched.get_mut(index).ok_or(Error::LimitReached)? = Watched {
            number: Some(number),
            place: Some(place),
            links: Links::NONE,
        };
        let mut watchers = self.caller(place)?.watchers;
        watchers.push(&mut Watches(self.programs), item);
        self.caller_mut(place)?.watchers = watchers;
        Ok(())
    }

    /// Returns which entry of a program is about the program with this number.
    pub(super) fn watch_of(&self, watcher: Place, number: u64) -> Option<usize> {
        let number = ProgramNumber::new(number)?;
        let mut watched = self.get(watcher)?.watched.iter();
        watched.position(|entry| entry.number == Some(number))
    }

    /// Frees an entry of a program for a watched one, whether that one has ended or not.
    pub(super) fn remove_watch(&mut self, watcher: Place, index: usize) -> Option<ProgramNumber> {
        let item = join(watcher, index, WATCHED)?;
        let entry = *self.get(watcher)?.watched.get(index)?;
        let number = entry.number?;
        // It is in the list of the program, or among the news of the watcher.
        let owner = entry.place.unwrap_or(watcher);
        let Program {
            mut watchers,
            mut news,
            ..
        } = *self.get(owner)?;
        let list = match entry.place {
            Some(_) => &mut watchers,
            None => &mut news,
        };
        list.remove(&mut Watches(self.programs), item);
        let owner = self.get_mut(owner)?;
        owner.watchers = watchers;
        owner.news = news;
        *self.get_mut(watcher)?.watched.get_mut(index)? = Watched::FREE;
        Some(number)
    }

    /// Frees the entry about the first program that a program has watched and that has ended,
    /// and returns the number.
    pub(super) fn next_news(&mut self, watcher: Place) -> Option<ProgramNumber> {
        let (_, index) = split(self.get(watcher)?.news.first()?, WATCHED)?;
        self.remove_watch(watcher, index)
    }

    /// Takes the first program out of the list of those that watch this one, and notes the
    /// end for it. Returns that program.
    pub(super) fn tell_first(&mut self, place: Place) -> Option<Place> {
        let mut watchers = self.get(place)?.watchers;
        let item = watchers.pop(&mut Watches(self.programs))?;
        self.get_mut(place)?.watchers = watchers;
        let (watcher, index) = split(item, WATCHED)?;
        let mut news = self.get(watcher)?.news;
        news.push(&mut Watches(self.programs), item);
        let program = self.get_mut(watcher)?;
        program.news = news;
        program.watched.get_mut(index)?.place = None;
        Some(watcher)
    }
}

#[cfg(test)]
impl Table<'_> {
    /// Returns all programs with their places.
    pub(super) fn iter(&self) -> impl Iterator<Item = (Place, &Program)> {
        let places = (0..self.programs.len()).filter_map(Place::new);
        places.filter_map(|place| Some((place, self.get(place)?)))
    }

    /// Returns the links of a program in one of the two lists of those that are ending.
    pub(super) fn queue_links(&self, item: u32) -> Option<Links> {
        Some(self.get(Place::from_number(item)?)?.queue)
    }

    /// Returns the links of a program in the list of servers that answer clients.
    pub(super) fn announcing_links(&self, item: u32) -> Option<Links> {
        Some(self.get(Place::from_number(item)?)?.announcing)
    }

    /// Checks that each program is in the list of its pot, and that nobody is in a group with a
    /// program of another pot.
    fn check_pots(&self) {
        use std::collections::BTreeMap;

        let links = |item: u32| Some(self.programs.get(usize::try_from(item).ok()?)?.potmates);
        let (mut count, mut groups) = (0, BTreeMap::new());
        for (first, program) in self.iter() {
            let members = program.members.items(links);
            assert!(members.len() <= POT, "too many programs in the pot");
            assert_eq!(program.first == first, !members.is_empty(), "{first:?}");
            count += members.len();
            for member in members.into_iter().filter_map(Place::from_number) {
                assert_eq!(self.get(member).unwrap().first, first, "{member:?}");
                let group = self.group_at(member);
                if group != 0 {
                    let pot = *groups.entry(group).or_insert(first);
                    assert_eq!(pot, first, "group {group} is in two pots");
                }
            }
        }
        assert_eq!(count, self.iter().count(), "somebody is in no pot");
    }

    /// Checks that all lists hold exactly what they should.
    pub(super) fn check(&self) {
        use std::collections::BTreeSet;
        use std::vec::Vec;

        let siblings = |item: u32| Some(self.programs.get(usize::try_from(item).ok()?)?.siblings);
        let places = |chain: Chain| -> Vec<Place> {
            let items = chain.items(siblings).into_iter();
            items
                .map(|item| Place::from_number(item).unwrap())
                .collect()
        };
        for place in places(self.free) {
            assert!(self.get(place).is_none(), "{place:?} is not free");
        }
        let used = self.iter().count();
        assert_eq!(places(self.free).len() + used, self.programs.len());
        for (index, number) in self.numbers.iter().enumerate() {
            let program = self.get(Place::new(index).unwrap());
            let shown = program.filter(|program| !program.is_hidden);
            assert_eq!(*number, shown.map_or(0, |program| program.number.get()));
            let group = self.groups[index];
            assert_eq!(group != 0, shown.is_some(), "the group at {index}");
        }
        self.check_pots();
        let numbers: BTreeSet<u64> = self.iter().map(|(_, p)| p.number.get()).collect();
        assert_eq!(numbers.len(), used, "a number is used twice");

        let (mut own_programs, mut connections, mut watches) = (0, 0, 0);
        for (place, program) in self.iter() {
            let (children, results) = (places(program.children), places(program.results));
            for (list, are_results) in [(&children, false), (&results, true)] {
                for child in list {
                    let child = self.get(*child).unwrap();
                    assert_eq!(child.creator, Some(place));
                    assert_eq!(child.state == State::Ended, are_results);
                }
            }
            own_programs += children.len() + results.len();
            if program.state == State::Running {
                let has_begun = |child: &&Place| self.get(**child).unwrap().state != State::New;
                let begun = children.iter().filter(has_begun).count() + results.len();
                assert_eq!(
                    program.begun, begun,
                    "programs of {place:?} that have begun"
                );
            }

            for item in program.clients.items(|item| {
                let (client, index) = split(item, CONNECTIONS)?;
                Some(self.get(client)?.servers.get(index)?.links)
            }) {
                let (client, index) = split(item, CONNECTIONS).unwrap();
                assert_eq!(self.get(client).unwrap().servers[index].server, Some(place));
                connections += 1;
            }
            for (chain, are_news) in [(program.watchers, false), (program.news, true)] {
                for item in chain.items(|item| {
                    let (watcher, index) = split(item, WATCHED)?;
                    Some(self.get(watcher)?.watched.get(index)?.links)
                }) {
                    let (watcher, index) = split(item, WATCHED).unwrap();
                    let entry = self.get(watcher).unwrap().watched[index];
                    if are_news {
                        assert_eq!((watcher, entry.place), (place, None));
                        let number = entry.number.unwrap().get();
                        assert_eq!(self.running(number), None, "{number} still runs");
                    } else {
                        assert_eq!(entry.place, Some(place));
                        assert_eq!(entry.number, Some(program.number));
                    }
                    watches += 1;
                }
            }
        }
        let creators = self.iter().filter(|(_, program)| program.creator.is_some());
        assert_eq!(own_programs, creators.count());
        let all = self.iter().flat_map(|(_, program)| program.servers);
        assert_eq!(
            connections,
            all.filter(|entry| entry.server.is_some()).count()
        );
        let all = self.iter().flat_map(|(_, program)| program.watched);
        assert_eq!(watches, all.filter(|entry| entry.number.is_some()).count());

        let links = |item: u32| Some(self.programs.get(usize::try_from(item).ok()?)?.grantees);
        let items = self.grantees.items(links).into_iter();
        let grantees: BTreeSet<Place> = items.filter_map(Place::from_number).collect();
        let mut grants = Vec::new();
        for (place, program) in self.iter() {
            let own = program.grants.iter().flatten();
            assert_eq!(own.clone().count() > 0, grantees.contains(&place));
            let may_have = match program.state {
                State::Free | State::Ended | State::Ending(Phase::Watchers) => false,
                State::New | State::Running | State::Ending(_) => true,
            };
            for grant in own {
                assert!(may_have, "{place:?} is gone, but may use {grant:?}");
                assert!(
                    !grants.iter().any(|other| overlap(*other, *grant)),
                    "two programs may use a part of {grant:?}"
                );
                grants.push(*grant);
            }
        }

        let names = self.services.as_slice().iter();
        let names: Vec<_> = names
            .map(|item| service_name(self.programs, *item))
            .collect();
        assert!(names.iter().all(Option::is_some), "a service that is gone");
        assert!(names.is_sorted_by(|a, b| a < b), "services out of order");
        let all = self.iter().flat_map(|(_, program)| program.services);
        assert_eq!(names.len(), all.flatten().count());

        let names = self.waiting.as_slice().iter();
        let names: Vec<_> = names
            .map(|item| wanted_name(self.programs, *item))
            .collect();
        assert!(
            names.iter().all(Option::is_some),
            "somebody who does not wait"
        );
        assert!(names.is_sorted(), "waiting programs out of order");
        let wants = |program: &Program| matches!(program.kept, Some(Kept::Connect(_)));
        let waiting = self.iter().filter(|(_, program)| wants(program));
        assert_eq!(names.len(), waiting.count());
    }
}

impl Others for Table<'_> {
    fn find(&self, caller: Place, program: u64) -> Option<Place> {
        let place = self.running(program)?;
        let (own, other) = (self.get(caller)?, self.get(place)?);
        let is_server = own.is_connected_to(place);
        let is_client = other.is_connected_to(caller);
        let is_child = other.creator == Some(caller);
        (is_server || is_client || is_child).then_some(place)
    }

    fn may_use(&self, caller: Place, range: DeviceRange) -> bool {
        let grants = self.get(caller).map(|program| program.grants);
        let mut grants = grants.iter().flatten().flatten();
        grants.any(|grant| grant.address() <= range.address() && range.end() <= grant.end())
    }
}
