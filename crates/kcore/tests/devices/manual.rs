//! The paper IOMMU against the manual, with tables and commands written by hand. The kernel has
//! no part in this.

use std::collections::{BTreeSet, HashMap};

use crate::hand::*;
use crate::numbers::Step;
use crate::paper::Paper;
use crate::unit::{Outcome, Sent};

const DISK: u16 = 24;
const OTHER: u16 = 25;
/// The tables of level 4 to 1 for [`DISK`], and a second set.
const TABLES: [u64; 4] = [0x4000, 0x3000, 0x2000, 0x1000];
const OTHER_TABLES: [u64; 4] = [0x8000, 0x7000, 0x6000, 0x5000];
const ADDRESS: u64 = 0x1000_0000;
const TARGET: u64 = 0x55_5000;
const MESSAGES: u64 = 0x10_0000;

/// An IOMMU with its RAM.
struct Bench {
    paper: Paper,
    ram: HashMap<u64, u64>,
}

impl Bench {
    /// One Page for [`DISK`], which has domain 0. All else is blocked.
    fn new() -> Self {
        let tables = (0..64).map(|number| MESSAGES + 0x1000 * number).collect();
        let mut bench = Self {
            paper: Paper::new(blocked(), tables),
            ram: (0x1000..0x9000).step_by(8).map(|at| (at, 0)).collect(),
        };
        bench.map(TABLES, TARGET);
        bench.connects(DISK, TABLES[0], 0);
        bench
    }

    fn map(&mut self, [four, three, two, one]: [u64; 4], target: u64) {
        self.ram.insert(four, table(three, 3));
        self.ram.insert(three, table(two, 2));
        self.ram.insert(two + 8 * 128, table(one, 1));
        self.ram.insert(one, page(target, true));
    }

    fn connects(&mut self, place: u16, top: u64, number: u8) {
        let words = memory(top, u64::from(number));
        self.paper.step(&Step::Memory { place, words });
        let word = interrupts(MESSAGES + 0x1000 * u64::from(number));
        self.paper.step(&Step::Interrupts { place, word });
    }

    fn blocks(&mut self, place: u16) {
        let [first, second, word, _] = blocked();
        let words = [first, second];
        self.paper.step(&Step::Memory { place, words });
        self.paper.step(&Step::Interrupts { place, word });
    }

    fn commands(&mut self, all: &[[u64; 2]]) {
        for words in all {
            self.paper.step(&Step::Command(*words));
        }
    }

    fn access(&mut self, place: u16, address: u64, is_write: bool) -> Vec<Outcome> {
        let ram = |at: u64| self.ram.get(&at).copied();
        let outcomes = self.paper.access(&ram, place, address, is_write);
        outcomes.into_iter().collect()
    }

    fn reads(&mut self, address: u64) -> Vec<Outcome> {
        self.access(DISK, address, false)
    }

    fn sends(&mut self, address: u64, value: u64) -> Vec<Sent> {
        let ram = |at: u64| self.ram.get(&at).copied();
        let sent = self.paper.message(&ram, DISK, address, value);
        sent.into_iter().collect()
    }
}

/// Sections 2.2.2 and 2.2.3: four steps lead to the Page.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_device_reaches_what_its_tables_say() {
    let mut bench = Bench::new();
    let there = [Outcome::Reaches(TARGET + 0x123)];
    assert_eq!(bench.reads(ADDRESS + 0x123), there);
    assert_eq!(bench.access(DISK, ADDRESS + 0x123, true), there);
    // Another entry at each level, and an address with a bit above level 4.
    for bit in [12, 21, 30, 39, 48, 63] {
        assert_eq!(bench.reads(ADDRESS | 1 << bit), [Outcome::Blocked], "{bit}");
    }
    assert_eq!(bench.access(OTHER, ADDRESS, false), [Outcome::Blocked]);
    assert_eq!(bench.paper.problem(), None);
}

/// "I/O write permission (IW) bits from fetched page table entries are logically ANDed", also
/// with those of the entry of the device.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn every_level_must_allow_the_access() {
    for (bit, is_write) in [(READS, false), (WRITES, true)] {
        for at in [TABLES[0], TABLES[1], TABLES[2] + 8 * 128, TABLES[3]] {
            let mut bench = Bench::new();
            *bench.ram.get_mut(&at).unwrap() &= !bit;
            let first = bench.access(DISK, ADDRESS, is_write);
            assert_eq!(first, [Outcome::Blocked], "{at:#x}");
            let other = bench.access(DISK, ADDRESS, !is_write);
            assert_eq!(other, [Outcome::Reaches(TARGET)], "{at:#x}");
        }
        let mut bench = Bench::new();
        let mut words = memory(TABLES[0], 0);
        words[0] &= !bit;
        bench.paper.step(&Step::Memory { place: DISK, words });
        assert_eq!(bench.access(DISK, ADDRESS, is_write), [Outcome::Blocked]);
    }
}

/// Table 8: an entry of zeros lets everything pass. So a kernel must never leave one behind.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn an_empty_entry_of_a_device_blocks_nothing() {
    let mut bench = Bench::new();
    bench.paper.boot_device(DISK, [0; 4]);
    assert_eq!(bench.reads(0x1234), [Outcome::ReachesPastCaches(0x1234)]);
    assert_eq!(bench.sends(0xfee0_0000, 0x30), [Sent::Unchecked]);
}

/// Each bit of each entry, against the tables 7, 17 and 18.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn each_bit_of_an_entry_has_its_meaning() {
    let is_broken = |outcomes: &[Outcome]| matches!(outcomes, [Outcome::Broken(_)]);
    let fine = [Outcome::Reaches(TARGET)];
    for bit in 0..64 {
        // Table 17: "Ignored" are 63, 8:7 and 4:1, and 59 (U) matters only for devices that
        // translate by themselves. 6:5 are set by hardware.
        let mut bench = Bench::new();
        *bench.ram.get_mut(&TABLES[3]).unwrap() ^= 1 << bit;
        let outcomes = bench.reads(ADDRESS);
        match bit {
            1..=8 | 59 | 62 | 63 => assert_eq!(outcomes, fine, "{bit}"),
            0 | 61 => assert_eq!(outcomes, [Outcome::Blocked], "{bit}"),
            // The level and the reserved bits.
            9..=11 | 52..=58 => assert!(is_broken(&outcomes), "{bit}: {outcomes:?}"),
            12..=51 => assert_eq!(outcomes, [Outcome::Reaches(TARGET ^ 1 << bit)], "{bit}"),
            60 => assert_eq!(outcomes, [Outcome::ReachesPastCaches(TARGET)]),
            _ => unreachable!(),
        }
        // Table 18: "Ignored" are 63, 8:6 and 4:1. 60:52 are reserved, also the bits that mean
        // something in the entry of a Page.
        let mut bench = Bench::new();
        *bench.ram.get_mut(&TABLES[1]).unwrap() ^= 1 << bit;
        let outcomes = bench.reads(ADDRESS);
        match bit {
            1..=8 | 62 | 63 => assert_eq!(outcomes, fine, "{bit}"),
            // Bit 9 makes it level 3, which is not below 3. Bit 10 makes it a large Page that
            // is not at a multiple of its size. Bit 11 makes it level 6.
            _ => assert_ne!(outcomes, fine, "{bit}"),
        }
        if matches!(bit, 9..=11 | 52..=60) {
            assert!(is_broken(&outcomes), "{bit}: {outcomes:?}");
        }
    }
}

/// Table 7, for the first three words.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn each_bit_of_the_entry_of_a_device_has_its_meaning() {
    for bit in 0..192_u32 {
        let mut bench = Bench::new();
        let [first, second] = memory(TABLES[0], 0);
        let mut words = [first, second, interrupts(MESSAGES), 0];
        words[usize::try_from(bit / 64).unwrap()] ^= 1 << (bit % 64);
        bench.paper.boot_device(DISK, words);
        bench.paper.step(&Step::Message {
            connection: 0,
            index: 5,
            value: message(0x45),
        });
        let works = Sent::Interrupt {
            vector: 0x45,
            processor: 3,
        };
        let outcomes = bench.reads(ADDRESS);
        let is_fine = outcomes == [Outcome::Reaches(TARGET)]
            && bench.reads(ADDRESS + 0x1000) == [Outcome::Blocked]
            && bench.sends(0xfee0_0000, 5) == [works]
            && bench.sends(0xfee0_0000, 6) == [Sent::Blocked];
        // A domain is any number. SE (97) leaves out reports after the first one, and Cache
        // (101) is a hint. With bit 100, ports are looked up in the tables too. IW (62) only
        // takes writing away.
        // 129 and 130 make the table for messages 128 or 16 entries long.
        let is_harmless = matches!(bit, 62 | 64..=79 | 97 | 100 | 101 | 129 | 130);
        // The addresses of tables: these lead to a table that is empty or does not exist.
        assert_eq!(is_fine, is_harmless, "{bit}: {outcomes:?}");
    }
}

/// Table 14 and figure 11: large Pages, and entries that skip a level.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn entries_can_skip_levels() {
    let mut bench = Bench::new();
    bench.ram.insert(TABLES[2] + 8 * 128, page(0x60_0000, true));
    let there = [Outcome::Reaches(0x61_2345)];
    assert_eq!(bench.reads(ADDRESS + 0x1_2345), there);
    // A large Page must start at a multiple of its size.
    let mut bench = Bench::new();
    bench.ram.insert(TABLES[2] + 8 * 128, page(TARGET, true));
    assert!(matches!(bench.reads(ADDRESS)[..], [Outcome::Broken(_)]));
    // Level 7 stands for another size: here 16 KiB, because bit 13 is the first that is 0.
    let mut bench = Bench::new();
    let entry = page(0x70_1000, true) | 7 << 9;
    bench.ram.insert(TABLES[3] + 8, entry);
    assert_eq!(bench.reads(ADDRESS + 0x1234), [Outcome::Reaches(0x70_1234)]);
    // From level 4 to level 2.
    let mut bench = Bench::new();
    bench.ram.insert(TABLES[0], table(TABLES[2], 2));
    assert_eq!(bench.reads(ADDRESS), [Outcome::Reaches(TARGET)]);
    assert_eq!(bench.reads(ADDRESS | 1 << 30), [Outcome::Blocked]);
}

/// Without a command, the old answer stays possible. With one, but without a wait, too.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn old_entries_are_remembered_until_a_wait() {
    let mut bench = Bench::new();
    assert_eq!(bench.reads(ADDRESS), [Outcome::Reaches(TARGET)]);
    bench.ram.insert(TABLES[3], 0);
    let both = [Outcome::Blocked, Outcome::Reaches(TARGET)];
    assert_eq!(bench.reads(ADDRESS), both);
    bench.commands(&[wait(0x9000)]);
    assert_eq!(bench.reads(ADDRESS), both);
    bench.commands(&[forget_domain(0)]);
    assert_eq!(bench.reads(ADDRESS), both);
    assert_eq!(bench.paper.begun().len(), 1);
    bench.commands(&[wait(0x9000)]);
    assert_eq!(bench.reads(ADDRESS), [Outcome::Blocked]);
    assert_eq!(bench.paper.begun().len(), 0);
}

/// `NpCache`: "software must issue an invalidate after any change to a PDE or PTE."
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn missing_entries_are_remembered_too() {
    let mut bench = Bench::new();
    let next = ADDRESS + 0x1000;
    assert_eq!(bench.reads(next), [Outcome::Blocked]);
    bench.ram.insert(TABLES[3] + 8, page(TARGET, false));
    assert_eq!(bench.reads(next).len(), 2);
    bench.commands(&[forget_domain(0), wait(0x9000)]);
    assert_eq!(bench.reads(next), [Outcome::Reaches(TARGET)]);
}

/// A command names one domain, a range, and with bit 1 also the upper levels.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_command_forgets_only_what_it_names() {
    // The end of the range is in the address itself (table 14).
    let range = |address: u64, bits: u64| [3 << 60, address | bits];
    let all = 0x7fff_ffff_ffff_f000;
    for (command, is_enough) in [
        (range(ADDRESS, 0), true),
        (range(ADDRESS, 0b10), true),
        (range(all, 0b01), true),
        (range(ADDRESS + 0x1000, 0), false),
        // 8 KiB from `ADDRESS` on, and from the next 8 KiB on.
        (range(ADDRESS, 0b01), true),
        (range(ADDRESS + 0x2000, 0b01), false),
        (forget_domain(1), false),
        (forget_device(DISK), false),
        (forget_messages(DISK), false),
    ] {
        let mut bench = Bench::new();
        bench.reads(ADDRESS);
        bench.ram.insert(TABLES[3], 0);
        bench.commands(&[command, wait(0x9000)]);
        let is_gone = bench.reads(ADDRESS) == [Outcome::Blocked];
        assert_eq!(is_gone, is_enough, "{command:x?}");
    }
    // An entry of level 2 has changed.
    for (command, is_enough) in [
        (range(ADDRESS, 0b10), false),
        (range(all, 0b01), false),
        (range(ADDRESS | 0xf_f000, 0b11), true),
        (range(all, 0b11), true),
    ] {
        let mut bench = Bench::new();
        bench.reads(ADDRESS);
        bench.ram.insert(TABLES[2] + 8 * 128, 0);
        bench.commands(&[command, wait(0x9000)]);
        let is_gone = bench.reads(ADDRESS) == [Outcome::Blocked];
        assert_eq!(is_gone, is_enough, "{command:x?}");
    }
}

/// The IOMMU reads its tables again while commands are under way. So if a device gets another
/// table, its entry must be forgotten before the translations: section 2.4.11.1 promises only
/// this order.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn the_entry_of_a_device_is_forgotten_first() {
    for (commands, is_right) in [
        ([forget_device(DISK), forget_domain(0)], true),
        ([forget_domain(0), forget_device(DISK)], false),
    ] {
        let mut bench = Bench::new();
        bench.map(OTHER_TABLES, 0x77_7000);
        bench.reads(ADDRESS);
        let words = memory(OTHER_TABLES[0], 0);
        bench.paper.step(&Step::Memory { place: DISK, words });
        for command in commands {
            bench.commands(&[command]);
            bench.reads(ADDRESS);
        }
        bench.commands(&[wait(0x9000)]);
        let is_new = bench.reads(ADDRESS) == [Outcome::Reaches(0x77_7000)];
        assert_eq!(is_new, is_right);
    }
}

/// "This command does not invalidate translation cache entries." So whoever gets the domain
/// next would use them.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_domain_is_not_used_again_before_it_is_forgotten() {
    for is_forgotten in [false, true] {
        let mut bench = Bench::new();
        bench.map(OTHER_TABLES, 0x77_7000);
        bench.reads(ADDRESS);
        bench.blocks(DISK);
        bench.commands(&[forget_device(DISK)]);
        if is_forgotten {
            bench.commands(&[forget_domain(0)]);
        }
        bench.commands(&[wait(0x9000)]);
        assert_eq!(bench.reads(ADDRESS), [Outcome::Blocked]);
        bench.connects(OTHER, OTHER_TABLES[0], 0);
        bench.commands(&[forget_device(OTHER), wait(0x9000)]);
        // "Software must issue `INVALIDATE_IOMMU_PAGES` for the associated `DomainID`."
        assert_eq!(bench.paper.problem().is_none(), is_forgotten);
        let is_new = bench.access(OTHER, ADDRESS, false) == [Outcome::Reaches(0x77_7000)];
        assert_eq!(is_new, is_forgotten);
    }
}

/// Table 7: "If devices with the same `DomainID` are given […] different page table root pointer
/// values, the behavior of the IOMMU is undefined." That holds until the IOMMU has forgotten
/// the first of the two.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn two_devices_with_one_domain_need_the_same_tables() {
    let mut bench = Bench::new();
    bench.connects(OTHER, TABLES[0], 0);
    assert_eq!(bench.paper.problem(), None);
    let mut bench = Bench::new();
    bench.connects(OTHER, OTHER_TABLES[0], 0);
    assert!(bench.paper.problem().is_some());
    let mut bench = Bench::new();
    bench.reads(ADDRESS);
    bench.blocks(DISK);
    bench.connects(OTHER, OTHER_TABLES[0], 0);
    assert!(bench.paper.problem().is_some());
}

/// Section 2.4 and table 48.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn wrong_commands_are_refused() {
    let refuses = |words: [u64; 2]| {
        let mut bench = Bench::new();
        bench.commands(&[words]);
        bench.paper.problem().is_some()
    };
    for good in [
        wait(0x9000),
        // An interrupt instead of a number in RAM, and the flag to hold up later commands.
        [1 << 60 | 0b110, 0],
        forget_device(0xffff),
        forget_domain(0xffff),
        forget_messages(0xffff),
    ] {
        assert!(!refuses(good), "{good:x?}");
    }
    for bad in [
        [0, 0],
        // Nobody would hear of its end.
        [1 << 60 | 0x9000, 0],
        [1 << 60 | 1 << 52 | 1, 0],
        [2 << 60 | 1 << 16, 0],
        [2 << 60, 1],
        [3 << 60 | 1 << 48, 0x3],
        [3 << 60 | 1 << 20, 0x3],
        [3 << 60, 0x7],
        [3 << 60, 0x103],
        // "Undefined" in table 14.
        [3 << 60, !0xffc],
        [5 << 60 | 1 << 32, 0],
        // Not every IOMMU has these.
        [4 << 60, 0],
        [8 << 60, 0],
        [15 << 60, 0],
    ] {
        assert!(refuses(bad), "{bad:x?}");
    }
}

/// Figure 14, table 19 and table 20.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn messages_are_looked_up() {
    let arrives = |vector| {
        [Sent::Interrupt {
            vector,
            processor: 3,
        }]
    };
    let mut bench = Bench::new();
    for (index, vector) in [(5, 0x45), (63, 0x46)] {
        let value = message(vector);
        let connection = 0;
        bench.paper.step(&Step::Message {
            connection,
            index,
            value,
        });
    }
    // Only the lower 11 bits count, and not the processor that the device names.
    assert_eq!(bench.sends(0xfee0_0000, 5), arrives(0x45));
    assert_eq!(bench.sends(0xfeef_f000, 0x805), arrives(0x45));
    assert_eq!(bench.sends(0xfee0_0000, 63), arrives(0x46));
    // An empty entry, and one past the end.
    for value in [6, 64, 0x105, 0x7ff] {
        assert_eq!(bench.sends(0xfee0_0000, value), [Sent::Blocked]);
    }
    // NMI is refused, and SMI is not.
    assert_eq!(bench.sends(0xfee0_0000, 0x400), [Sent::Blocked]);
    assert_eq!(bench.sends(0xfee0_0000, 0x200), [Sent::Firmware]);
    assert_eq!(bench.sends(0xfee0_0004, 0x200), [Sent::Blocked]);
    // It is remembered, until the right command comes. That for the device is not enough.
    let (connection, index, value) = (0, 5, 0);
    bench.paper.step(&Step::Message {
        connection,
        index,
        value,
    });
    bench.commands(&[forget_device(DISK), forget_domain(0), wait(0x9000)]);
    assert_eq!(bench.sends(0xfee0_0000, 5).len(), 2);
    bench.commands(&[forget_messages(DISK), wait(0x9000)]);
    assert_eq!(bench.sends(0xfee0_0000, 5), [Sent::Blocked]);
    // An access to memory never becomes a message, or the other way round.
    assert_eq!(bench.reads(0xfee0_0000), [Outcome::Blocked]);
}

/// Each bit of table 20.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn each_bit_of_the_entry_of_a_message_has_its_meaning() {
    for bit in 0..32 {
        let mut bench = Bench::new();
        let step = Step::Message {
            connection: 0,
            index: 5,
            value: message(0x45) ^ 1 << bit,
        };
        bench.paper.step(&step);
        let sent = bench.sends(0xfee0_0000, 5);
        let good = Sent::Interrupt {
            vector: 0x45,
            processor: 3,
        };
        // Bit 1 leaves out reports, which an entry that is in use never makes. Bit 2 asks for
        // the processor with the lowest priority, among one.
        assert_eq!(sent == [good], matches!(bit, 1 | 2), "{bit}: {sent:?}");
    }
    let mut bench = Bench::new();
    let step = Step::Message {
        connection: 0,
        index: 5,
        value: 0b10,
    };
    bench.paper.step(&step);
    let silent: BTreeSet<Sent> = bench.sends(0xfee0_0000, 5).into_iter().collect();
    assert_eq!(silent, BTreeSet::from([Sent::BlockedInSilence]));
}
