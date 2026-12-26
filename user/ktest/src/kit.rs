//! Makes objects for one test, and takes all of them back at its end.
#![expect(
    clippy::missing_panics_doc,
    clippy::panic,
    reason = "a test fails by panicking"
)]

use abi::{BootInfo, Error, SlotName, object, rights};

use crate::kernel;

/// This program's CapTable.
pub const TABLE: SlotName = SlotName::own(BootInfo::TABLE);
/// This program's first Thread.
pub const MAIN: SlotName = SlotName::own(BootInfo::THREAD);
/// This program's address space.
pub const SPACE: SlotName = SlotName::own(BootInfo::ADDRESS_SPACE);
/// The priority of the first Thread, and of most others in these tests.
pub const HIGHEST: u64 = 63;
/// The access of variables and stacks.
pub const DATA: u64 = rights::READ | rights::WRITE;
/// The size of a Page.
pub const PAGE: u64 = 4096;

/// The RAM of every object here.
pub const UNTYPED: SlotName = SlotName::own(BootInfo::FIRST_UNTYPED);

/// Hands out slots and addresses that nothing uses yet.
pub struct Kit {
    /// The next free slot.
    slot: u32,
    /// The next free address. It lies in a part of the address space where boot
    /// made no PageTable.
    address: u64,
    /// The Threads made by [`Kit::thread`], as far as they are filled in.
    threads: [Option<SlotName>; 12],
}

impl Default for Kit {
    fn default() -> Self {
        Self::new()
    }
}

impl Kit {
    /// Starts without any object.
    pub const fn new() -> Self {
        Self {
            slot: 600,
            address: 0x200_0000_0000,
            threads: [None; 12],
        }
    }

    /// Returns an empty slot.
    pub const fn slot(&mut self) -> SlotName {
        self.slot += 1;
        SlotName::own(self.slot)
    }

    /// Returns the slot that the next object gets.
    pub const fn next_slot(&self) -> SlotName {
        SlotName::own(self.slot + 1)
    }

    /// Makes one object.
    pub fn object(&mut self, kind: u64, size: u64) -> SlotName {
        self.object_from(UNTYPED, kind, size)
    }

    /// Makes one object from the Untyped in the slot `source`.
    pub fn object_from(&mut self, source: SlotName, kind: u64, size: u64) -> SlotName {
        let slot = self.slot();
        assert_eq!(kernel::retype(source, kind, size, 1, slot), Ok(()));
        slot
    }

    /// Returns an address for `pages` Pages, with an unmapped one before it.
    pub const fn address(&mut self, pages: u64) -> u64 {
        let start = self.address + PAGE;
        self.address = start + pages * PAGE;
        start
    }

    /// Maps a Page, and adds the PageTables that are missing.
    pub fn map(&mut self, page: SlotName, space: SlotName, address: u64, access: u64) {
        for _ in 0..4 {
            match kernel::map_page(page, space, address, access) {
                Err(Error::NoPageTable) => {
                    let table = self.object(object::PAGE_TABLE, 0);
                    assert_eq!(kernel::map_table(table, space, address), Ok(()));
                }
                result => {
                    assert_eq!(result, Ok(()));
                    return;
                }
            }
        }
        panic!("no address needs more than three PageTables");
    }

    /// Makes a Page and maps it in this program. Returns its slot and address.
    pub fn page(&mut self) -> (SlotName, u64) {
        let page = self.object(object::PAGE, 0);
        let address = self.address(1);
        self.map(page, SPACE, address, DATA);
        (page, address)
    }

    /// Makes a Thread of this program with a stack of 16 KiB. It is Stopped, and
    /// starts with `entry(argument)`. The Thread gets the next slot.
    pub fn thread(
        &mut self,
        priority: u64,
        entry: extern "C" fn(u64) -> !,
        argument: u64,
    ) -> SlotName {
        self.thread_from(UNTYPED, 0, priority, entry, argument)
    }

    /// Makes a Thread like [`Kit::thread`], but from the Untyped in the slot `source`,
    /// and with the size that `retype` gets. 12 stands for 4,096 bytes.
    pub fn thread_from(
        &mut self,
        source: SlotName,
        size: u64,
        priority: u64,
        entry: extern "C" fn(u64) -> !,
        argument: u64,
    ) -> SlotName {
        const PAGES: u64 = 4;
        let thread = self.object_from(source, object::THREAD, size);
        let stack = self.address(PAGES);
        for page in 0..PAGES {
            let slot = self.object(object::PAGE, 0);
            self.map(slot, SPACE, stack + page * PAGE, DATA);
        }
        assert_eq!(kernel::attach(thread, 1, TABLE), Ok(()));
        assert_eq!(kernel::attach(thread, 2, SPACE), Ok(()));
        // A function expects the stack as `call` leaves it: a multiple of 16
        // minus the 8 bytes of the return address.
        let top = stack + PAGES * PAGE - 8;
        let entry = entry as *const () as u64;
        assert_eq!(kernel::set_registers(thread, entry, top, argument), Ok(()));
        assert_eq!(kernel::set_priority(thread, priority), Ok(()));
        let place = self.threads.iter_mut().find(|place| place.is_none());
        if let Some(place) = place {
            *place = Some(thread);
        }
        thread
    }

    /// Takes back every object, which also ends the Threads and mappings.
    ///
    /// Taking back so many objects can take longer than a turn. A Thread that runs
    /// in between can have lost its stack already, and would cause a fault. So the
    /// Threads are stopped first.
    pub fn finish(self) {
        for thread in self.threads.into_iter().flatten() {
            // A test may have deleted or moved it.
            let _ = kernel::stop(thread);
        }
        assert_eq!(kernel::revoke(UNTYPED), Ok(()));
    }
}

/// Reports whether a Thread is Stopped. Changes its registers if it is.
pub fn is_stopped(thread: SlotName) -> bool {
    match kernel::set_registers(thread, 0, 0, 0) {
        Ok(()) => true,
        Err(Error::NotStopped) => false,
        Err(error) => panic!("unexpected error {error:?}"),
    }
}
