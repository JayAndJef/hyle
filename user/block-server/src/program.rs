//! What the programs of all disk servers do in the same way: making the capabilities, receiving
//! requests, and ending.
//!
//! ```text
//! let (parts, patience) = Parts::new(root, interrupt)?;
//! let disk = Disk::new(MyDriver::new(…), patience);
//! // Now it can call `disk.reset()`, or `disk.ready()`.
//! let end = parts.serve(disk);
//! ```

use abi::SlotName;
use protocol::programs::INTERRUPT_SLOTS;
use protocol::{Error, Failure, Name, disk as blocks};
use runtime::calls::SystemCalls;
use runtime::kernel;
use runtime::root::Root;
use runtime::server::{Loop, Slots};
use runtime::slots::FreeSlots;

use crate::disk::Disk;
use crate::driver::Driver;
use crate::patience::Patience;
use crate::server::BlockServer;
use crate::signals::{ALARM, GONE, INTERRUPT, Signals};

/// The slot of the interrupt.
const INTERRUPT_SLOT: SlotName = {
    let [first, ..] = INTERRUPT_SLOTS;
    first
};

/// The Notification of the program, and the counter of the processor.
#[derive(Debug)]
pub struct Kernel {
    /// The slot of the Notification.
    notification: SlotName,
    /// The number of the interrupt.
    interrupt: u64,
}

impl Signals for Kernel {
    fn wait(&mut self) -> Option<u64> {
        kernel::wait(self.notification).ok()
    }

    fn acknowledge(&mut self) {
        // `serve` has connected this interrupt, so it does not fail.
        let _ = kernel::acknowledge(INTERRUPT_SLOT, self.interrupt);
    }

    fn counter(&mut self) -> u64 {
        kernel::read_counter()
    }

    fn rest(&mut self) {
        kernel::yield_now();
    }
}

/// Why a disk server ends. `docs/spec/disk.md` says what `init` makes of the codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// It has done what it should.
    Done,
    /// The disk has not finished a reset in time. The log has the reason already.
    NoAnswer,
    /// The disk has nothing for Hyle, or the server cannot use it. The log has the reason already.
    Unusable,
    /// The root program has refused something, or has taken the Endpoint back.
    Refused(Failure),
    /// The kernel does not let this program use the interrupt.
    NoInterrupt(abi::Error),
}

impl End {
    /// Returns the code for the end of the program.
    #[must_use]
    pub const fn code(self) -> u64 {
        match self {
            Self::Done => 0,
            Self::NoAnswer => 1,
            Self::Unusable => 2,
            Self::Refused(_) | Self::NoInterrupt(_) => 3,
        }
    }
}

impl<F: Into<Failure>> From<F> for End {
    fn from(failure: F) -> Self {
        Self::Refused(failure.into())
    }
}

/// The capabilities that the program needs besides those of its [`Patience`].
#[derive(Debug)]
pub struct Parts {
    /// The root program.
    root: Root,
    /// The slots that are still free.
    slots: FreeSlots,
    /// The number of the interrupt.
    interrupt: u64,
    /// The Notification.
    notification: SlotName,
    /// The same, with the badge [`GONE`].
    gone: SlotName,
}

impl Parts {
    /// Makes them. `interrupt` is the number of the interrupt, which this does not use yet.
    ///
    /// From here on, the program hears of the end of `clock`, so it can wait for the disk.
    ///
    /// # Errors
    /// [`End::Refused`].
    pub fn new(root: Root, interrupt: u64) -> Result<(Self, Patience<Kernel>), End> {
        let mut slots = FreeSlots::new();
        let notification = root.make_notification(&mut slots)?;
        let gone = with_badge(notification, GONE, &mut slots)?;
        let alarm = with_badge(notification, ALARM, &mut slots)?;
        let clock = slots.take().ok_or(Error::LimitReached)?;
        root.listen(gone)?;
        let signals = Kernel {
            notification,
            interrupt,
        };
        let patience = Patience::new(root, signals, root.clock_rate()?, clock, alarm);
        let parts = Self {
            root,
            slots,
            interrupt,
            notification,
            gone,
        };
        Ok((parts, patience))
    }

    /// Connects the interrupt with the Notification. Without it, the program can only reset the
    /// disk. A program that calls [`Disk::ready`] before [`serve`](Self::serve) needs it earlier.
    ///
    /// # Errors
    /// [`End::Refused`], and [`End::NoInterrupt`].
    pub fn connect_interrupt(&mut self) -> Result<(), End> {
        let badged = with_badge(self.notification, INTERRUPT, &mut self.slots)?;
        kernel::bind(INTERRUPT_SLOT, self.interrupt, badged.raw()).map_err(End::NoInterrupt)
    }

    /// Offers `disk`, and receives requests until that fails. Returns the reason. The interrupt
    /// is connected.
    ///
    /// If the disk is not ready yet, the first request that needs it changes that.
    #[must_use]
    pub fn serve<D: Driver>(self, disk: Disk<D, Kernel>) -> End {
        match self.receive(disk) {
            Ok(end) | Err(end) => end,
        }
    }

    /// Does the same as [`serve`](Self::serve).
    fn receive<D: Driver>(mut self, disk: Disk<D, Kernel>) -> Result<End, End> {
        // One for the request that waits for the disk, and one for the next message. A client has
        // only one request that waits, and a new client gets the place of the old one.
        let replies = [
            self.root.make_reply(&mut self.slots)?,
            self.root.make_reply(&mut self.slots)?,
        ];
        let mut server = BlockServer::new(self.root, self.gone, disk)?;
        let name = Name::new(blocks::SERVICE).ok_or(Error::NotFound)?;
        let endpoint = self.root.offer(name, &mut self.slots)?;
        let slots = Slots {
            endpoint,
            replies,
            notification: Some(self.notification),
            // None of its requests brings a capability.
            target: None,
        };
        Loop::new(slots).run(&mut server, &mut SystemCalls);
        // The Endpoint is gone, which happens only if the root program takes it back.
        Ok(Error::Gone.into())
    }
}

/// Returns a new capability for the Notification, with this badge.
fn with_badge(notification: SlotName, badge: u64, slots: &mut FreeSlots) -> Result<SlotName, End> {
    let slot = slots.take().ok_or(Error::LimitReached)?;
    let rights = abi::rights::WRITE;
    // The Notification is new, and the slot is empty.
    kernel::copy(notification, slot, rights, badge).map_err(|_| Error::NotAllowed)?;
    Ok(slot)
}
