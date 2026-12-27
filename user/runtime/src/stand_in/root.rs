//! The root program on paper, to test servers and clients that ask it for something.
//!
//! It is a [`Server`] in a [`StandIn`], and gives real memory. A client of that stand-in is
//! what [`Root::with_calls`](crate::root::Root::with_calls) needs. So a server under test has
//! two stand-ins: its own, and this one, of which it is a client itself.
//!
//! It follows the pages `docs/spec/memory-server.md`, `docs/spec/process-server.md` and
//! `docs/spec/copies.md`, but leaves out what a test of a server does not need:
//! - Every program with a number runs until it ends, also without `create`. It has the limit
//!   [`LIMIT`], may connect to and offer everything, look at all others, and use all memory of
//!   devices. Its creator is `init`, unless [`RootStandIn::set_creator`] says otherwise. It has
//!   the permission `copies` and a pot and a group of its own.
//!   [`RootStandIn::forbid_copies`] and [`RootStandIn::fix`] change that. As on the page, `init`
//!   and every program that has offered a service or got something from `init` are fixed.
//! - [`RootStandIn::allow_only`] limits to which names such a program may connect, and which
//!   ones it may offer. For a program that `create` has made, only `may_connect` looks at what
//!   `allow` has given it.
//! - Every program counts as a client of every other one. So nobody is a stranger.
//! - PageTables and shared ranges do not count towards the limit, also not towards the 256
//!   Pages of one `copy`. There is no limit for the number of ranges, programs, services and
//!   connections, only for the programs of one pot.
//! - Priorities and AVX-512 are not looked at.
//! - `copy` leaves out memory of devices and RAM for them.
//! - `become` happens at once, and not in steps. It takes back no capability, connection or
//!   object from `make`. The caller of [`Root::become_program`](crate::root::Root::become_program)
//!   goes on as the same program, and gets [`Error::Gone`] instead of no answer.
//! - A program that is New cannot be watched.
//! - It never reports a fault. Memory can still be used after `unmap` and after the end of a
//!   share.
//! - Services exist, but nobody can send a request to their Endpoints. A
//!   [`Network`](super::Network) can.
//! - The memory of a device is ordinary memory, full of zeros at first.
//! - Every program that nobody has created may have RAM for a device, and ask for the message of
//!   any interrupt. An imitation of a device finds this RAM with [`RootStandIn::device_pages`].
//! - Nothing limits devices, unless [`RootStandIn::limit_devices`] says otherwise. It never needs
//!   more RAM for that.
//! - The processor offers protection from untrusted programs, unless
//!   [`RootStandIn::lack_protection`] says otherwise.
//! - Nobody runs, so nobody uses any of the processor's time. [`RootStandIn::run`] says that
//!   somebody has.
//! - A program ends at once with all that it has created, and not in steps.
//!
//! # Examples
//! ```
//! use protocol::memory::Access;
//! use runtime::root::Root;
//! use runtime::stand_in::StandIn;
//!
//! let stand_in = StandIn::root();
//! let root = Root::with_calls(stand_in.client(12));
//! let memory = root.map(300, Access::ReadWrite)?;
//! assert_eq!(memory.write(1_000_000, b"Hyle!"), Ok(()));
//! assert_eq!(root.usage()?.used, 80 + 300);
//! // 300 Pages take two requests.
//! assert_eq!(stand_in.server().requests().len(), 3);
//! # Ok::<(), protocol::Failure>(())
//! ```

use std::boxed::Box;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ptr::NonNull;
use std::thread_local;
use std::vec;
use std::vec::Vec;

use abi::SlotName;
use protocol::memory::{
    self, Access, Address, CHOICE_START, DeviceAddress, DeviceRange, Limit,
    MAX_DEVICE_PAGES_RANGES, PAGE_SIZE, PROGRAM_PAGES, Pages, Place, Range, SharedAccess,
};
use protocol::programs::{
    self, Amount, ClockRate, DEVICE_COST, Ending, INIT_TIME, INTERRUPT_SLOTS, Interrupt,
    KERNEL_TEXT_PIECE, MAX_DEVICE_GRANTS, MAX_DEVICE_PROGRAMS, MAX_GIVEN_SHARES, MAX_GIVEN_TIME,
    MAX_WATCHED, MORE_PORTS_SLOTS, ObjectKind, Overview, PciArea, Permission, PortRange, PowerOff,
    ProgramNote, ProgramState, Screen, SignalSet, StartAddress, TimeNote,
};
use protocol::{Argument, Error, Name, ProgramNumber, pci};

use super::{Client, StandIn};
use crate::either::Either;
use crate::root::RootCalls;
use crate::server::{Call, Kept, Outcome, Server};

mod copies;

/// Both protocols of the root program.
pub type Request = Either<memory::Request, programs::Request>;

/// The answers of both protocols.
pub type Answer = Either<memory::Answer, programs::Answer>;

/// The limit of every program that nobody has created.
pub const LIMIT: u64 = 3000;

/// How many Pages of RAM there seem to be.
const RAM: u64 = 100_000;

/// The first number for programs that `create` makes. Tests use lower ones as they like.
const FIRST_CREATED: u64 = 1000;

/// The size of a Page in bytes.
const PAGE: usize = 4096;

/// How many Pages of a program lie in one [`Area`]. It is more than [`LIMIT`], so that every
/// range which begins at the start of an area fits.
const AREA_PAGES: u64 = 4096;

/// How many bytes one area asks for: more than 32 MiB, although it uses only the first 16.
///
/// Linux supplies RAM only for what a test uses. But if a test has ever freed a large block, glibc
/// takes blocks of up to 32 MiB out of memory that was in use, and fills all of it with zeros.
/// Hundreds of areas then need gigabytes.
const RESERVED: usize = 33 << 20;

/// The first of the slots with objects that programs can get.
const OBJECTS: u32 = 1000;

/// How many Notifications there are, and as many other objects.
const OBJECT_COUNT: u32 = 200;

/// Where the last Pages for `fill` seem to be.
const SOURCE: u64 = 0x1000;

/// Where a device writes to interrupt.
const MESSAGES: u64 = 0xfee0_0000;

/// The address of the first RAM for a device, as the device sees it.
const FOR_DEVICES: u64 = 0x1000_0000;

/// Memory for the addresses of a program from one multiple of 16 MiB to the next. It exists
/// until the test ends, so that every pointer stays valid.
type Area = &'static [Cell<u8>];

thread_local! {
    /// The areas from [`RootStandIn::give_memory_back`].
    static USED: RefCell<Vec<Area>> = const { RefCell::new(Vec::new()) };
}

/// A Page that a program has.
#[derive(Clone, Copy, Debug)]
struct Page {
    /// What the program may do with it.
    access: Access,
    /// If another program shares it, the number of the share.
    share: Option<u64>,
    /// If it belongs to a device, its physical address.
    device: Option<u64>,
    /// If it is RAM for a device, the number of the range.
    lent: Option<u64>,
}

impl Page {
    /// An ordinary Page.
    const fn new(access: Access) -> Self {
        Self {
            access,
            share: None,
            device: None,
            lent: None,
        }
    }
}

/// A program.
#[derive(Debug)]
struct Program {
    /// How it has ended. `None` as long as it is new or runs.
    ending: Option<Ending>,
    /// How many programs had ended before it, if it has ended.
    ended_after: u64,
    /// Whether it runs, and is not new.
    has_begun: bool,
    /// Who has created it, until that one knows how it has ended.
    creator: Option<ProgramNumber>,
    /// Who has created it, also later.
    parent: ProgramNumber,
    /// Its name for people.
    name: Option<Name>,
    /// Whether it may look at others.
    inspects: bool,
    /// Whether it is untrusted.
    is_untrusted: bool,
    /// Which memory of devices it may use. `None` for all.
    devices: Option<Vec<DeviceRange>>,
    /// Whether it may have RAM for a device.
    has_device: bool,
    /// Where its device is, if `init` has given it one.
    device: Option<pci::Place>,
    /// All of this RAM that it has ever got, until `init` says that the device is off.
    lent: Vec<Lent>,
    /// How many Pages it may have.
    limit: u64,
    /// Its Pages, by their numbers.
    pages: BTreeMap<u64, Page>,
    /// What `fill` has copied, by the numbers of the Pages.
    contents: BTreeMap<u64, Vec<u8>>,
    /// What it may use.
    names: Vec<(Name, Permission)>,
    /// Whether it may connect to and offer nothing else.
    is_limited: bool,
    /// Its I/O ports.
    ports: Option<PortRange>,
    /// Its other ranges of ports, in the order of their slots.
    more_ports: Vec<PortRange>,
    /// Its interrupts, in the order of their slots.
    interrupts: Vec<Interrupt>,
    /// Its own share of the processor's time.
    time: Option<Amount>,
    /// How long the programs with this share have run.
    nanoseconds: u64,
    /// The programs of which it wants to hear.
    watched: BTreeSet<ProgramNumber>,
    /// Those that have ended and that it has not asked for.
    gone: VecDeque<ProgramNumber>,
    /// Whether it has a Notification for that, in the slot [`listener`].
    listens: bool,
    /// The first program of its pot, which is often itself.
    pot: ProgramNumber,
    /// Its group.
    group: ProgramNumber,
    /// Whether it may copy and replace itself.
    copies: bool,
    /// Whether it has offered a service, or a test has said that it cannot be copied.
    is_fixed: bool,
    /// Whether nobody has said which names it may use, so that it may use all.
    is_free: bool,
    /// If it is a copy that is not complete, the address from the last answer.
    copy_next: Option<u64>,
    /// Which signals it handles.
    handled: SignalSet,
    /// Which signals wait for it.
    waiting: SignalSet,
    /// Where it has begun last, and with which argument.
    start: Option<(StartAddress, u64)>,
}

impl Program {
    /// Has nothing yet, and a pot and a group of its own.
    const fn new(number: ProgramNumber, creator: Option<ProgramNumber>, limit: u64) -> Self {
        Self {
            pot: number,
            group: number,
            copies: creator.is_none(),
            is_fixed: false,
            is_free: creator.is_none(),
            copy_next: None,
            handled: SignalSet::EMPTY,
            waiting: SignalSet::EMPTY,
            start: None,
            ending: None,
            ended_after: 0,
            has_begun: creator.is_none(),
            creator,
            parent: match creator {
                Some(creator) => creator,
                None => ProgramNumber::INIT,
            },
            name: None,
            inspects: creator.is_none(),
            is_untrusted: false,
            devices: if creator.is_none() {
                None
            } else {
                Some(Vec::new())
            },
            has_device: creator.is_none(),
            device: None,
            lent: Vec::new(),
            limit,
            pages: BTreeMap::new(),
            contents: BTreeMap::new(),
            names: Vec::new(),
            is_limited: false,
            ports: None,
            more_ports: Vec::new(),
            interrupts: Vec::new(),
            time: None,
            nanoseconds: 0,
            watched: BTreeSet::new(),
            gone: VecDeque::new(),
            listens: false,
        }
    }

    /// Returns how many Pages count, without those for programs that it has created.
    fn own(&self) -> u64 {
        let mut own = 0;
        for page in self.pages.values() {
            own += u64::from(page.share.is_none() && page.device.is_none());
        }
        if self.device.is_some() {
            own += DEVICE_COST;
        }
        PROGRAM_PAGES.saturating_add(own)
    }

    /// Returns how many Pages count for its creator.
    const fn cost(&self) -> u64 {
        if self.ending.is_some() {
            PROGRAM_PAGES
        } else {
            self.limit
        }
    }

    /// Checks that `range` is free and that so many Pages more are within the limit of the pot.
    /// `others` is what counts for the pot besides [`own`](Self::own).
    fn check(&self, range: Range, added: u64, others: u64, limit: u64) -> Result<(), Error> {
        if numbers(range).any(|page| self.pages.contains_key(&page)) {
            Err(Error::AlreadyExists)
        } else if self.own().saturating_add(others).saturating_add(added) > limit {
            Err(Error::LimitReached)
        } else {
            Ok(())
        }
    }

    /// Returns whether this memory of a device lies in one range that the program may use.
    fn may_use(&self, device: DeviceAddress, pages: Pages) -> bool {
        let Some(wanted) = DeviceRange::new(device, pages.get()) else {
            return false;
        };
        self.devices.as_ref().is_none_or(|ranges| {
            let holds = |range: &DeviceRange| {
                range.address() <= wanted.address() && wanted.end() <= range.end()
            };
            ranges.iter().any(holds)
        })
    }

    /// Returns whether `allow` has given it a name, to connect to it or to offer it.
    fn has_name(&self, name: Name, offers: bool) -> bool {
        self.names.iter().any(|(own, permission)| {
            *own == name
                && match permission {
                    Permission::Connect => !offers,
                    Permission::Offer => offers,
                    Permission::ConnectAndOffer => true,
                }
        })
    }

    /// Returns the lowest free range.
    fn choose(&self, pages: Pages) -> Result<Range, Error> {
        let mut start = CHOICE_START;
        loop {
            let range = Address::new(start).and_then(|start| Range::new(start, pages));
            let range = range.ok_or(Error::OutOfMemory)?;
            let used = |page: &u64| self.pages.contains_key(page);
            match numbers(range).rfind(used) {
                None => return Ok(range),
                Some(page) => start = page.saturating_add(1).saturating_mul(PAGE_SIZE),
            }
        }
    }
}

/// Returns whether a program may do this without a permission: `init` may do everything, and
/// everybody may offer names that begin with the own number.
fn owns(program: ProgramNumber, name: Name, offers: bool) -> bool {
    let begins = |(number, _): (&str, &str)| *number == std::format!("{}", program.get());
    program == ProgramNumber::INIT || offers && name.as_str().split_once('/').is_some_and(begins)
}

/// RAM that a device can use.
#[derive(Clone, Copy, Debug)]
struct Lent {
    /// Where it starts for the device.
    device: u64,
    /// The memory.
    bytes: &'static [Cell<u8>],
}

/// A range that one program allows another one to map.
#[derive(Clone, Copy, Debug)]
struct Share {
    /// Whose Pages they are.
    owner: ProgramNumber,
    /// Which ones.
    range: Range,
    /// What the other program may do with them.
    access: SharedAccess,
    /// The other program.
    to: ProgramNumber,
}

/// A request that waits.
#[derive(Debug)]
enum Waiting {
    /// `wait`, for a certain program or for any.
    End(ProgramNumber, Option<u64>, Kept),
    /// `connect_later`.
    Service(ProgramNumber, Name, Kept),
}

impl Waiting {
    /// Returns who waits.
    const fn client(&self) -> ProgramNumber {
        match self {
            Self::End(client, ..) | Self::Service(client, ..) => *client,
        }
    }
}

/// The root program on paper, which [`StandIn::root`] starts. See the [module](self).
#[derive(Debug, Default)]
pub struct RootStandIn {
    /// Every program that has asked for something or has been created.
    programs: BTreeMap<ProgramNumber, Program>,
    /// Their memory, by the number of the program and of the area.
    areas: BTreeMap<(ProgramNumber, u64), Area>,
    /// The shares that exist.
    shares: BTreeMap<u64, Share>,
    /// How many shares there have been.
    share_count: u64,
    /// How many programs have been created.
    created: u64,
    /// How many programs have ended.
    ended: u64,
    /// The services, and who offers them.
    services: Vec<(Name, ProgramNumber)>,
    /// The requests that wait.
    waiting: Vec<Waiting>,
    /// How many Notifications and other objects are given out.
    given: [u32; 2],
    /// A copy of what the last `fill` names.
    source: Vec<u8>,
    /// All requests so far.
    requests: Vec<(ProgramNumber, Request)>,
    /// What [`Root::screen`](crate::root::Root::screen) returns.
    screen: Option<Screen>,
    /// What [`Root::pci_area`](crate::root::Root::pci_area) returns.
    pci: Option<PciArea>,
    /// What [`Root::power_off`](crate::root::Root::power_off) returns.
    power_off: Option<PowerOff>,
    /// What [`Root::boot_disk`](crate::root::Root::boot_disk) returns.
    boot_disk: [u64; 2],
    /// What [`Root::kernel_text`](crate::root::Root::kernel_text) returns.
    kernel_text: Vec<u8>,
    /// How many Pages have been given out for devices.
    lent: u64,
    /// Whether devices reach only the RAM of their drivers.
    limits_devices: bool,
    /// Whether the processor offers no protection from untrusted programs.
    lacks_protection: bool,
    /// How many requests are still carried out before one is refused, and with which error. If
    /// there is a program, only its requests count.
    refusal: Option<(Option<ProgramNumber>, usize, Error)>,
    /// The name of a program that ends as soon as it begins, and its code.
    ends_at_begin: Option<(Name, u64)>,
}

impl RootStandIn {
    /// Returns every request so far, with the program that has sent it.
    #[must_use]
    pub fn requests(&self) -> &[(ProgramNumber, Request)] {
        &self.requests
    }

    /// Carries out `count` more requests, and refuses the next one with `error`. Those after
    /// it are carried out again.
    pub const fn refuse_after(&mut self, count: usize, error: Error) {
        self.refusal = Some((None, count, error));
    }

    /// Does the same, but only the requests of this program count.
    pub const fn refuse_program_after(
        &mut self,
        program: ProgramNumber,
        count: usize,
        error: Error,
    ) {
        self.refusal = Some((Some(program), count, error));
    }

    /// Lets the next program with this name end with `code` as soon as it begins, before its creator
    /// can do anything else.
    pub const fn end_at_begin(&mut self, name: Name, code: u64) {
        self.ends_at_begin = Some((name, code));
    }

    /// Sets what `init` hears about the screen. At first, there is none.
    pub const fn set_screen(&mut self, screen: Option<Screen>) {
        self.screen = screen;
    }

    /// Sets what `init` hears about the settings of the PCI devices. At first, there are none.
    pub const fn set_pci_area(&mut self, area: Option<PciArea>) {
        self.pci = area;
    }

    /// Sets what `init` hears about switching the computer off. At first, it is not known.
    pub const fn set_power_off(&mut self, power_off: Option<PowerOff>) {
        self.power_off = power_off;
    }

    /// Sets the number of the disk from which Hyle has started. At first, nobody knows it.
    pub const fn set_boot_disk(&mut self, id: [u64; 2]) {
        self.boot_disk = id;
    }

    /// Sets what the kernel has written at the start. At first, that is nothing.
    pub fn set_kernel_text(&mut self, text: impl Into<Vec<u8>>) {
        self.kernel_text = text.into();
    }

    /// Sets whether the computer limits what devices can reach. At first, it does not. This has
    /// to come before the first RAM for a device.
    pub const fn limit_devices(&mut self, limits: bool) {
        self.limits_devices = limits;
    }

    /// Pretends that the processor offers no protection from untrusted programs. From now on, no
    /// program can be marked.
    pub const fn lack_protection(&mut self) {
        self.lacks_protection = true;
    }

    /// Returns whether a program is untrusted.
    #[must_use]
    pub fn is_untrusted(&self, program: ProgramNumber) -> bool {
        let program = self.programs.get(&program);
        program.is_some_and(|program| program.is_untrusted)
    }

    /// Returns the RAM that a device finds at an address of its own, up to the end of the range.
    /// If devices are limited, it is there until `unmap` or the end of the program. Otherwise it
    /// is there until `init` says that the device is off. `None` if the device may not use this
    /// address.
    #[must_use]
    pub fn device_pages(&self, device: u64) -> Option<&'static [Cell<u8>]> {
        let mut lent = self.programs.values().flat_map(|program| &program.lent);
        lent.find_map(|lent| {
            let place = usize::try_from(device.checked_sub(lent.device)?).ok()?;
            lent.bytes.get(place..).filter(|bytes| !bytes.is_empty())
        })
    }

    /// Gives the memory of all programs to the next stand-in of this Thread that needs some. A test
    /// with thousands of stand-ins otherwise needs gigabytes. Nobody may use the memory of these
    /// programs any more.
    pub fn give_memory_back(&mut self) {
        let areas = std::mem::take(&mut self.areas);
        USED.with_borrow_mut(|used| used.extend(areas.into_values()));
    }

    /// Returns whether a program may have RAM for a device.
    #[must_use]
    pub fn has_device(&self, program: ProgramNumber) -> bool {
        let program = self.programs.get(&program);
        program.is_some_and(|program| program.has_device)
    }

    /// Makes `creator` the creator of a program that nobody has created, for servers that ask
    /// for it. The program does not end with its creator.
    pub fn set_creator(&mut self, program: ProgramNumber, creator: ProgramNumber) {
        if let Ok(program) = self.running(program) {
            program.parent = creator;
        }
    }

    /// Limits a program that nobody has created to these names, as if its creator had allowed
    /// it nothing else. It must happen before the program connects to anything.
    pub fn allow_only(&mut self, program: ProgramNumber, names: &[(Name, Permission)]) {
        if let Ok(program) = self.running(program) {
            program.names = names.to_vec();
            program.is_limited = true;
        }
    }

    /// Sets how many Pages a program can have that nobody has created. At first, that is
    /// [`LIMIT`].
    pub fn set_limit(&mut self, program: ProgramNumber, limit: Limit) {
        if let Ok(program) = self.running(program) {
            program.limit = limit.get();
        }
    }

    /// Returns which memory of devices a program has been given.
    #[must_use]
    pub fn devices(&self, program: ProgramNumber) -> &[DeviceRange] {
        let devices = self.programs.get(&program);
        devices.map_or(&[], |program| program.devices.as_deref().unwrap_or(&[]))
    }

    /// Returns which share of the processor's time a program has got.
    #[must_use]
    pub fn time(&self, program: ProgramNumber) -> Option<Amount> {
        self.programs.get(&program)?.time
    }

    /// Pretends that a program has run for so long. This counts for whoever has its share.
    pub fn run(&mut self, program: ProgramNumber, nanoseconds: u64) {
        let owner = self.time_owner(program);
        if let Ok(owner) = self.running(owner) {
            owner.nanoseconds = owner.nanoseconds.saturating_add(nanoseconds);
        }
    }

    /// Returns whose share a program uses: its own one, or that of the next one above it.
    fn time_owner(&self, mut program: ProgramNumber) -> ProgramNumber {
        while program != ProgramNumber::INIT {
            let Some(own) = self.programs.get(&program) else {
                return ProgramNumber::INIT;
            };
            if own.time.is_some() {
                return program;
            }
            program = own.parent;
        }
        program
    }

    /// Returns how many programs exist that somebody has created, in any state.
    #[must_use]
    pub fn created(&self) -> usize {
        let mut count = 0;
        for program in self.programs.values() {
            count += usize::from(program.creator.is_some());
        }
        count
    }

    /// Returns the Page at `address` that [`fill`](crate::root::Root::fill) or
    /// [`copy`](crate::root::Root::copy) has copied into a program, and what the program may do
    /// with it. What the program has written since is not in it.
    #[must_use]
    pub fn page(&self, program: ProgramNumber, address: u64) -> Option<(&[u8], Access)> {
        let program = self.programs.get(&program)?;
        let number = address / PAGE_SIZE;
        let contents = program.contents.get(&number)?;
        Some((contents, program.pages.get(&number)?.access))
    }

    /// Returns what a program has been allowed.
    #[must_use]
    pub fn names(&self, program: ProgramNumber) -> &[(Name, Permission)] {
        let program = self.programs.get(&program);
        program.map_or(&[], |program| &program.names)
    }

    /// Returns the ports that a program has been given.
    #[must_use]
    pub fn ports(&self, program: ProgramNumber) -> Option<PortRange> {
        self.programs.get(&program)?.ports
    }

    /// Returns the other ranges of ports that a program has been given. The first one is in the
    /// first of [`MORE_PORTS_SLOTS`], and so on.
    #[must_use]
    pub fn more_ports(&self, program: ProgramNumber) -> &[PortRange] {
        let program = self.programs.get(&program);
        program.map_or(&[], |program| &program.more_ports)
    }

    /// Returns the interrupts that a program has been given. The first one is in the first of
    /// [`INTERRUPT_SLOTS`], and so on.
    #[must_use]
    pub fn interrupts(&self, program: ProgramNumber) -> &[Interrupt] {
        let program = self.programs.get(&program);
        program.map_or(&[], |program| &program.interrupts)
    }

    /// Returns the programs that this one watches, also those that have ended and that it has
    /// not asked for yet.
    #[must_use]
    pub fn watched(&self, program: ProgramNumber) -> Vec<ProgramNumber> {
        let program = self.programs.get(&program);
        program.map_or(Vec::new(), |program| {
            program
                .gone
                .iter()
                .chain(&program.watched)
                .copied()
                .collect()
        })
    }

    /// Returns how many Pages count for the programs that this one has started with `create`.
    fn given(&self, creator: ProgramNumber) -> u64 {
        let programs = self.programs.iter();
        let created = programs.filter(|(number, program)| {
            program.creator == Some(creator) && program.pot == **number
        });
        created.fold(0, |sum, (_, program)| sum.saturating_add(program.cost()))
    }

    /// Returns a program that runs, and lets it exist if it has never been seen.
    fn running(&mut self, number: ProgramNumber) -> Result<&mut Program, Error> {
        let program = self.programs.entry(number);
        let program = program.or_insert_with(|| Program::new(number, None, LIMIT));
        if program.ending.is_none() && program.has_begun {
            Ok(program)
        } else {
            Err(Error::NotFound)
        }
    }

    /// Checks that a program may connect to a name, or offer it.
    fn check_name(&mut self, client: ProgramNumber, name: Name, offers: bool) -> Result<(), Error> {
        let program = self.running(client)?;
        if program.is_limited && !program.has_name(name, offers) && !owns(client, name, offers) {
            Err(Error::NotAllowed)
        } else {
            Ok(())
        }
    }

    /// Carries out `may_connect`.
    fn may_connect(
        &mut self,
        client: ProgramNumber,
        program: u64,
        name: Name,
    ) -> Result<bool, Error> {
        let mut may = |number: ProgramNumber, offers| {
            let program = self.running(number)?;
            // Nobody has given these anything, so they may do everything.
            let is_free = program.is_free && !program.is_limited;
            Ok(is_free || program.has_name(name, offers) || owns(number, name, offers))
        };
        if !may(client, true)? {
            return Err(Error::NotAllowed);
        }
        may(ProgramNumber::new(program).ok_or(Error::NotFound)?, false)
    }

    /// Returns a program that `client` has created.
    fn created_by(&mut self, client: ProgramNumber, number: u64) -> Result<&mut Program, Error> {
        ProgramNumber::new(number)
            .and_then(|number| self.programs.get_mut(&number))
            .filter(|program| program.creator == Some(client))
            .ok_or(Error::NotFound)
    }

    /// Returns a program that `client` has created, that has not begun, and that is no copy
    /// which is not complete.
    fn new_one(&mut self, client: ProgramNumber, number: u64) -> Result<&mut Program, Error> {
        let program = self.created_by(client, number)?;
        if program.has_begun || program.ending.is_some() || program.copy_next.is_some() {
            Err(Error::NotAllowed)
        } else {
            Ok(program)
        }
    }

    /// Returns the memory of a program from `address` to the end of its area.
    ///
    /// # Panics
    /// Never, because every address lies in an area.
    fn area(&mut self, program: ProgramNumber, address: u64) -> Area {
        let size = AREA_PAGES * PAGE_SIZE;
        let place = usize::try_from(address % size).unwrap_or(0);
        let index = address / size;
        let is_new = !self.areas.contains_key(&(program, index));
        let area = self.areas.entry((program, index));
        let area = *area.or_insert_with(|| {
            // Whoever gets Pages gets them full of zeros, also if they were in use before.
            if let Some(area) = USED.with_borrow_mut(Vec::pop) {
                return area;
            }
            let bytes = Box::leak(vec![0; RESERVED].into_boxed_slice());
            // A multiple of 4,096 is in the first Page.
            let start = bytes.as_ptr().align_offset(PAGE);
            let end = start + usize::try_from(size).unwrap_or(0);
            let bytes = bytes.get_mut(start..end).unwrap_or_default();
            Cell::from_mut(bytes).as_slice_of_cells()
        });
        // What `fill` or `copy` has put there is in the memory when somebody first looks.
        if is_new && let Some(own) = self.programs.get(&program) {
            let first = index * AREA_PAGES;
            for (number, bytes) in own.contents.range(first..first + AREA_PAGES) {
                let start = usize::try_from((number - first) * PAGE_SIZE).unwrap_or(usize::MAX);
                write(area.get(start..).unwrap_or_default(), bytes);
            }
        }
        area.get(place..).unwrap_or_default()
    }

    /// Returns where the memory of a program is.
    ///
    /// # Panics
    /// If the program has nothing there, or a range that reaches over the end of an area.
    fn find(&mut self, program: ProgramNumber, address: Address) -> NonNull<u8> {
        let first = address.get() / PAGE_SIZE;
        let pages = self.programs.get(&program).map(|program| &program.pages);
        let page = pages.and_then(|pages| pages.get(&first)).copied();
        let share = page.and_then(|page| page.share);
        let (owner, start) = match share.and_then(|share| self.shares.get(&share)) {
            Some(share) => (share.owner, share.range.address().get()),
            None => (program, address.get()),
        };
        let mut end = first;
        while pages.is_some_and(|pages| pages.contains_key(&end)) {
            end += 1;
        }
        let area = self.area(owner, start);
        let size = usize::try_from((end - first) * PAGE_SIZE).unwrap_or(usize::MAX);
        let is_there = size > 0 && size <= area.len();
        assert!(
            is_there,
            "the stand-in has no memory in a row for {address:?}"
        );
        NonNull::from(area).cast()
    }

    /// Fills Pages of a program with zeros.
    fn clear(&mut self, program: ProgramNumber, range: Range) {
        for number in numbers(range) {
            let page = self.area(program, number * PAGE_SIZE);
            page.iter().take(PAGE).for_each(|byte| byte.set(0));
        }
    }

    /// Returns a note about a program that exists.
    fn note(&self, number: ProgramNumber, program: &Program) -> ProgramNote {
        let (state, pages) = match program.ending {
            Some(_) => (ProgramState::Ended, PROGRAM_PAGES),
            None => {
                let state = if program.has_begun {
                    ProgramState::Running
                } else {
                    ProgramState::New
                };
                (state, program.own().saturating_add(self.given(number)))
            }
        };
        let creator = (number != ProgramNumber::INIT).then_some(program.parent);
        ProgramNote {
            program: number,
            state,
            pages,
            creator,
        }
    }

    /// Returns whether a program is still listed: it runs, or somebody can ask for its result.
    const fn is_listed(program: &Program) -> bool {
        program.ending.is_none() || program.creator.is_some()
    }

    /// Makes sure that a program may look at others.
    fn check_inspects(&mut self, client: ProgramNumber) -> Result<(), Error> {
        if self.running(client)?.inspects {
            Ok(())
        } else {
            Err(Error::NotAllowed)
        }
    }

    /// Carries out a request of protocol 1.
    fn memory(
        &mut self,
        client: ProgramNumber,
        request: memory::Request,
    ) -> Result<memory::Answer, Error> {
        self.running(client)?;
        let pot = self.pot_of(client);
        let (others, limit) = self.pot_room(client);
        let given = self.pot_given(pot);
        let limits_devices = self.limits_devices;
        let program = self.running(client)?;
        Ok(match request {
            memory::Request::Describe => memory::Answer::Describe {
                version: memory::VERSION,
            },
            memory::Request::Map { place, access } => {
                let range = match place {
                    Place::Any(pages) => program.choose(pages)?,
                    Place::At(range) => range,
                };
                program.check(range, range.pages().get(), others, limit)?;
                let page = Page::new(access);
                program
                    .pages
                    .extend(numbers(range).map(|number| (number, page)));
                self.clear(client, range);
                memory::Answer::Map {
                    address: range.address(),
                }
            }
            memory::Request::Unmap { range } => {
                let removed: Vec<_> = numbers(range)
                    .filter_map(|page| program.pages.remove(&page))
                    .collect();
                // The whole range ends if it is borrowed or for a device, also outside of the
                // request.
                program.pages.retain(|_, page| {
                    let is_same = |other: &Page| {
                        (page.share.is_some() && other.share == page.share)
                            || (page.lent.is_some() && other.lent == page.lent)
                    };
                    !removed.iter().any(is_same)
                });
                if limits_devices {
                    let is_removed =
                        |lent: &Lent| removed.iter().any(|page| page.lent == Some(lent.device));
                    program.lent.retain(|lent| !is_removed(lent));
                }
                self.shares.retain(|_, share| {
                    let is_apart = share.range.end() <= range.address().get()
                        || range.end() <= share.range.address().get();
                    share.owner != client || is_apart
                });
                memory::Answer::Unmap
            }
            memory::Request::Share {
                range,
                access,
                program: to,
            } => {
                for number in numbers(range) {
                    let page = program.pages.get(&number);
                    let page = page.filter(|page| {
                        page.share.is_none() && page.device.is_none() && page.lent.is_none()
                    });
                    let page = page.ok_or(Error::NotFound)?;
                    if page.access.bits() & access.bits() != access.bits() {
                        return Err(Error::NotAllowed);
                    }
                }
                let to = ProgramNumber::new(to).ok_or(Error::NotFound)?;
                self.running(to)?;
                self.share_count += 1;
                let share = Share {
                    owner: client,
                    range,
                    access,
                    to,
                };
                self.shares.insert(self.share_count, share);
                memory::Answer::Share {
                    share: self.share_count,
                }
            }
            memory::Request::MapShared {
                share: number,
                address,
            } => {
                let share = self.shares.get(&number).copied();
                let share = share.filter(|share| share.to == client);
                let share = share.ok_or(Error::NotFound)?;
                let program = self.running(client)?;
                let pages = share.range.pages();
                let range = match address {
                    None => program.choose(pages)?,
                    Some(address) => {
                        Range::new(address, pages).ok_or(Error::InvalidArgument(Argument::Word2))?
                    }
                };
                if program
                    .pages
                    .values()
                    .any(|page| page.share == Some(number))
                {
                    return Err(Error::AlreadyExists);
                }
                program.check(range, 0, others, limit)?;
                let page = Page {
                    share: Some(number),
                    ..Page::new(share.access.into())
                };
                program
                    .pages
                    .extend(numbers(range).map(|number| (number, page)));
                memory::Answer::MapShared {
                    range,
                    access: share.access,
                }
            }
            memory::Request::Usage => memory::Answer::Usage {
                used: program.own().saturating_add(others),
                limit: Limit::new(limit).ok_or(Error::NotFound)?,
                given,
            },
            memory::Request::MapDevice { device, place, .. } => {
                let pages = match place {
                    Place::Any(pages) => pages,
                    Place::At(range) => range.pages(),
                };
                if !program.may_use(device, pages) {
                    return Err(Error::NotAllowed);
                }
                let addresses = (device.get()..).step_by(PAGE);
                let is_mapped = |address: &u64| {
                    let mut mapped = program.pages.values();
                    mapped.any(|page| page.device == Some(*address))
                };
                if addresses
                    .clone()
                    .zip(0..pages.get())
                    .any(|(address, _)| is_mapped(&address))
                {
                    return Err(Error::AlreadyExists);
                }
                let range = match place {
                    Place::Any(pages) => program.choose(pages)?,
                    Place::At(range) => range,
                };
                program.check(range, 0, others, limit)?;
                for (number, address) in numbers(range).zip(addresses) {
                    let page = Page {
                        device: Some(address),
                        ..Page::new(Access::ReadWrite)
                    };
                    program.pages.insert(number, page);
                }
                self.clear(client, range);
                memory::Answer::MapDevice {
                    address: range.address(),
                }
            }
            memory::Request::DevicePages { place } => {
                if !program.has_device {
                    return Err(Error::NotAllowed);
                }
                let range = match place {
                    Place::Any(pages) => program.choose(pages)?,
                    Place::At(range) => range,
                };
                program.check(range, range.pages().get(), others, limit)?;
                if count(program.lent.iter()) == MAX_DEVICE_PAGES_RANGES {
                    return Err(Error::LimitReached);
                }
                let before = self.lent;
                self.lent = before.saturating_add(range.pages().get());
                let device = FOR_DEVICES.saturating_add(before.saturating_mul(PAGE_SIZE));
                let address = DeviceAddress::new(device).ok_or(Error::OutOfMemory)?;
                let program = self.running(client)?;
                for number in numbers(range) {
                    let page = Page {
                        lent: Some(device),
                        ..Page::new(Access::ReadWrite)
                    };
                    program.pages.insert(number, page);
                }
                self.clear(client, range);
                let size = range.end().saturating_sub(range.address().get());
                let bytes = self.area(client, range.address().get());
                let bytes = usize::try_from(size)
                    .ok()
                    .and_then(|size| bytes.get(..size));
                let bytes = bytes.ok_or(Error::OutOfMemory)?;
                self.running(client)?.lent.push(Lent { device, bytes });
                memory::Answer::DevicePages {
                    address: range.address(),
                    device: address,
                }
            }
        })
    }

    /// Carries out a request of protocol 2. Returns `None` if the request waits.
    fn process(
        &mut self,
        client: ProgramNumber,
        request: programs::Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Option<programs::Answer>, Error> {
        Ok(Some(match request {
            programs::Request::Describe => programs::Answer::Describe {
                version: programs::VERSION,
            },
            programs::Request::Create { limit, .. } => {
                let is_untrusted = self.running(client)?.is_untrusted;
                let pot = self.pot_of(client);
                if self.pot_used(pot).saturating_add(limit.get()) > self.pot_limit(pot) {
                    return Err(Error::LimitReached);
                }
                let program = self.next_number()?;
                let mut new = Program::new(program, Some(client), limit.get());
                new.is_untrusted = is_untrusted;
                self.programs.insert(program, new);
                programs::Answer::Create { program }
            }
            programs::Request::Fill {
                program,
                target,
                source,
                access,
            } => {
                let copies = self.source.clone();
                self.new_one(client, program)?;
                let number = ProgramNumber::new(program).ok_or(Error::NotFound)?;
                let (others, limit) = self.pot_room(number);
                let program = self.new_one(client, program)?;
                let range = target.get();
                if source.get() != SOURCE || count(numbers(range)) != count(copies.chunks(PAGE)) {
                    return Err(Error::NotFound);
                }
                program.check(range, range.pages().get(), others, limit)?;
                for (number, copy) in numbers(range).zip(copies.chunks(PAGE)) {
                    program.pages.insert(number, Page::new(access));
                    program.contents.insert(number, copy.into());
                }
                programs::Answer::Fill
            }
            programs::Request::Allow {
                program,
                permission,
                name,
            } => {
                let number = program.map_or(0, ProgramNumber::get);
                let program = self.new_one(client, number)?;
                program.names.push((name, permission));
                programs::Answer::Allow
            }
            programs::Request::Begin {
                program,
                start,
                argument,
            } => {
                self.begin(client, program, (start, argument), call)?;
                programs::Answer::Begin
            }
            programs::Request::Exit { code } => {
                self.end(client, Ending::Exited { code }, call);
                return Ok(None);
            }
            programs::Request::Stop { program } => {
                self.created_by(client, program)?;
                if let Some(number) = ProgramNumber::new(program) {
                    self.end(number, Ending::Stopped, call);
                }
                programs::Answer::Stop
            }
            programs::Request::Wait { program } => {
                let program = program.map(|program| program.get());
                self.check_wait(client, program)?;
                if let Some((program, ending)) = self.result(client, program, false) {
                    return Ok(Some(programs::Answer::Wait { program, ending }));
                }
                let waiting = Waiting::End(client, program, call.keep()?);
                self.waiting.push(waiting);
                return Ok(None);
            }
            programs::Request::Make { kind } => {
                let capability = self.object(kind == ObjectKind::Notification)?;
                programs::Answer::Make { capability }
            }
            programs::Request::Offer { name } => {
                self.check_name(client, name, true)?;
                if self.services.iter().any(|(service, _)| *service == name) {
                    return Err(Error::AlreadyExists);
                }
                self.services.push((name, client));
                self.running(client)?.is_fixed = true;
                let capability = self.object(false)?;
                for index in (0..self.waiting.len()).rev() {
                    let waits = matches!(
                        self.waiting.get(index),
                        Some(Waiting::Service(_, wanted, _)) if *wanted == name
                    );
                    if waits && let Waiting::Service(_, _, kept) = self.waiting.remove(index) {
                        let answer = programs::Answer::ConnectLater {
                            server: client,
                            capability,
                        };
                        call.answer(kept, Ok(Either::Second(answer)));
                    }
                }
                programs::Answer::Offer { capability }
            }
            programs::Request::Connect { name } => {
                let (server, capability) = self.connect(client, name)?;
                programs::Answer::Connect { server, capability }
            }
            programs::Request::ConnectLater { name } => match self.connect(client, name) {
                Err(Error::NotFound) => {
                    let waiting = Waiting::Service(client, name, call.keep()?);
                    self.waiting.push(waiting);
                    return Ok(None);
                }
                result => {
                    let (server, capability) = result?;
                    programs::Answer::ConnectLater { server, capability }
                }
            },
            programs::Request::Listen { .. } => {
                call.take_notification(listener(client))?;
                self.running(client)?.listens = true;
                programs::Answer::Listen
            }
            programs::Request::Watch { program } => {
                let number = ProgramNumber::new(program).ok_or(Error::NotFound)?;
                // A new one counts too, so that a server hears of the end of a program that
                // somebody has admitted. If nobody has seen it, it runs.
                let is_new = self.programs.get(&number);
                if !is_new.is_some_and(|new| !new.has_begun && new.ending.is_none()) {
                    self.running(number)?;
                }
                let client = self.running(client)?;
                let watched = count(client.watched.iter().chain(&client.gone));
                if watched >= MAX_WATCHED && !client.watched.contains(&number) {
                    return Err(Error::LimitReached);
                }
                client.watched.insert(number);
                programs::Answer::Watch
            }
            programs::Request::NextGone => programs::Answer::NextGone {
                program: self.running(client)?.gone.pop_front(),
            },
            programs::Request::GivePorts { program, ports } => {
                let program = self.new_one(client, program)?;
                if client != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                if program.ports.is_some() {
                    return Err(Error::AlreadyExists);
                }
                program.ports = Some(ports);
                programs::Answer::GivePorts
            }
            programs::Request::GiveMorePorts { program, ports } => {
                let program = self.new_one(client, program)?;
                if client != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                if program.ports.is_none() {
                    return Err(Error::NotFound);
                }
                if program.more_ports.len() == MORE_PORTS_SLOTS.len() {
                    return Err(Error::LimitReached);
                }
                program.more_ports.push(ports);
                programs::Answer::GiveMorePorts
            }
            programs::Request::Unwatch { program } => {
                let client = self.running(client)?;
                client.watched.retain(|watched| watched.get() != program);
                client.gone.retain(|gone| gone.get() != program);
                programs::Answer::Unwatch
            }
            programs::Request::GiveInterrupt { program, interrupt } => {
                let program = self.new_one(client, program)?;
                if client != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                if program.interrupts.contains(&interrupt) {
                    return Err(Error::AlreadyExists);
                }
                if program.interrupts.len() == INTERRUPT_SLOTS.len() {
                    return Err(Error::LimitReached);
                }
                program.interrupts.push(interrupt);
                programs::Answer::GiveInterrupt
            }
            programs::Request::Screen => {
                if client != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                programs::Answer::Screen {
                    screen: self.screen,
                }
            }
            programs::Request::GiveMemory { program, range } => {
                self.new_one(client, program)?;
                if client != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                let given = self.programs.values().flat_map(|program| &program.devices);
                let overlaps = |other: &DeviceRange| {
                    other.address().get() < range.end() && range.address().get() < other.end()
                };
                if given.flatten().any(overlaps) {
                    return Err(Error::AlreadyExists);
                }
                let devices = self
                    .new_one(client, program)?
                    .devices
                    .get_or_insert_default();
                if count(devices.iter()) == MAX_DEVICE_GRANTS {
                    return Err(Error::LimitReached);
                }
                devices.push(range);
                programs::Answer::GiveMemory
            }
            programs::Request::SetName { program, name } => {
                self.new_one(client, program)?.name = Some(name);
                programs::Answer::SetName
            }
            programs::Request::AllowInspect { program } => {
                self.new_one(client, program)?;
                self.check_inspects(client)?;
                self.new_one(client, program)?.inspects = true;
                programs::Answer::AllowInspect
            }
            programs::Request::MarkUntrusted { program } => {
                let lacks_protection = self.lacks_protection;
                let program = self.new_one(client, program)?;
                if lacks_protection {
                    return Err(Error::NotFound);
                }
                program.is_untrusted = true;
                programs::Answer::MarkUntrusted
            }
            programs::Request::IsUntrusted { program } => {
                self.check_inspects(client)?;
                let number = ProgramNumber::new(program).ok_or(Error::NotFound)?;
                let program = self.programs.get(&number);
                let program = program.filter(|program| Self::is_listed(program));
                programs::Answer::IsUntrusted {
                    is_untrusted: program.ok_or(Error::NotFound)?.is_untrusted,
                }
            }
            programs::Request::NextProgram { after } => {
                self.check_inspects(client)?;
                let mut programs = self.programs.iter();
                let next = programs
                    .find(|(number, program)| number.get() > after && Self::is_listed(program));
                let program = next.map(|(number, program)| self.note(*number, program));
                programs::Answer::NextProgram { program }
            }
            programs::Request::NameOf { program } => {
                self.check_inspects(client)?;
                let number = ProgramNumber::new(program).ok_or(Error::NotFound)?;
                let program = self.programs.get(&number);
                let program = program.filter(|program| Self::is_listed(program));
                let name = match program.ok_or(Error::NotFound)?.name {
                    None if number == ProgramNumber::INIT => Name::new("init"),
                    name => name,
                };
                programs::Answer::NameOf { name }
            }
            programs::Request::Memory => {
                self.check_inspects(client)?;
                let programs = self.programs.values();
                let listed: Vec<_> = programs
                    .filter(|program| Self::is_listed(program))
                    .collect();
                let used = listed.iter().fold(0, |sum, program| sum + program.own());
                programs::Answer::Memory(Overview {
                    pages: RAM,
                    free: RAM.saturating_sub(used),
                    programs: count(listed.iter()),
                    places: 500,
                })
            }
            programs::Request::ClockRate => programs::Answer::ClockRate(ClockRate {
                per_second: 1_000_000_000,
                is_steady: true,
            }),
            programs::Request::Creator { program } => {
                let number = ProgramNumber::new(program).ok_or(Error::NotFound)?;
                let parent = self.running(number)?.parent;
                programs::Answer::Creator {
                    creator: (number != ProgramNumber::INIT).then_some(parent),
                }
            }
            programs::Request::MayConnect { program, name } => programs::Answer::MayConnect {
                is_allowed: self.may_connect(client, program, name)?,
            },
            programs::Request::PciArea => {
                if client != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                programs::Answer::PciArea { area: self.pci }
            }
            programs::Request::PowerOff => {
                if client != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                programs::Answer::PowerOff(self.power_off)
            }
            programs::Request::BootDisk => {
                if client != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                programs::Answer::BootDisk { id: self.boot_disk }
            }
            programs::Request::KernelText { place } => {
                if client != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                let start = usize::try_from(place).unwrap_or(usize::MAX);
                let rest = self.kernel_text.get(start..).unwrap_or(&[]);
                let mut bytes = [0; KERNEL_TEXT_PIECE];
                for (place, byte) in bytes.iter_mut().zip(rest) {
                    *place = *byte;
                }
                let length = rest.len().min(bytes.len());
                programs::Answer::KernelText { length, bytes }
            }
            programs::Request::GiveDevice { program, place } => {
                let has_one = self.new_one(client, program)?.has_device;
                let number = ProgramNumber::new(program).ok_or(Error::NotFound)?;
                let pot = self.pot_of(number);
                let (used, limit) = (self.pot_used(pot), self.pot_limit(pot));
                if client != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                let mut others = self.programs.values().filter(|own| own.ending.is_none());
                if has_one || others.any(|own| own.device == Some(place)) {
                    return Err(Error::AlreadyExists);
                }
                let mut others = 0;
                for (number, other) in &self.programs {
                    // Those that nobody has created do not count.
                    let is_other = number.get() >= FIRST_CREATED && number.get() != program;
                    others += usize::from(is_other && other.has_device);
                }
                if others >= MAX_DEVICE_PROGRAMS || used.saturating_add(DEVICE_COST) > limit {
                    return Err(Error::LimitReached);
                }
                let is_limited = self.limits_devices;
                let program = self.new_one(client, program)?;
                program.has_device = true;
                program.device = Some(place);
                programs::Answer::GiveDevice { is_limited }
            }
            programs::Request::InterruptMessage { interrupt } => {
                let number = interrupt.get();
                let program = self.running(client)?;
                let is_given = program.device.is_some() && program.interrupts.contains(&number);
                // Nobody has given those anything that nobody has created.
                let has_all = program.devices.is_none();
                if !is_given && !has_all {
                    return Err(Error::NotAllowed);
                }
                programs::Answer::InterruptMessage {
                    address: MESSAGES,
                    value: number.get(),
                }
            }
            programs::Request::DeviceIsOff { program } => {
                if client != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                let number = ProgramNumber::new(program).ok_or(Error::NotFound)?;
                let program = self.programs.get_mut(&number).ok_or(Error::NotFound)?;
                if !program.has_device {
                    return Err(Error::NotFound);
                }
                if program.ending.is_none() {
                    return Err(Error::NotAllowed);
                }
                program.has_device = false;
                let mut pages = 0;
                for lent in core::mem::take(&mut program.lent) {
                    pages += count(lent.bytes.chunks(PAGE));
                }
                programs::Answer::DeviceIsOff { pages }
            }
            programs::Request::GiveShare { program, amount } => {
                let has_one = self.new_one(client, program)?.time.is_some();
                if client != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                if has_one {
                    return Err(Error::AlreadyExists);
                }
                let there = self.programs.values().filter(|own| own.ending.is_none());
                let given: Vec<u64> = there.filter_map(|own| Some(own.time?.get())).collect();
                let all = given.iter().fold(amount.get(), |sum, given| sum + given);
                if all > MAX_GIVEN_TIME || given.len() == MAX_GIVEN_SHARES {
                    return Err(Error::LimitReached);
                }
                self.new_one(client, program)?.time = Some(amount);
                programs::Answer::GiveShare
            }
            programs::Request::TimeOf { program } => {
                self.check_inspects(client)?;
                let number = ProgramNumber::new(program).ok_or(Error::NotFound)?;
                let program = self.programs.get(&number);
                let program = program.filter(|program| Self::is_listed(program));
                let has_ended = program.ok_or(Error::NotFound)?.ending.is_some();
                let owner = self.time_owner(number);
                let own = self.programs.get(&owner);
                let time = TimeNote {
                    owner,
                    amount: own.and_then(|own| own.time).unwrap_or(INIT_TIME),
                    nanoseconds: own.map_or(0, |own| own.nanoseconds),
                };
                programs::Answer::TimeOf {
                    time: (!has_ended).then_some(time),
                }
            }
            programs::Request::AllowCopies { program } => {
                self.allow_copies(client, program)?;
                programs::Answer::AllowCopies
            }
            programs::Request::CreateHere { .. } => programs::Answer::CreateHere {
                program: self.create_here(client)?,
            },
            programs::Request::Copy { begun } => self.copy(client, begun)?,
            programs::Request::Become {
                program,
                start,
                argument,
                signals,
            } => {
                self.replace(client, program, (start, argument), signals, call)?;
                return Ok(None);
            }
            programs::Request::WaitNow { program, keep } => {
                let program = program.map(|program| program.get());
                self.check_wait(client, program)?;
                let (program, ending) = self.result(client, program, keep).ok_or(Error::NotYet)?;
                programs::Answer::WaitNow { program, ending }
            }
            programs::Request::Handle { signals, program } => {
                let Some(before) = self.handle(client, signals, program, call)? else {
                    return Ok(None);
                };
                programs::Answer::Handle { before }
            }
            programs::Request::SendSignal { to, signal } => {
                let Some(programs) = self.send_signal(client, to, signal, call)? else {
                    return Ok(None);
                };
                programs::Answer::SendSignal { programs }
            }
            programs::Request::NextSignal { of } => self.next_signal(client, of)?,
            programs::Request::SetGroup { program, group } => {
                self.set_group(client, program, group)?;
                programs::Answer::SetGroup
            }
            programs::Request::GroupOf { program } => self.group_of(client, program)?,
        }))
    }

    /// Returns a service for `client`, with a capability for it.
    fn connect(
        &mut self,
        client: ProgramNumber,
        name: Name,
    ) -> Result<(ProgramNumber, SlotName), Error> {
        self.check_name(client, name, false)?;
        let mut services = self.services.iter();
        let service = services.find(|(service, _)| *service == name);
        let (_, server) = *service.ok_or(Error::NotFound)?;
        if server == client {
            return Err(Error::NotAllowed);
        }
        Ok((server, self.object(false)?))
    }

    /// Returns the slot of an object that nobody has yet.
    fn object(&mut self, is_notification: bool) -> Result<SlotName, Error> {
        let [notifications, others] = &mut self.given;
        let (given, first) = if is_notification {
            (notifications, OBJECTS)
        } else {
            (others, OBJECTS + OBJECT_COUNT)
        };
        if *given == OBJECT_COUNT {
            return Err(Error::LimitReached);
        }
        *given += 1;
        Ok(SlotName::own(first + *given - 1))
    }

    /// Makes sure that `client` can wait for this program, or for any.
    fn check_wait(&mut self, client: ProgramNumber, program: Option<u64>) -> Result<(), Error> {
        if let Some(number) = program {
            let program = self.created_by(client, number)?;
            if !program.has_begun && program.ending.is_none() {
                return Err(Error::NotAllowed);
            }
        }
        let mut programs = self.programs.values();
        let is_own = |program: &Program| {
            program.creator == Some(client) && (program.has_begun || program.ending.is_some())
        };
        if programs.any(is_own) {
            Ok(())
        } else {
            Err(Error::NotFound)
        }
    }

    /// Returns how a program of `client` has ended, and forgets it unless `keep` is set. If
    /// several fit, it is the one that has ended first.
    fn result(
        &mut self,
        client: ProgramNumber,
        wanted: Option<u64>,
        keep: bool,
    ) -> Option<(ProgramNumber, Ending)> {
        let programs = self.programs.iter_mut();
        let ended = programs.filter(|(number, program)| {
            program.creator == Some(client)
                && program.ending.is_some()
                && wanted.is_none_or(|wanted| wanted == number.get())
        });
        let (number, program) = ended.min_by_key(|(_, program)| program.ended_after)?;
        if !keep {
            program.creator = None;
        }
        Some((*number, program.ending?))
    }

    /// Ends a program with its family, and tells those who want to know. Only its own result is
    /// kept.
    fn end(&mut self, number: ProgramNumber, ending: Ending, call: &mut Call<'_, Request>) {
        // Those that it has created come after it, and so on. None of them comes twice.
        let mut family = vec![number];
        let mut next = 0;
        while let Some(creator) = family.get(next).copied() {
            let programs = self.programs.iter();
            let created = programs.filter(|(_, program)| program.creator == Some(creator));
            family.extend(created.map(|(number, _)| *number));
            next += 1;
        }
        for descendant in family.into_iter().skip(1) {
            if let Some(program) = self.programs.get_mut(&descendant) {
                program.creator = None;
            }
            self.end_one(descendant, Ending::Stopped, call);
        }
        self.end_one(number, ending, call);
    }

    /// Ends one program. If it waits for something, it gets [`Error::Gone`].
    fn end_one(&mut self, number: ProgramNumber, ending: Ending, call: &mut Call<'_, Request>) {
        let limits_devices = self.limits_devices;
        let Some(program) = self.programs.get_mut(&number) else {
            return;
        };
        if program.ending.is_some() {
            return;
        }
        program.ending = Some(ending);
        program.ended_after = self.ended;
        self.ended += 1;
        program.pages.clear();
        program.copy_next = None;
        program.waiting = SignalSet::EMPTY;
        let creator = program.creator;
        if limits_devices {
            program.lent.clear();
        }
        // Now others can have it.
        program.devices = Some(Vec::new());
        self.services.retain(|(_, server)| *server != number);
        self.shares
            .retain(|_, share| share.owner != number && share.to != number);
        for (watcher, program) in &mut self.programs {
            if program.watched.remove(&number) {
                program.gone.push_back(number);
                program.listens = program.listens && call.signal(listener(*watcher));
            }
        }
        if let Some(creator) = creator {
            self.child_has_ended(creator, call);
        }
        self.give_up_requests(number, call);
        for index in (0..self.waiting.len()).rev() {
            let Some(Waiting::End(client, wanted, _)) = self.waiting.get(index) else {
                continue;
            };
            let (client, wanted) = (*client, *wanted);
            if let Some((program, ending)) = self.result(client, wanted, false)
                && let Waiting::End(_, _, kept) = self.waiting.remove(index)
            {
                let answer = programs::Answer::Wait { program, ending };
                call.answer(kept, Ok(Either::Second(answer)));
            }
        }
    }

    /// Answers every request of this program that waits with [`Error::Gone`].
    fn give_up_requests(&mut self, number: ProgramNumber, call: &mut Call<'_, Request>) {
        for index in (0..self.waiting.len()).rev() {
            let waiting = self.waiting.get(index);
            if waiting.is_some_and(|waiting| waiting.client() == number) {
                let (Waiting::End(_, _, kept) | Waiting::Service(_, _, kept)) =
                    self.waiting.remove(index);
                call.answer(kept, Err(Error::Gone));
            }
        }
    }
}

impl Server for RootStandIn {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        self.requests.push((client, request));
        self.running(client).map_err(|_| Error::Gone)?;
        match &mut self.refusal {
            Some((Some(program), _, _)) if *program != client => {}
            Some((_, 0, error)) => {
                let error = *error;
                self.refusal = None;
                return Err(error);
            }
            Some((_, count, _)) => *count -= 1,
            None => {}
        }
        match request {
            Either::First(request) => {
                let answer = self.memory(client, request)?;
                Ok(Outcome::Answer(Either::First(answer)))
            }
            Either::Second(request) => Ok(match self.process(client, request, call)? {
                Some(answer) => Outcome::Answer(Either::Second(answer)),
                None => Outcome::Kept,
            }),
        }
    }

    fn given_up(&mut self, client: ProgramNumber) {
        self.waiting.retain(|waiting| waiting.client() != client);
    }
}

impl<const REPLIES: usize> StandIn<RootStandIn, REPLIES> {
    /// Ends a program, as if it had called `exit(0)`. Those who watch it get a signal. That
    /// of a server under test has to be passed on with its own [`signal`](Self::signal).
    pub fn end(&self, program: u64) {
        // The loop answers with `Gone`, because the program does not wait any more.
        let request = programs::Request::Exit { code: 0 };
        self.client(program).begin(request);
    }
}

impl StandIn<RootStandIn> {
    /// Starts a [`RootStandIn`] that knows no program yet.
    #[must_use]
    pub fn root() -> Self {
        let stand_in = Self::new(RootStandIn::default());
        // The objects that programs can get.
        for number in 0..OBJECT_COUNT {
            stand_in.give(stand_in.notification(), SlotName::own(OBJECTS + number));
            let slot = SlotName::own(OBJECTS + OBJECT_COUNT + number);
            stand_in.give(stand_in.capability(), slot);
        }
        stand_in
    }
}

impl<const REPLIES: usize> crate::root::Sealed for Client<'_, RootStandIn, REPLIES> {}

impl<const REPLIES: usize> RootCalls for Client<'_, RootStandIn, REPLIES> {
    fn find(&self, address: Address) -> NonNull<u8> {
        self.stand_in.server().find(self.number, address)
    }

    fn source(&self, pages: &[u8]) -> u64 {
        self.stand_in.server().source = pages.into();
        SOURCE
    }
}

/// The slot for the Notification of a program.
fn listener(program: ProgramNumber) -> SlotName {
    SlotName::from_raw(program.get().saturating_add(1 << 40))
}

/// Copies `bytes` to the start of `memory`.
fn write(memory: &[Cell<u8>], bytes: &[u8]) {
    for (place, byte) in memory.iter().zip(bytes) {
        place.set(*byte);
    }
}

/// Returns the numbers of the Pages of a range.
fn numbers(range: Range) -> impl DoubleEndedIterator<Item = u64> {
    range.address().get() / PAGE_SIZE..range.end() / PAGE_SIZE
}

/// Counts with 64 bits.
fn count(items: impl Iterator) -> u64 {
    items.fold(0, |count, _| count + 1)
}
