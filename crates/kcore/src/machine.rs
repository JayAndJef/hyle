//! What the core knows about the processor: plain numbers that the `kernel`
//! crate hands over at boot.
//!
//! The core writes page table entries and saved registers, but contains no
//! format of its own. So it stays the same for every kind of processor, and
//! tests can use any format.

use crate::addr::PhysAddr;
use crate::cap::{Rights, ThreadSize};
use crate::device::INTERRUPTS;
use crate::iommu::IommuFormat;
use crate::paging::Level;

/// How many words of registers a Thread holds.
pub const REGISTERS: usize = 24;

/// How many bytes of vector registers a Thread of 4,096 bytes has room for. The
/// buffer that the kernel and the core exchange has this size.
pub const VECTOR_BYTES: usize = 3456;

/// The same for a Thread of 2,048 bytes.
const SMALL_VECTOR_BYTES: usize = 1408;

/// The first address that programs cannot use.
///
/// The last Page below `0x8000_0000_0000` is left out, because a `syscall`
/// instruction at its very end would make the processor return to an address
/// that does not exist.
pub const PROGRAM_END: u64 = 0x7fff_ffff_f000;

/// The bits of an entry that hold the address of a Page or PageTable.
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

/// What the processor wants its tables and registers to look like.
#[derive(Clone, Copy, Debug)]
pub struct Machine {
    /// How page table entries look that the processor reads.
    pub tables: TableFormat,
    /// How those look that an IOMMU reads. Programs can make DeviceSpaces without one too.
    pub device_tables: DeviceFormat,
    /// What the core must know about the IOMMUs. `None` if the kernel does not use them.
    pub iommu: Option<IommuFormat>,
    /// Where the kernel saves which register.
    pub registers: RegisterFormat,
    /// How the processor saves its registers for floating point and vectors.
    pub vectors: VectorFormat,
    /// How often the kernel's clock ticks in one second: from 10,000 to 10,000 million.
    pub ticks_per_second: u64,
    /// The length of a turn, in ticks of this clock.
    pub turn: u64,
    /// The address to which a device writes to send an interrupt as a message.
    pub message_address: u64,
    /// The value that it would write for interrupt 0. That of interrupt `n` is `n`
    /// more.
    pub first_vector: u64,
    /// Whether the kernel can protect others from untrusted programs on this processor. See
    /// [`Facts::protection`](crate::processor::Facts::protection).
    pub can_protect: bool,
}

/// The bits of page table entries besides the address, which uses bits 12 to 51.
#[derive(Clone, Copy, Debug)]
pub struct TableFormat {
    /// For an entry that leads to a PageTable.
    pub table: u64,
    /// For an entry that maps a Page: readable, plus 1 for writable, plus 2 for
    /// executable.
    pub pages: [u64; 4],
    /// Added to an entry that maps a Page of device memory, so that every access
    /// reaches the device.
    pub device: u64,
    /// Added instead of `device` if the processor may collect writes before it sends
    /// them to the device.
    pub combine: u64,
    /// Bits that the processor sets by itself.
    pub set_by_processor: u64,
    /// The entries for the kernel that every AddressSpace gets: position, from
    /// 256 to 511, and value. A value of 0 marks an unused place in this list.
    pub kernel: [(usize, u64); 8],
}

/// The bits of page table entries that an IOMMU reads, besides the address, which uses the
/// same bits as for the processor. An IOMMU never changes an entry.
#[derive(Clone, Copy, Debug)]
pub struct DeviceFormat {
    /// For an entry that leads to a table of level 1, 2 or 3, in this order. Some IOMMUs
    /// want to read the level there.
    pub tables: [u64; 3],
    /// For every entry that maps a Page.
    pub page: u64,
    /// Added if the device may read the Page.
    pub read: u64,
    /// Added if it may write to it.
    pub write: u64,
}

/// Where the kernel puts which register.
#[derive(Clone, Copy, Debug)]
pub struct RegisterFormat {
    /// The registers of a new Thread.
    pub initial: [u64; REGISTERS],
    /// The position of the address of the next instruction.
    pub instruction: usize,
    /// The position of the stack pointer.
    pub stack: usize,
    /// The position of the number of a call, which also takes its result.
    pub number: usize,
    /// The positions of the five arguments of a call. The first is also the
    /// argument of `set_registers`.
    pub arguments: [usize; 5],
    /// The position of the badge of a message that arrives, or of the signals.
    pub badge: usize,
    /// The position of the label of a message.
    pub label: usize,
    /// The positions of the four words of a message.
    pub words: [usize; 4],
    /// The position of the slot name of a capability to send.
    pub capability: usize,
    /// The position of the slot name for a capability that arrives.
    pub target: usize,
    /// The position of the slot name of the Reply, for calls that receive.
    pub reply: usize,
    /// The position of what has arrived: the bits in [`abi::arrived`]. Before a call
    /// that receives, it holds the slot name of the Notification.
    pub arrived: usize,
    /// The length of the instruction that makes a call.
    pub call_length: u64,
}

/// How the processor saves its vector registers. The core only copies the bytes and
/// never learns what they mean.
#[derive(Clone, Copy, Debug)]
pub struct VectorFormat {
    /// How many bytes they take in a Thread of 2,048 bytes: a multiple of 8.
    pub small: usize,
    /// How many bytes they take in a Thread of 4,096 bytes: a multiple of 8, or 0 if
    /// there are no such Threads.
    pub large: usize,
    /// The first values: words that are not 0, by their position. Every other byte
    /// of a new Thread's vector registers is 0.
    pub initial: [(usize, u64); 2],
}

impl VectorFormat {
    /// Returns how many bytes a Thread of this size saves.
    pub(crate) const fn bytes(&self, size: ThreadSize) -> usize {
        match size {
            ThreadSize::Small => self.small,
            ThreadSize::Large => self.large,
        }
    }

    /// Stops the kernel if a number cannot be right.
    ///
    /// # Panics
    /// If a size is not a multiple of 8 or does not fit in its Thread, if a large
    /// Thread would save less than a small one, or if a first value lies outside of
    /// what both save.
    fn assert_valid(&self) {
        let is_small_right = self.small.is_multiple_of(8) && self.small <= SMALL_VECTOR_BYTES;
        assert!(
            is_small_right,
            "a small Thread cannot save {} bytes",
            self.small
        );
        let is_large_right =
            self.large.is_multiple_of(8) && self.large >= self.small && self.large <= VECTOR_BYTES;
        assert!(
            self.large == 0 || is_large_right,
            "a large Thread cannot save {} bytes",
            self.large
        );
        for (position, _) in self.initial {
            assert!(
                position < self.small / 8,
                "word {position} is not in the vector registers"
            );
        }
    }
}

impl Machine {
    /// Reports whether a clock can tick this often in one second: at least 10,000 times,
    /// so that a turn of 10 ms is not a rough guess, and at most 10,000 million times. With
    /// that, 64 bits are enough for 58 years.
    #[must_use]
    pub const fn is_speed_possible(per_second: u64) -> bool {
        10_000 <= per_second && per_second <= 10_000_000_000
    }

    /// Stops the kernel if a number cannot be right.
    ///
    /// # Panics
    /// If a position is out of range, if a format uses bits of the address, if the
    /// vector registers do not fit in a Thread, if the clock has an impossible speed, if
    /// a turn has no length, or if the value for an interrupt does not fit in 64 bits.
    pub(crate) fn assert_valid(&self) {
        let registers = &self.registers;
        for position in [
            registers.instruction,
            registers.stack,
            registers.number,
            registers.badge,
            registers.label,
            registers.capability,
            registers.target,
            registers.reply,
            registers.arrived,
        ] {
            assert!(position < REGISTERS, "no register has position {position}");
        }
        for position in registers.arguments {
            assert!(position < REGISTERS, "no register has position {position}");
        }
        for position in registers.words {
            assert!(position < REGISTERS, "no register has position {position}");
        }
        let tables = &self.tables;
        for (position, value) in tables.kernel {
            assert!(
                value == 0 || (256..512).contains(&position),
                "entry {position} is not one for the kernel"
            );
        }
        let [read, write, execute, both] = tables.pages;
        let pages = read | write | execute | both | tables.device | tables.combine;
        let bits = tables.table | tables.set_by_processor | pages;
        assert!(bits & ADDRESS == 0, "{bits:#x} overlaps the address");
        self.device_tables.assert_valid();
        self.vectors.assert_valid();
        assert!(
            Self::is_speed_possible(self.ticks_per_second),
            "no clock ticks {} times per second",
            self.ticks_per_second
        );
        assert!(self.turn > 0, "a turn needs a length");
        assert!(
            self.first_vector.checked_add(INTERRUPTS).is_some(),
            "the values for interrupts are too large"
        );
    }
}

impl TableFormat {
    /// Returns the entry that leads to the PageTable at `table`.
    pub(crate) const fn table_entry(&self, table: PhysAddr) -> u64 {
        table.raw() | self.table
    }

    /// Returns the entry that maps the Page at `page` with this access. Reading
    /// is always allowed, because the processor has no Pages without it. `device`
    /// says whether this is device memory. [`TableFormat::combining_entry`] is the
    /// other way to map that.
    pub(crate) const fn page_entry(&self, page: PhysAddr, access: Rights, device: bool) -> u64 {
        let [read, write, execute, both] = self.pages;
        let bits = match (access.write, access.extra) {
            (false, false) => read,
            (true, false) => write,
            (false, true) => execute,
            (true, true) => both,
        };
        let caching = if device { self.device } else { 0 };
        page.raw() | bits | caching
    }

    /// Returns the entry that maps the Page of device memory at `page`, so that the
    /// processor may collect writes.
    pub(crate) const fn combining_entry(&self, page: PhysAddr, access: Rights) -> u64 {
        self.page_entry(page, access, false) | self.combine
    }

    /// Reports whether two entries are equal, apart from the bits that the
    /// processor sets by itself.
    pub(crate) const fn same_entry(&self, one: u64, other: u64) -> bool {
        (one ^ other) & !self.set_by_processor == 0
    }

    /// Returns what entry `index` of the kernel's half of every AddressSpace
    /// must hold, or 0 if it is not in the list.
    pub(crate) fn kernel_entry(&self, index: usize) -> u64 {
        let mut found = 0;
        for (position, value) in self.kernel {
            if position == index && value != 0 {
                found = value;
            }
        }
        found
    }
}

impl DeviceFormat {
    /// Returns the entry that leads to the PageTable at `table`. `level` is that of the
    /// table which this entry is in. In one of level 1, no entry leads to a table.
    pub(crate) const fn table_entry(&self, table: PhysAddr, level: Level) -> u64 {
        let [one, two, three] = self.tables;
        let bits = match level {
            Level::One => 0,
            Level::Two => one,
            Level::Three => two,
            Level::Four => three,
        };
        table.raw() | bits
    }

    /// Returns the entry that maps the Page at `page`. A device cannot execute anything, so
    /// only Read and Write count.
    pub(crate) const fn page_entry(&self, page: PhysAddr, access: Rights) -> u64 {
        let read = if access.read { self.read } else { 0 };
        let write = if access.write { self.write } else { 0 };
        page.raw() | self.page | read | write
    }

    /// Stops the kernel if a number cannot be right.
    ///
    /// # Panics
    /// If the format uses bits of the address, or if an entry could be 0, which stands for
    /// an empty one.
    fn assert_valid(&self) {
        let [one, two, three] = self.tables;
        let bits = one | two | three | self.page | self.read | self.write;
        assert!(
            bits & ADDRESS == 0,
            "{bits:#x} for IOMMUs overlaps the address"
        );
        let is_used = one != 0 && two != 0 && three != 0 && self.page != 0;
        assert!(is_used, "an entry for IOMMUs could look like an empty one");
    }
}

/// Returns the address of the Page or PageTable that an entry leads to.
pub(crate) const fn target(entry: u64) -> PhysAddr {
    PhysAddr::new(entry & ADDRESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::MACHINE;

    /// Checks `MACHINE` after `change`.
    fn check(change: impl FnOnce(&mut Machine)) {
        let mut machine = MACHINE;
        change(&mut machine);
        machine.assert_valid();
    }

    #[test]
    fn unused_places_in_the_list_can_have_any_position() {
        check(|machine| machine.tables.kernel[7] = (3, 0));
        check(|machine| machine.tables.kernel[7] = (511, 1));
    }

    #[test]
    #[should_panic(expected = "no register has position 24")]
    fn a_position_past_the_registers_is_refused() {
        check(|machine| machine.registers.stack = 24);
    }

    #[test]
    #[should_panic(expected = "no register has position 99")]
    fn an_argument_past_the_registers_is_refused() {
        check(|machine| machine.registers.arguments[4] = 99);
    }

    #[test]
    #[should_panic(expected = "no register has position 25")]
    fn a_word_past_the_registers_is_refused() {
        check(|machine| machine.registers.words[3] = 25);
    }

    #[test]
    #[should_panic(expected = "no register has position 26")]
    fn a_place_for_a_slot_name_past_the_registers_is_refused() {
        check(|machine| machine.registers.target = 26);
    }

    #[test]
    #[should_panic(expected = "entry 255 is not one for the kernel")]
    fn an_entry_of_the_programs_half_is_refused() {
        check(|machine| machine.tables.kernel[7] = (255, 1));
    }

    #[test]
    #[should_panic(expected = "entry 512 is not one for the kernel")]
    fn an_entry_past_the_table_is_refused() {
        check(|machine| machine.tables.kernel[7] = (512, 1));
    }

    #[test]
    #[should_panic(expected = "overlaps the address")]
    fn a_format_that_changes_the_address_is_refused() {
        check(|machine| machine.tables.pages[2] = 1 << 12);
    }

    #[test]
    #[should_panic(expected = "a turn needs a length")]
    fn a_turn_without_length_is_refused() {
        check(|machine| machine.turn = 0);
    }

    #[test]
    fn a_clock_can_be_slow_or_fast() {
        check(|machine| machine.ticks_per_second = 10_000);
        check(|machine| machine.ticks_per_second = 10_000_000_000);
    }

    #[test]
    #[should_panic(expected = "no clock ticks 9999 times")]
    fn a_clock_that_is_too_slow_is_refused() {
        check(|machine| machine.ticks_per_second = 9_999);
    }

    #[test]
    #[should_panic(expected = "no clock ticks 10000000001 times")]
    fn a_clock_that_is_too_fast_is_refused() {
        check(|machine| machine.ticks_per_second = 10_000_000_001);
    }

    #[test]
    fn the_largest_vector_registers_fit() {
        check(|machine| machine.vectors.large = 0);
        check(|machine| {
            machine.vectors.small = SMALL_VECTOR_BYTES;
            machine.vectors.large = VECTOR_BYTES;
        });
    }

    #[test]
    #[should_panic(expected = "a small Thread cannot save 1416 bytes")]
    fn vector_registers_larger_than_a_small_thread_are_refused() {
        check(|machine| machine.vectors.small = SMALL_VECTOR_BYTES + 8);
    }

    #[test]
    #[should_panic(expected = "a large Thread cannot save 3464 bytes")]
    fn vector_registers_larger_than_a_large_thread_are_refused() {
        check(|machine| machine.vectors.large = VECTOR_BYTES + 8);
    }

    #[test]
    #[should_panic(expected = "a small Thread cannot save 100 bytes")]
    fn half_a_word_of_vector_registers_is_refused() {
        check(|machine| machine.vectors.small = 100);
    }

    #[test]
    #[should_panic(expected = "a large Thread cannot save 8 bytes")]
    fn a_large_thread_saves_at_least_as_much_as_a_small_one() {
        check(|machine| machine.vectors.large = 8);
    }

    #[test]
    #[should_panic(expected = "is not in the vector registers")]
    fn a_first_value_past_the_vector_registers_is_refused() {
        check(|machine| machine.vectors.initial[1].0 = machine.vectors.small / 8);
    }

    #[test]
    fn each_access_has_its_own_format() {
        let page = PhysAddr::new(0x5000);
        let entry = |write, extra| {
            let read = true;
            MACHINE
                .tables
                .page_entry(page, Rights { read, write, extra }, false)
        };
        let [read, write, execute, both] = MACHINE.tables.pages;
        assert_eq!(entry(false, false), 0x5000 | read);
        assert_eq!(entry(true, false), 0x5000 | write);
        assert_eq!(entry(false, true), 0x5000 | execute);
        assert_eq!(entry(true, true), 0x5000 | both);
        assert_eq!(target(entry(true, false)), page);
        let device = MACHINE.tables.page_entry(page, Rights::ALL, true);
        assert_eq!(device, 0x5000 | both | MACHINE.tables.device);
        let combining = MACHINE.tables.combining_entry(page, Rights::ALL);
        assert_eq!(combining, 0x5000 | both | MACHINE.tables.combine);
    }

    #[test]
    fn an_iommu_gets_entries_with_the_level_and_the_access() {
        let format = MACHINE.device_tables;
        let object = PhysAddr::new(0x000f_ffff_ffff_e000);
        let levels = [Level::Two, Level::Three, Level::Four];
        for (level, bits) in levels.into_iter().zip(format.tables) {
            let entry = format.table_entry(object, level);
            assert_eq!(entry, object.raw() | bits);
            assert_eq!(target(entry), object);
        }
        let read_only = Rights {
            read: true,
            ..Rights::NONE
        };
        let entry = format.page_entry(object, read_only);
        assert_eq!(entry, object.raw() | format.page | format.read);
        let both = format.page_entry(object, Rights::ALL);
        assert_eq!(both, entry | format.write);
        assert_eq!(target(both), object);
    }

    #[test]
    #[should_panic(expected = "for IOMMUs overlaps the address")]
    fn a_format_for_iommus_that_changes_the_address_is_refused() {
        check(|machine| machine.device_tables.write = 1 << 12);
    }

    #[test]
    #[should_panic(expected = "could look like an empty one")]
    fn an_entry_for_iommus_that_looks_empty_is_refused() {
        check(|machine| machine.device_tables.tables[2] = 0);
    }

    #[test]
    #[should_panic(expected = "overlaps the address")]
    fn a_format_for_devices_that_changes_the_address_is_refused() {
        check(|machine| machine.tables.device = 1 << 51);
    }

    #[test]
    #[should_panic(expected = "overlaps the address")]
    fn a_format_for_collected_writes_that_changes_the_address_is_refused() {
        check(|machine| machine.tables.combine = 1 << 12);
    }

    #[test]
    #[should_panic(expected = "too large")]
    fn values_for_interrupts_that_do_not_fit_are_refused() {
        check(|machine| machine.first_vector = u64::MAX - 100);
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Whatever bits an IOMMU wants, an entry leads to the object that it was made for, is
    /// never empty, and allows no more than it should.
    #[kani::proof]
    fn an_entry_for_an_iommu_keeps_its_address_and_its_access() {
        let format = DeviceFormat {
            tables: kani::any(),
            page: kani::any(),
            read: kani::any(),
            write: kani::any(),
        };
        let [one, two, three] = format.tables;
        let bits = one | two | three | format.page | format.read | format.write;
        // TRUST: `Core::new` calls `DeviceFormat::assert_valid`, which stops the kernel for
        // any other format.
        kani::assume(bits & ADDRESS == 0 && one != 0 && two != 0 && three != 0 && format.page != 0);
        let object = PhysAddr::new(kani::any());
        // TRUST: a Page or PageTable starts at a multiple of 4,096, and no processor has
        // more than 52 bits for addresses.
        kani::assume(object.raw() & !ADDRESS == 0);
        let level = match kani::any::<u8>() {
            0 => Level::Two,
            1 => Level::Three,
            _ => Level::Four,
        };
        let table = format.table_entry(object, level);
        assert!(table != 0 && target(table) == object);
        let access = Rights {
            read: kani::any(),
            write: kani::any(),
            extra: kani::any(),
        };
        let page = format.page_entry(object, access);
        assert!(page != 0 && target(page) == object);
        // The formats of real IOMMUs have a bit of its own for each right.
        if format.write & (format.page | format.read) == 0 && format.write != 0 {
            assert!((page & format.write != 0) == access.write);
        }
        if format.read & (format.page | format.write) == 0 && format.read != 0 {
            assert!((page & format.read != 0) == access.read);
        }
    }
}
