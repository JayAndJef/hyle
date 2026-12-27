//! What the process server needs from the memory server.
//!
//! `docs/design/root.md` describes both sides. As a trait, it also lets the tests of this
//! module run without the real memory server.

use protocol::memory::{Access, Answer, DeviceRange, Limit, Request};
use protocol::{Error, ProgramNumber, pci};

pub use crate::memory::{Fill, ObjectFrames, Others, Outcome};

use crate::machine::{Machine, Place};
use crate::memory::Memory;

/// The memory server, as the process server uses it.
pub trait MemoryServer {
    /// Returns how many Pages of RAM belong to nobody.
    fn free_pages(&self) -> u64;

    /// Returns how many Pages count for the program at a place, without others in its pot. It is
    /// 0 if nothing is left of its memory.
    fn used_pages(&self, place: Place) -> u64;

    /// Returns whether all of this is device memory that the kernel has given to the root
    /// program.
    fn has_device_memory(&self, range: DeviceRange) -> bool;

    /// Makes the program at a place the driver of a PCI device, so that it can have RAM that the
    /// device can use too. Returns whether the device can reach only this RAM. `is_ending` says of
    /// the number of a program whether something is left of it.
    ///
    /// # Errors
    /// Those from number 4 on that `docs/spec/process-server.md` lists for `give_device`. Nothing
    /// has changed then.
    fn give_device(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        number: ProgramNumber,
        device: pci::Place,
        is_ending: impl Fn(u64) -> bool,
    ) -> Result<bool, Error>;

    /// Returns the device of the program at a place, if it has one.
    fn device(&self, place: Place) -> Option<pci::Place>;

    /// Returns whether [`device_is_off`](Self::device_is_off) knows the program with this number.
    fn has_driver(&self, number: u64) -> bool;

    /// Frees all RAM that the device of the program with this number could use. Returns how many
    /// Pages the program had asked for.
    ///
    /// # Errors
    /// Those that `docs/spec/process-server.md` lists for `device_is_off`, but for the first one.
    fn device_is_off(&mut self, machine: &mut impl Machine, number: u64) -> Result<u64, Error>;

    /// Makes the memory of a new program: AddressSpace, stack and CapTable, and chooses the
    /// frames for its Thread and objects. Its whole limit counts for `creator`. Only `init`
    /// has none.
    ///
    /// # Errors
    /// Nothing has changed then.
    /// - [`Error::LimitReached`] if the creator has less left of its own limit.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM.
    fn create(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        limit: Limit,
        creator: Option<Place>,
    ) -> Result<(), Error>;

    /// Makes the memory of a new program like [`create`](Self::create), but in the pot of the
    /// program at `member`.
    ///
    /// # Errors
    /// [`Error::OutOfMemory`] if the pot or the free RAM has no room for it. Nothing has changed
    /// then.
    fn create_here(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        member: Place,
    ) -> Result<(), Error>;

    /// Says that a program in the pot of the one at `first` does not count any more, not even with
    /// its result. Its memory [has ended](Self::end) before.
    fn leave_pot(&mut self, first: Place);

    /// Returns the number of the first Page that [`copy`](Self::copy) copies, or `None` if there is
    /// no program at this place.
    fn first_to_copy(&self, place: Place) -> Option<u64>;

    /// Copies the next Pages of `source` into `target`, a copy in the same pot, from the Page with
    /// this number on. Returns the number from which to go on, or `None` if nothing is left. This
    /// takes about as long as one step of [`end`](Self::end).
    ///
    /// # Errors
    /// Those that `docs/spec/copies.md` lists for memory. Nothing has been copied then.
    fn copy(
        &mut self,
        machine: &mut impl Machine,
        target: Place,
        source: Place,
        start: u64,
    ) -> Result<Option<u64>, Error>;

    /// Does the next step of emptying a program that is replaced. Returns whether nothing is left
    /// but what every program has, and what others share with it. Its Thread and its objects have
    /// been destroyed.
    #[must_use = "the program is only empty if this returns `true`"]
    fn strip(&mut self, machine: &mut impl Machine, place: Place) -> bool;

    /// Moves the memory and the objects of the new program at `from` to `place`, after
    /// [`strip`](Self::strip) has returned `true` for that. Nothing is left at `from`. Returns
    /// `None` if there is no program at one of the places.
    fn adopt(&mut self, machine: &mut impl Machine, place: Place, from: Place) -> Option<()>;

    /// Counts this many Pages less for the programs that `creator` has created.
    fn count_less(&mut self, creator: Place, pages: u64);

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

    /// Does the next step of ending a program: ends its shares, or frees some of its memory.
    /// Returns whether nothing is left of it. Until then, it has to be called again.
    ///
    /// Its Thread and objects have been destroyed before, with [`Machine::clear`] on both
    /// [`object_frames`](Self::object_frames). One step frees at most
    /// [`PAGES_PER_STEP`](crate::memory::PAGES_PER_STEP) Pages.
    #[must_use = "the program is only gone if this returns `true`"]
    fn end(&mut self, machine: &mut impl Machine, place: Place) -> bool;
}

/// Every function is the one of [`Memory`] with the same name.
impl MemoryServer for Memory<'_> {
    fn free_pages(&self) -> u64 {
        self.free_pages()
    }

    fn used_pages(&self, place: Place) -> u64 {
        self.used_pages(place)
    }

    fn has_device_memory(&self, range: DeviceRange) -> bool {
        self.has_device_memory(range)
    }

    fn give_device(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        number: ProgramNumber,
        device: pci::Place,
        is_ending: impl Fn(u64) -> bool,
    ) -> Result<bool, Error> {
        self.give_device(machine, place, number, device, is_ending)
    }

    fn device(&self, place: Place) -> Option<pci::Place> {
        self.device(place)
    }

    fn has_driver(&self, number: u64) -> bool {
        self.has_driver(number)
    }

    fn device_is_off(&mut self, machine: &mut impl Machine, number: u64) -> Result<u64, Error> {
        self.device_is_off(machine, number)
    }

    fn create(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        limit: Limit,
        creator: Option<Place>,
    ) -> Result<(), Error> {
        self.create(machine, place, limit, creator)
    }

    fn create_here(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        member: Place,
    ) -> Result<(), Error> {
        self.create_here(machine, place, member)
    }

    fn leave_pot(&mut self, first: Place) {
        self.leave_pot(first);
    }

    fn first_to_copy(&self, place: Place) -> Option<u64> {
        self.first_to_copy(place)
    }

    fn copy(
        &mut self,
        machine: &mut impl Machine,
        target: Place,
        source: Place,
        start: u64,
    ) -> Result<Option<u64>, Error> {
        self.copy(machine, target, source, start)
    }

    fn strip(&mut self, machine: &mut impl Machine, place: Place) -> bool {
        self.strip(machine, place)
    }

    fn adopt(&mut self, machine: &mut impl Machine, place: Place, from: Place) -> Option<()> {
        self.adopt(machine, place, from)
    }

    fn count_less(&mut self, creator: Place, pages: u64) {
        self.count_less(creator, pages);
    }

    fn add_archive(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        pages: u32,
    ) -> Result<(), Error> {
        self.add_archive(machine, place, pages)
    }

    fn object_frames(&self, place: Place) -> Option<ObjectFrames> {
        self.object_frames(place)
    }

    fn fill(
        &mut self,
        machine: &mut impl Machine,
        target: Place,
        source: Place,
        fill: Fill,
    ) -> Result<(), Error> {
        self.fill(machine, target, source, fill)
    }

    fn request(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        request: Request,
        others: &impl Others,
    ) -> Result<Answer, Error> {
        self.request(machine, place, request, others)
    }

    fn fault(
        &mut self,
        machine: &mut impl Machine,
        place: Place,
        address: u64,
        access: Access,
    ) -> Outcome {
        self.fault(machine, place, address, access)
    }

    fn end(&mut self, machine: &mut impl Machine, place: Place) -> bool {
        self.end(machine, place)
    }
}
