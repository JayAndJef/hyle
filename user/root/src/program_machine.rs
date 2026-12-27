//! What the process server can do with kernel objects, besides [`Machine`].
//!
//! The same rules hold: the library makes sure of everything that the kernel would check,
//! so a refusal is a mistake in the root program, which must then stop. Only the two
//! actions that signal can fail, because a program can take its Notification back at any
//! moment.

use protocol::ProgramNumber;
use protocol::pci;
use protocol::programs::{
    Amount, Interrupt, MAX_GIVEN_SHARES, MessageInterrupt, ObjectKind, PortRange, Priority,
    StartAddress,
};

use crate::machine::{Frame, Machine, Place};

/// The Thread of a new program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewThread {
    /// The number of its program.
    pub number: ProgramNumber,
    /// Its priority.
    pub priority: Priority,
    /// Whether it has 4,096 bytes, and so can use AVX-512. Otherwise it has 2,048.
    pub avx512: bool,
}

/// The number of one of the kernel's shares of the processor's time, from 0 to 63.
///
/// # Examples
/// ```
/// use root::program_machine::ShareNumber;
///
/// assert_eq!((ShareNumber::ROOT.get(), ShareNumber::INIT.get()), (0, 1));
/// // The 62 others are for programs that get one from `init`.
/// assert_eq!(ShareNumber::to_give(0).unwrap().get(), 2);
/// assert_eq!(ShareNumber::to_give(61).unwrap().get(), 63);
/// assert_eq!(ShareNumber::to_give(62), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ShareNumber(u8);

impl ShareNumber {
    /// The one of the root program itself.
    pub const ROOT: Self = Self(0);

    /// The one of `init`.
    pub const INIT: Self = Self(1);

    /// How many come before the first one for other programs.
    const OWN: u8 = 2;

    /// Returns the one with this index among those for other programs.
    #[must_use]
    pub fn to_give(index: usize) -> Option<Self> {
        let index = u8::try_from(index).ok()?;
        (usize::from(index) < MAX_GIVEN_SHARES).then_some(Self(index.checked_add(Self::OWN)?))
    }

    /// Undoes [`to_give`](Self::to_give). Returns `None` for the first two.
    pub(crate) fn index_to_give(self) -> Option<usize> {
        self.0.checked_sub(Self::OWN).map(usize::from)
    }

    /// Returns the number itself.
    #[must_use]
    pub fn get(self) -> u64 {
        u64::from(self.0)
    }
}

/// Where the root program keeps its own capability for the connection of a client with a
/// server. The client gets a copy of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Connection {
    /// The client.
    pub client: Place,
    /// Which of its connections this is, from 0 to 31.
    pub index: usize,
}

/// A capability of the root program from which an answer passes a copy to a program. The
/// root program keeps its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    /// For the Endpoint of the program at this place, with only the Read right.
    Endpoint(Place),
    /// For an object from [`ProgramMachine::make_object`], with all rights and no badge.
    Object {
        /// The program that has it.
        place: Place,
        /// Which of its objects this is, from 0 to 31.
        index: usize,
    },
    /// For the Endpoint of a server, as [`ProgramMachine::connect`] has made it.
    Connection(Connection),
}

/// A Notification cannot be signalled: its owner has taken it back, or the capability is
/// for something else, or lacks the Write right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CannotSignal;

/// The actions about Threads, Endpoints and other small objects.
///
/// [`Machine::clear`] destroys what [`make_thread`](Self::make_thread),
/// [`make_endpoint`](Self::make_endpoint) and [`make_object`](Self::make_object) have made
/// in a frame, with every capability for it. Those in the slots of the root program
/// disappear too.
///
/// **The arrived capability** is the one that has come with the message that is being
/// handled. The library uses it only if [`Message::capability`](protocol::Message::capability)
/// is not `None`.
pub trait ProgramMachine: Machine {
    /// Says whether the processor has AVX-512.
    fn has_avx512(&self) -> bool;

    /// Says whether the kernel can protect others from untrusted programs on this processor.
    fn can_protect(&self) -> bool;

    /// Makes the Thread of a program in this frame, with the CapTable and the AddressSpace
    /// that `Memory` has made for the same place. Its faults go to the Endpoint of the root
    /// program, with [`Badge::Fault`](protocol::Badge::Fault). It does not run yet.
    fn make_thread(&mut self, frame: Frame, place: Place, thread: NewThread);

    /// Makes the Thread that [`Machine::move_kept_table`] has moved to this place the one of
    /// the program with this number: its faults come with that number, and it gets this priority.
    /// It does not run yet.
    fn rename_thread(&mut self, place: Place, number: ProgramNumber, priority: Priority);

    /// Marks the Thread of a new program as untrusted. This comes at most once, before
    /// [`start`](Self::start), and only if the kernel [can protect](Self::can_protect) others.
    fn distrust(&mut self, place: Place);

    /// Puts a capability for the Endpoint of the root program into slot 1 of a new program,
    /// with the rights Write and Extra and this number as the badge.
    fn give_root(&mut self, place: Place, number: ProgramNumber);

    /// Undoes [`give_root`](Self::give_root), and takes away every copy.
    fn take_root(&mut self, place: Place);

    /// Puts a capability for these ports into slot 2 of a new program, which has none yet.
    fn give_ports(&mut self, place: Place, ports: PortRange);

    /// Undoes [`give_ports`](Self::give_ports), and takes away every copy.
    fn take_ports(&mut self, place: Place);

    /// Puts a capability for these ports into another slot of a new program: the one with this
    /// index in [`MORE_PORTS_SLOTS`](protocol::programs::MORE_PORTS_SLOTS). It is empty until
    /// then.
    fn give_more_ports(&mut self, place: Place, index: usize, ports: PortRange);

    /// Undoes [`give_more_ports`](Self::give_more_ports) for one index, and takes away every
    /// copy.
    fn take_more_ports(&mut self, place: Place, index: usize);

    /// Puts a capability for this interrupt into a slot of a new program: the one with this
    /// index in [`INTERRUPT_SLOTS`](protocol::programs::INTERRUPT_SLOTS). It is empty until
    /// then.
    fn give_interrupt(&mut self, place: Place, index: usize, interrupt: Interrupt);

    /// Undoes [`give_interrupt`](Self::give_interrupt) for one index, and takes away every
    /// copy.
    fn take_interrupt(&mut self, place: Place, index: usize);

    /// Returns where the device at this place must write, and which value, to send this interrupt
    /// as a message. The interrupt belongs to the driver of the device.
    fn interrupt_message(&mut self, interrupt: MessageInterrupt, device: pci::Place) -> (u64, u64);

    /// Gives a share this amount, and starts it afresh. No Thread uses it.
    fn set_share(&mut self, share: ShareNumber, amount: Amount);

    /// Takes the amount of a share away. No Thread uses it any more.
    fn end_share(&mut self, share: ShareNumber);

    /// Lets the Thread of a new program use a share. This comes once, before
    /// [`start`](Self::start). Otherwise the kernel would give it the one of the root program.
    fn use_share(&mut self, place: Place, share: ShareNumber);

    /// Returns how long all Threads with this share have run since
    /// [`set_share`](Self::set_share), in nanoseconds.
    fn time_used(&self, share: ShareNumber) -> u64;

    /// Starts the Thread of a new program with these values in `rip`, `rsp` and `rdi`.
    fn start(&mut self, place: Place, start: StartAddress, stack: u64, argument: u64);

    /// Makes the Endpoint of a program in this frame. It is the first object there.
    fn make_endpoint(&mut self, frame: Frame, place: Place);

    /// Makes another object of a program in this frame. `index` is from 0 to 31, and each
    /// one is used once.
    fn make_object(&mut self, frame: Frame, place: Place, index: usize, kind: ObjectKind);

    /// Makes a capability for the Endpoint of `server`, with the rights Write and Extra and
    /// the number of the client as the badge. The connection does not exist yet.
    fn connect(&mut self, connection: Connection, server: Place, number: ProgramNumber);

    /// Ends a connection, and takes away every copy of its capability. It exists.
    fn disconnect(&mut self, connection: Connection);

    /// Signals through the arrived capability. If that works, moves it to where the root program keeps the Notification of this program. What was kept
    /// there before is deleted, if its owner has not taken it back already.
    ///
    /// # Errors
    /// [`CannotSignal`] if signalling fails. Nothing has changed then.
    fn keep_arrived(&mut self, place: Place) -> Result<(), CannotSignal>;

    /// Signals the Notification that is kept for this program.
    ///
    /// # Errors
    /// [`CannotSignal`] if its owner has taken it back. Then nothing is kept any more.
    fn signal(&mut self, place: Place) -> Result<(), CannotSignal>;

    /// Deletes the capability for the Notification that is kept for this program. Its owner
    /// may have taken it back already.
    fn drop_notification(&mut self, place: Place);

    /// Deletes the arrived capability. It can be of any kind.
    fn discard_arrived(&mut self);
}
