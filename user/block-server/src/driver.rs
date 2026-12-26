//! What a driver for one kind of disk has to do. Everything else is the same for all of them.

use core::fmt;

use protocol::Failure;
use protocol::disk::{BLOCK_SIZE, MAX_BLOCKS, PLACES};

use crate::patience::TIME_LIMIT;

/// How many commands can be in progress at once: one for each place in the buffer, and a flush.
pub const TAGS: usize = PLACES_HERE + 1;

/// [`PLACES`] as a length.
pub(crate) const PLACES_HERE: usize = 8;

const _: () = assert!(PLACES == 8, "both must be the same number");

/// Tells commands apart: a number below [`TAGS`]. No two commands in progress have the same one.
pub type Tag = usize;

/// How many blocks of a [`Memory`] lie next to each other for the device: 4, the most that the
/// root program gives in one piece.
pub const PIECE_BLOCKS: u64 = 4;

/// How many such pieces a [`Memory`] has.
pub(crate) const PIECES: usize = 4;

const _: () = assert!(MAX_BLOCKS == 16, "the pieces must hold one request");

/// Where the device finds the RAM for the blocks of one command. No two tags share any of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    /// The address of each piece, for the device.
    pub(crate) pieces: [u64; PIECES],
}

impl Memory {
    /// Returns the address of a block for the device. `number` counts from the first block of the
    /// command. `None` from 16 on.
    ///
    /// Blocks 0 to 3 lie next to each other, and so do 4 to 7, 8 to 11, and 12 to 15.
    #[must_use]
    pub fn block(self, number: u64) -> Option<u64> {
        let index = usize::try_from(number / PIECE_BLOCKS).ok()?;
        let start = self.pieces.get(index)?;
        start.checked_add(number % PIECE_BLOCKS * BLOCK_SIZE)
    }
}

/// A command for the disk. The blocks exist, there are 1 to 16, and a disk that cannot be written
/// gets no [`Order::Write`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// Copy blocks from the disk into RAM.
    Read {
        /// The number of the first one.
        first: u64,
        /// How many.
        count: u64,
        /// Where they go.
        memory: Memory,
    },
    /// Copy blocks from RAM to the disk.
    Write {
        /// The number of the first one.
        first: u64,
        /// How many.
        count: u64,
        /// Where they are.
        memory: Memory,
    },
    /// Store everything that the cache of the disk holds. Only a disk with a cache gets this, and
    /// no write is in progress then.
    Flush,
}

/// What the server needs to know about a disk that is ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    /// How many blocks it has.
    pub blocks: u64,
    /// Whether it can be written.
    pub is_writable: bool,
    /// Whether it has a cache that must be flushed.
    pub has_cache: bool,
}

/// A command that is not in progress any more: which one, and whether it has worked.
pub type Ended<T> = (Tag, Result<(), T>);

/// What the server itself finds wrong with a disk, for the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The disk has not answered in time.
    TimeOut,
    /// A reset has come between a write and its flush.
    CacheLost,
    /// The disk has not finished its reset in time. It is given up.
    NoReset,
    /// The disk has another size since a reset. It is given up.
    OtherSize,
    /// The root program gives the server no RAM for the device.
    NoMemory(Failure),
}

/// Why a disk does not become ready. `?` turns a trouble into [`NotReady::ThisTime`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotReady<T> {
    /// Only this request fails. The next one begins with a reset and tries again.
    ThisTime(T),
    /// The disk is given up, for example because it is another one now. Every later request that
    /// needs it fails.
    Forever(T),
}

impl<T> From<T> for NotReady<T> {
    fn from(trouble: T) -> Self {
        Self::ThisTime(trouble)
    }
}

/// For what a driver waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Until {
    /// An interrupt.
    Interrupt,
    /// Something of which the device does not tell, so the driver looks at it every 10 ms.
    Change,
}

/// Lets a driver wait while it gets the disk ready.
pub trait Wait {
    /// Waits until the disk may have changed. Returns `false` if the time is over. The driver
    /// then looks at the disk once more, and gives up if it is still not finished.
    ///
    /// It can return `true` without a reason, but not for ever.
    fn wait(&mut self, until: Until) -> bool;
}

/// A disk, seen from the server. It knows commands and tags, but no client, no places and no time.
///
/// # How the server uses it
/// ```text
///            ┌──────────── after any failure of the device ───────────┐
///            ▼                                                        │
/// begin_reset ─► is_reset … ─► get_ready ─► begin, next_ended, check …┘
/// ```
///
/// - **A reset comes first,** and after every doubt. From [`begin_reset`](Self::begin_reset) on
///   until [`is_reset`](Self::is_reset) returns `true`, the device can still use RAM. So neither
///   the server nor the driver touches any RAM that the device knows. All commands in progress are
///   forgotten: [`next_ended`](Self::next_ended) must never name one of them later.
/// - **The server measures all times.** If a command takes too long, it begins a reset.
/// - **Commands can end in any order.** The server never has two of them with the same tag, and
///   so at most [`TAGS`]. If the device can take fewer at once, the driver keeps the others back.
/// - **A driver believes nothing that the device writes.** It compares every number with what it
///   remembers itself. If one cannot be right, it returns an error of its own from `next_ended`.
pub trait Driver {
    /// What can go wrong, for the log. It also has a value for everything in [`Trouble`].
    type Trouble: fmt::Debug + Copy + PartialEq + From<Trouble>;

    /// Tells the device to forget everything, and does not wait. It needs no RAM for that, and
    /// does not switch the device on.
    ///
    /// A device that must not be reset yet, because it is still being switched on, can hold this
    /// back: then [`is_reset`](Self::is_reset) begins the reset as soon as it may.
    ///
    /// # Errors
    /// Whatever keeps the driver from it. Then nothing has changed, and the next request tries it
    /// again.
    fn begin_reset(&mut self) -> Result<(), Self::Trouble>;

    /// Returns whether the reset has ended, so that the device uses no RAM any more. The server
    /// asks every 10 ms.
    fn is_reset(&mut self) -> bool;

    /// Returns how many thousandths of a second a reset may take, together with
    /// [`get_ready`](Self::get_ready). The server asks after `begin_reset`, and allows
    /// [`TIME_LIMIT`] at least and [`LONGEST_START`](crate::LONGEST_START) at most.
    fn time_to_get_ready(&self) -> u32 {
        TIME_LIMIT
    }

    /// Gets a device ready that has ended its reset, and returns what it is like.
    ///
    /// The driver remembers what must stay the same after a reset, and compares it. The server
    /// itself compares only the size.
    ///
    /// # Errors
    /// Whatever keeps the driver from it, and whether trying again can help. See [`NotReady`].
    fn get_ready(&mut self, wait: &mut impl Wait) -> Result<Facts, NotReady<Self::Trouble>>;

    /// Begins a command. `tag` is not in progress. It does not wait, and the command can fail
    /// later.
    ///
    /// # Errors
    /// If the device cannot go on. The server resets it then, as after an error of
    /// [`next_ended`](Self::next_ended).
    fn begin(&mut self, tag: Tag, order: Order) -> Result<(), Self::Trouble>;

    /// Returns a command that has ended since the last call, or `None` if there is no other.
    /// The server calls this after each signal, and before it gives up a command.
    ///
    /// # Errors
    /// If the device has written something that no working device writes. An error of a single
    /// command is not one of these.
    fn next_ended(&mut self) -> Result<Option<Ended<Self::Trouble>>, Self::Trouble>;

    /// Looks whether the device can go on. This may need a slow register. So the server calls it
    /// only if commands are still in progress after a signal, or when their time is over.
    ///
    /// # Errors
    /// If the device has stopped.
    fn check(&mut self) -> Result<(), Self::Trouble>;

    /// Tells the user that something is wrong. The same trouble comes only once in a row.
    fn report(&mut self, trouble: Self::Trouble);
}
