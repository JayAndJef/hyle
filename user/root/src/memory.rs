//! The memory server: ranges, PageTables, shares, limits and page faults.
//!
//! `docs/spec/memory-server.md` specifies what programs see, and `docs/design/root.md`
//! explains how it works. [`Memory`] decides, and a [`Machine`] carries it out.
#![expect(
    clippy::todo,
    dead_code,
    unused_variables,
    reason = "only the signatures exist yet, for the module that uses them"
)]

use protocol::Error;
use protocol::memory::{Access, Answer, Limit, Request};
use protocol::programs::{FillRange, SourceAddress};

use crate::machine::{Frame, Machine, Place};

/// What is copied into a new program: the arguments of
/// [`Request::Fill`](protocol::programs::Request::Fill) without the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fill {
    /// The range in the new program.
    pub target: FillRange,
    /// Where the Pages start in the other program. There are as many as in the range.
    pub source: SourceAddress,
    /// What the new program may do with the range.
    pub access: Access,
}

/// What only the module for programs knows.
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
    /// The access was forbidden, or there was no Page left to give. The program has
    /// crashed, and still has to be ended.
    Crashed,
}

/// The two frames of a program whose objects the module for programs makes. They belong
/// to the program from [`Memory::create`] to [`Memory::end`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectFrames {
    /// For its Thread, which has 2,048 or 4,096 bytes.
    pub thread: Frame,
    /// For its Endpoint, Notifications and Replies.
    pub objects: Frame,
}

/// What the memory server knows about one program.
#[derive(Clone, Debug)]
pub struct Program {}

impl Program {
    /// A place without a program.
    pub const EMPTY: Self = Self {};
}

/// The space in which [`Memory`] keeps its notes. What it holds at first does not matter.
#[derive(Debug)]
pub struct Storage<'a> {
    /// One for each place.
    pub programs: &'a mut [Program],
}

/// Everything that the memory server knows.
#[derive(Debug)]
pub struct Memory<'a> {
    /// What it knows about each program.
    programs: &'a mut [Program],
}

impl<'a> Memory<'a> {
    /// Starts with all chunks free and no program. Returns `None` if the parts of the
    /// storage do not have the right sizes.
    pub fn new(storage: Storage<'a>) -> Option<Self> {
        todo!()
    }

    /// Returns how many Pages of RAM belong to nobody. At the start, this is the limit of
    /// `init`.
    pub fn free_pages(&self) -> u64 {
        todo!()
    }

    /// Makes the memory of a new program: AddressSpace, CapTable, stack, and the frames for
    /// its Thread and objects.
    ///
    /// # Errors
    /// - [`Error::AlreadyExists`] if there is a program at this place.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM.
    pub fn create(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        limit: Limit,
    ) -> Result<(), Error> {
        todo!()
    }

    /// Gives a program the archive, which has this many Pages. Only `init` gets it, right
    /// after [`create`](Self::create).
    ///
    /// # Errors
    /// - [`Error::NotFound`] if there is no program at this place.
    /// - [`Error::AlreadyExists`] if it has the archive already.
    /// - [`Error::LimitReached`] if the program would exceed its limit.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM.
    pub fn add_archive(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        pages: u32,
    ) -> Result<(), Error> {
        todo!()
    }

    /// Returns the frames for the Thread and the objects of a program, or `None` if there is
    /// no program at this place.
    pub fn object_frames(&self, place: Place) -> Option<ObjectFrames> {
        todo!()
    }

    /// Makes a range in `target` and copies Pages of `source` into it. The caller has
    /// checked that `target` is a new program and was created by `source`.
    ///
    /// # Errors
    /// Those from number 5 on that `docs/spec/process-server.md` lists for `fill`.
    pub fn fill(
        &mut self,
        machine: &mut impl Machine,
        target: Place,
        source: Place,
        fill: Fill,
    ) -> Result<(), Error> {
        todo!()
    }

    /// Carries out a request of protocol 1 from the program at `place`.
    ///
    /// # Errors
    /// Those that `docs/spec/memory-server.md` lists for the operation.
    pub fn request(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        request: Request,
        others: &impl Others,
    ) -> Result<Answer, Error> {
        todo!()
    }

    /// Supplies the Page that a program has tried to use, or says that it may not.
    ///
    /// `address` can be any number. `access` is [`Access::Read`] for a read,
    /// [`Access::ReadWrite`] for a write, and [`Access::ReadExecute`] for an instruction.
    pub fn fault(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        address: u64,
        access: Access,
    ) -> Outcome {
        todo!()
    }

    /// Ends the shares of a program and frees all its memory. Does nothing if there is no
    /// program at this place.
    ///
    /// Before this, the caller has destroyed the Thread and the objects with
    /// [`Machine::clear`] on both [`object_frames`](Self::object_frames). This function only
    /// frees those two.
    pub fn end(&mut self, machine: &mut impl Machine, place: Place) {
        todo!()
    }
}
