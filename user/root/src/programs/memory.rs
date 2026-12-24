//! What the process server needs from the memory server.
//!
//! `docs/design/root.md` describes both sides. As a trait, it also lets the tests of this
//! module run without the real memory server.

use protocol::Error;
use protocol::memory::{Access, Answer, Limit, Request};
use protocol::programs::{FillRange, SourceAddress};

use crate::machine::{Frame, Machine, Place};

/// What is copied into a new program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fill {
    /// The range in the new program.
    pub target: FillRange,
    /// Where the Pages start in the other program. There are as many as in the range.
    pub source: SourceAddress,
    /// What the new program may do with the range.
    pub access: Access,
}

/// What only the process server knows.
pub trait Others {
    /// Returns the place of the program with this number, if it runs and `caller` may share
    /// memory with it: if it is a client or a server of `caller`, or created by it.
    fn find(&self, caller: Place, program: u64) -> Option<Place>;
}

/// What happens to a program after a page fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Outcome {
    /// It has got the Page and goes on.
    Continue,
    /// The access was forbidden, or there was no Page left to give. The process server has
    /// to end the program.
    Crashed,
}

/// The two frames of a program whose objects the process server makes and destroys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectFrames {
    /// For its Thread.
    pub thread: Frame,
    /// For its Endpoint, Notifications and Replies.
    pub objects: Frame,
}

/// The memory server, as the process server uses it.
pub trait MemoryServer {
    /// Returns how many Pages of RAM belong to nobody. At the start, this is the limit of
    /// `init`.
    fn free_pages(&self) -> u64;

    /// Makes the memory of a new program: AddressSpace, stack and CapTable, and chooses the
    /// frames for its Thread and objects.
    ///
    /// # Errors
    /// [`Error::OutOfMemory`] if there is not enough free RAM. Nothing has changed then.
    fn create(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        limit: Limit,
    ) -> Result<(), Error>;

    /// Gives a program the archive, which has this many Pages. Only `init` gets it, right
    /// after [`create`](Self::create).
    ///
    /// # Errors
    /// - [`Error::LimitReached`] if the program would exceed its limit.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM.
    fn add_archive(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        pages: u32,
    ) -> Result<(), Error>;

    /// Returns the frames for the Thread and the objects of a program, or `None` if there is
    /// no program at this place.
    fn object_frames(&self, place: Place) -> Option<ObjectFrames>;

    /// Copies Pages of `source` into `target`, a new program that `source` has created.
    ///
    /// # Errors
    /// Those from number 5 on that `docs/spec/process-server.md` lists for `fill`. Nothing
    /// has changed then.
    fn fill(
        &mut self,
        machine: &mut impl Machine,
        target: Place,
        source: Place,
        fill: Fill,
    ) -> Result<(), Error>;

    /// Carries out a request of protocol 1.
    ///
    /// # Errors
    /// Those that `docs/spec/memory-server.md` lists for the operation.
    fn request(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        request: Request,
        others: &impl Others,
    ) -> Result<Answer, Error>;

    /// Supplies the Page that a program has tried to use, or says that it may not.
    ///
    /// `address` can be any number. `access` is [`Access::Read`] for a read,
    /// [`Access::ReadWrite`] for a write, and [`Access::ReadExecute`] for an instruction.
    fn fault(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        address: u64,
        access: Access,
    ) -> Outcome;

    /// Ends the shares of a program and frees its memory. Its Thread and objects have been
    /// destroyed before, with [`Machine::clear`] on both
    /// [`object_frames`](Self::object_frames).
    fn end(&mut self, machine: &mut impl Machine, place: Place);
}
