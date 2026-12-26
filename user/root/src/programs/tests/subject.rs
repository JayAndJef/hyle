//! What the tests ask the process server, and what they can see of it.
//!
//! A [`Subject`] is the root program without its loop: both servers, with a kernel on
//! paper. There are two. `library.rs` holds the real one, and `tiny.rs` a small one that
//! follows the pages word by word. The tests name programs by their numbers only, so
//! nothing here depends on how the real one keeps its notes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::string::String;
use std::vec::Vec;

use protocol::memory::{Access, DeviceAccess};
use protocol::programs::{ClockRate, Ending, ObjectKind, PciArea, PowerOff, Screen};
use protocol::{Badge, Error, Message};

/// A computer, and how much of it the kernel has given to the root program.
#[derive(Clone, Copy, Debug)]
pub(super) struct Computer {
    /// How many Pages the programs can use together: a multiple of 4.
    pub(super) pages: u64,
    /// The limit of `init`. The root program needs a part of it for itself, so this can be
    /// more than `pages`.
    pub(super) given: u64,
    /// How many programs there can be. On a real computer, this is `given / 80`, but at most
    /// 4,096. The limits then nearly always run out first, so some tests have fewer.
    pub(super) places: u64,
    pub(super) avx512: bool,
    /// Whether the kernel can protect others from untrusted programs.
    pub(super) protects: bool,
    /// The Untypeds of device memory, by their addresses: the start, and the size as a power
    /// of two.
    pub(super) devices: &'static [(u64, u64)],
    pub(super) screen: Option<Screen>,
    pub(super) clock: ClockRate,
    pub(super) pci: Option<PciArea>,
    pub(super) power_off: Option<PowerOff>,
    pub(super) boot_disk: [u64; 2],
    /// What the kernel has written before the first program ran.
    pub(super) kernel_text: &'static [u8],
    /// The PCI places of the devices that its IOMMU cannot limit, if it has one.
    pub(super) iommu: Option<&'static [u16]>,
}

/// A Page of a device that a program can use: the address, the physical address, and the
/// kind.
pub(super) type DevicePage = (u64, u64, DeviceAccess);

/// What a Page of RAM is used for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RamUse {
    /// No program can use it, and it holds nothing of the kernel or the root program.
    Unmapped,
    /// These programs can use it, at these addresses.
    Mapped(Vec<(u64, u64)>),
    /// Something else than a Page is made of it, such as a Thread.
    Other,
}

/// Where a device writes what, to send an interrupt. The real numbers are up to the kernel.
pub(super) fn message_for(interrupt: u64, device: u16) -> (u64, u64) {
    (0xfee0_0000 + 16 * u64::from(device), interrupt)
}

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

/// Something that the subject has done. Programs are named by their numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    /// A program has got an answer.
    Answer(u64, Message, Option<Given>),
    /// The Thread of a program continues after a fault.
    Resume(u64),
    /// The Notification that is kept for a program was signalled.
    Signal {
        program: u64,
        notification: u64,
    },
    StopThread(u64),
    /// The capability in slot 1, with every copy.
    TakeRoot(u64),
    /// The capability in slot 2, with every copy.
    TakePorts(u64),
    /// A capability in one of the slots 7 to 9, with every copy.
    TakeMorePorts(u64),
    /// A capability in one of the slots 3 to 6, with every copy.
    TakeInterrupt(u64),
    /// A capability for a server, with every copy.
    Disconnect(u64),
    DropNotification(u64),
    /// The Endpoint and the objects of a program.
    DestroyObjects(u64),
    /// The last thing in the memory of a program is gone.
    FreeMemory(u64),
}

/// A Thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Thread {
    pub(super) priority: u64,
    pub(super) avx512: bool,
    /// `rip`, `rsp` and `rdi`, after it has started.
    pub(super) started: Option<(u64, u64, u64)>,
    /// The number of its share of the processor's time.
    pub(super) share: Option<u64>,
    /// Whether the kernel protects others from it.
    pub(super) is_untrusted: bool,
}

/// What the kernel has at the moment. Programs are named by their numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Seen {
    pub(super) threads: BTreeMap<u64, Thread>,
    /// Who has the Endpoint of the root program.
    pub(super) roots: BTreeSet<u64>,
    pub(super) endpoints: BTreeSet<u64>,
    /// What each program has from `make`, in this order.
    pub(super) objects: BTreeMap<u64, Vec<ObjectKind>>,
    /// Clients with their servers.
    pub(super) connections: BTreeSet<(u64, u64)>,
    /// The Notifications that are kept.
    pub(super) kept: BTreeMap<u64, u64>,
    /// The first port and how many there are.
    pub(super) ports: BTreeMap<u64, (u64, u64)>,
    /// The same for the slots from 7 on.
    pub(super) more_ports: BTreeMap<u64, Vec<(u64, u64)>>,
    /// The numbers of the interrupts, from slot 3 on.
    pub(super) interrupts: BTreeMap<u64, Vec<u64>>,
    /// The amount of each share of the processor's time that has one, by its number. Without
    /// that of the root program.
    pub(super) amounts: BTreeMap<u64, u64>,
    /// Who has an AddressSpace.
    pub(super) memory: BTreeSet<u64>,
    /// The Pages of devices that each program can use, by their addresses.
    pub(super) devices: BTreeMap<u64, Vec<DevicePage>>,
    /// How many pieces of 1 MiB hold these Pages.
    pub(super) device_pieces: u64,
    /// What each device reaches that the kernel limits, by its PCI place: addresses of its own, and
    /// the physical address of the Page there.
    pub(super) reached: BTreeMap<u16, BTreeMap<u64, u64>>,
    /// How many Pages of RAM belong to nobody.
    pub(super) free: u64,
    /// How many pieces of 4 Pages are free as a whole.
    pub(super) free_pieces: u64,
}

impl Seen {
    /// Whether nothing at all is left of a program.
    pub(super) fn has_nothing_of(&self, program: u64) -> bool {
        !self.threads.contains_key(&program)
            && !self.roots.contains(&program)
            && !self.endpoints.contains(&program)
            && !self.objects.contains_key(&program)
            && !self.kept.contains_key(&program)
            && !self.ports.contains_key(&program)
            && !self.more_ports.contains_key(&program)
            && !self.interrupts.contains_key(&program)
            && !self.memory.contains(&program)
            && !self.devices.contains_key(&program)
            && !self
                .connections
                .iter()
                .any(|(a, b)| program == *a || program == *b)
    }
}

/// The root program without its loop.
pub(super) trait Subject: Debug {
    /// Makes `init`, with this limit and an archive of this many bytes.
    fn create_init(&mut self, limit: u64, archive: u64) -> Result<(), Error>;

    /// Starts `init` at this address.
    fn begin_init(&mut self, start: u64, archive: u64) -> Result<(), Error>;

    /// Handles one message.
    fn handle(&mut self, badge: Badge, message: &Message, arrived: Option<Arrived>);

    /// Does the next piece of work for programs that end. Returns whether there may be more.
    fn step(&mut self) -> bool;

    /// Does all steps if `init` has ended, and returns how that was. Otherwise, does nothing.
    /// The root program calls this after each message.
    fn end_all(&mut self) -> Option<Ending>;

    /// Which priority the work has that is left. `None` is for no work, and for a subject
    /// that does not know it, because the page says nothing about this.
    fn work_priority(&self) -> Option<u64>;

    /// How `init` has ended, if it has.
    fn init_ending(&self) -> Option<Ending>;

    /// Returns what has happened since the last call, in this order.
    fn events(&mut self) -> Vec<Event>;

    fn seen(&self) -> Seen;

    /// Returns all notes, to find out whether a request has changed them.
    fn notes(&self) -> String;

    /// Checks the notes against each other and against the kernel. `is_settled` is whether no
    /// step is left.
    fn check(&self, is_settled: bool);

    /// Notes to which program a Notification belongs.
    fn own(&mut self, notification: u64, owner: u64);

    /// Lets the owner of a Notification take it back.
    fn take_back(&mut self, notification: u64);

    /// Whether a program can use an address without a fault. That can also be the memory of
    /// a device.
    fn can_reach(&self, program: u64, address: u64, access: Access) -> bool;

    /// Writes to the start of a Page, as a program. Returns `false` for a fault.
    fn write(&mut self, program: u64, address: u64, value: u64) -> bool;

    /// What a program finds at the start of a Page, or `None` for a fault.
    fn read(&self, program: u64, address: u64) -> Option<u64>;

    /// What the Page of RAM with this physical address is used for.
    fn ram_at(&self, physical: u64) -> RamUse;

    /// Lets the Thread of a program run for so many nanoseconds, if there is one.
    fn run(&mut self, program: u64, nanoseconds: u64);

    /// The next program gets this number.
    fn set_next_number(&mut self, number: u64);
}
