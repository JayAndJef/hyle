//! Two formats of page tables and registers for the core, and tables as boot
//! fills them.

use kcore::iommu::amd;
use kcore::machine::{DeviceFormat, Machine, REGISTERS, RegisterFormat, TableFormat, VectorFormat};
use kcore::ops::Core;

use super::mem::Ram;

/// The bits of an entry that hold an address: 12 to 51.
pub const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

/// The entries of x86-64.
pub const X86: Machine = Machine {
    tables: TableFormat {
        // Present, writable, for programs.
        table: 0b111,
        // Bit 63 forbids executing.
        pages: [1 << 63 | 0b101, 1 << 63 | 0b111, 0b101, 0b111],
        // Accessed and dirty.
        set_by_processor: 0b110_0000,
        // "Not cached": both caching bits, 3 and 4.
        device: 0b1_1000,
        // "Combine": bit 3 alone.
        combine: 0b0_1000,
        kernel: [
            (256, 0x20_0003),
            (511, 0x30_0003),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
        ],
    },
    device_tables: amd::TABLES,
    iommu: None,
    registers: RegisterFormat {
        initial: {
            let mut initial = [0; REGISTERS];
            initial[18] = 0x2b;
            initial[19] = 0x202;
            initial[21] = 0x23;
            initial
        },
        instruction: 17,
        stack: 20,
        number: 0,
        arguments: [5, 4, 3, 9, 7],
        call_length: 2,
        // rdi, rsi, then rdx, r10, r8 and r9, then r12 to r15.
        badge: 5,
        label: 4,
        words: [3, 9, 7, 8],
        capability: 11,
        target: 12,
        reply: 13,
        arrived: 14,
    },
    // As a processor of AMD with AVX-512 lays them out.
    vectors: VectorFormat {
        small: 832,
        large: 2432,
        // The control word of x87 and `mxcsr`.
        initial: [(0, 0x037f), (3, 0x1f80)],
    },
    ticks_per_second: 100_000,
    turn: 1000,
    // The controller of this processor has the number 3.
    message_address: 0xfee0_3000,
    first_vector: 64,
    can_protect: true,
};

/// No processor works like this. It has no bit that says that an entry is
/// present, every register starts with another value, and the list of kernel
/// entries is not sorted and has holes. No part of a message shares a register
/// with an argument, as some do on x86-64.
pub const ODD: Machine = Machine {
    tables: TableFormat {
        table: 1 << 52 | 0x800,
        // A Page that can only be read has no bits besides its address.
        pages: [0, 1 << 57, 0x210, 1 << 61 | 0x010],
        set_by_processor: 1 << 62 | 0x004,
        device: 1 << 56 | 0x020,
        combine: 1 << 58 | 0x020,
        kernel: [
            (300, 0x7_0000_0400),
            (0, 0),
            (511, 1 << 55 | 0x20_0000),
            (256, 0x9000),
            (0, 0),
            (0, 0),
            (510, 1 << 63),
            (0, 0),
        ],
    },
    // The levels are not in order, and a Page that a device can only read differs from one
    // that it can only write to by nothing but these two bits.
    device_tables: DeviceFormat {
        tables: [1 << 59 | 0x002, 0x100, 1 << 53],
        page: 0x001,
        read: 1 << 63,
        write: 0x040,
    },
    iommu: None,
    registers: RegisterFormat {
        initial: {
            let mut initial = [0; REGISTERS];
            let mut index = 0;
            let mut value = 0xabc0_0000_0000_0001;
            while index < REGISTERS {
                initial[index] = value;
                value += 0x0101;
                index += 1;
            }
            initial
        },
        instruction: 23,
        stack: 0,
        number: 7,
        arguments: [3, 19, 1, 12, 5],
        call_length: 4,
        badge: 22,
        label: 2,
        words: [17, 4, 16, 9],
        capability: 20,
        target: 6,
        reply: 14,
        arrived: 11,
    },
    // No multiples of 16, and almost all that fits.
    vectors: VectorFormat {
        small: 1400,
        large: 3448,
        initial: [(174, 0xabcd_ef01_2345_6789), (1, u64::MAX)],
    },
    ticks_per_second: 10_007,
    turn: 97,
    message_address: 0x9_abc0_1230,
    first_vector: 0x700,
    can_protect: true,
};

/// The address space that boot makes for the first program. All its Pages lie in
/// the same 2 MiB, so one table of each level is enough.
#[derive(Clone, Copy, Debug)]
pub struct BootSpace {
    /// The slot of the first table that gets the capability for the top.
    pub slot: u64,
    /// Where the tables of level 4, 3, 2 and 1 are.
    pub tables: [u64; 4],
    /// For each Page: the address for programs, where it is, and which of the
    /// four numbers in `TableFormat::pages` its entry gets.
    pub pages: &'static [(u64, u64, usize)],
}

/// Fills tables as boot does: 8 KiB of zeros each, then only the entries. The
/// core writes the back links in `boot_object`.
pub fn fill_boot_tables(ram: &Ram, format: &TableFormat, space: &BootSpace) {
    for table in space.tables {
        for word in 0..1024 {
            ram.write(table + 8 * word, 0);
        }
    }
    let [top, upper, middle, lowest] = space.tables;
    // The specification does not say whether boot or the core writes the kernel's
    // half of this table. So it is there already, and a second time does no harm.
    for (index, value) in format.kernel {
        if value != 0 {
            ram.write(top + 8 * u64::try_from(index).unwrap(), value);
        }
    }
    for (address, page, access) in space.pages {
        let index = |shift: u32| 8 * (address >> shift & 511);
        ram.write(top + index(39), upper | format.table);
        ram.write(upper + index(30), middle | format.table);
        ram.write(middle + index(21), lowest | format.table);
        ram.write(lowest + index(12), page | format.pages[*access]);
    }
}

/// The most that [`Charge::charge`] lets pass: far more than any turn. After the largest
/// number of 64 bits, no time could pass any more.
pub const LONG: u64 = 1 << 40;

/// The time as a difference. [`Core`] itself gets the time since boot.
pub trait Charge {
    /// Lets this much time pass, which the current Thread uses.
    fn charge(&mut self, used: u64);

    /// Returns the time until the deadline: the rest of the current Thread's turn, or the
    /// time until the timer signals if that is less.
    fn time_left(&self) -> Option<u64>;
}

impl Charge for Core {
    fn charge(&mut self, used: u64) {
        self.advance(self.now() + used.min(LONG));
    }

    fn time_left(&self) -> Option<u64> {
        self.deadline().map(|deadline| deadline - self.now())
    }
}
