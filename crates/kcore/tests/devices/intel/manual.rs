//! The paper IOMMU of Intel against the manual, with tables and commands written by hand. The
//! kernel has no part in this.

use std::collections::BTreeSet;

use super::hand::*;
use super::hard;
use super::paper::{Paper, Registers};
use crate::numbers::{POOL_START, PROCESSOR, Scene, Step, Unit};
use crate::unit::{Iommu, Outcome, Sent};

pub const DISK: u16 = 24;
const OTHER: u16 = 25;
const DOMAIN: u16 = 1;
/// The tables of level 4 to 1.
const TABLES: [u64; 4] = [
    POOL_START,
    POOL_START + 0x1000,
    POOL_START + 0x2000,
    POOL_START + 0x3000,
];
/// Where the entry for [`ADDRESS`] is in them.
pub const ENTRIES: [u64; 4] = [TABLES[0], TABLES[1], TABLES[2] + 8 * 128, TABLES[3]];
pub const ADDRESS: u64 = 0x1000_0000;
const TARGET: u64 = 0x55_5000;
const RAM: fn(u64) -> Option<u64> = |_| None;

const REACHED: [Outcome; 1] = [Outcome::Reaches(TARGET)];
const BLOCKED: [Outcome; 1] = [Outcome::Blocked];

pub struct Bench(Paper);

impl Bench {
    /// One Page for [`DISK`]. All else is blocked, and nobody has tried anything.
    fn new(unit: Unit) -> Self {
        let scene = Scene {
            units: vec![unit],
            ..Scene::with_iommu()
        };
        let registers = Registers {
            root: ROOT,
            interrupts: INTERRUPTS,
            entries: 256,
            is_wide: true,
        };
        let mut paper = Paper::new(&scene, registers);
        for table in [ROOT, CONTEXTS, INTERRUPTS] {
            paper.copies.boot_table(table);
        }
        paper.copies.boot(ROOT, &root(CONTEXTS));
        let mut bench = Self(paper);
        for at in TABLES {
            bench.steps(&[Step::Clear { at }, Step::Flush { at, lines: 64 }]);
        }
        for (at, next) in ENTRIES.into_iter().zip(&TABLES[1..]) {
            bench.writes(at, table(*next));
        }
        bench.writes(ENTRIES[3], page(TARGET, true, true));
        bench.sets(context_at(DISK), context(TABLES[0], DOMAIN));
        bench
    }

    pub fn hard() -> Self {
        Self::new(hard(None))
    }

    /// Reports whether nothing is on its way that a device has begun.
    pub fn has_begun_nothing(&self) -> bool {
        self.0.begun().is_empty()
    }

    pub fn steps(&mut self, steps: &[Step]) {
        for step in steps {
            self.0.step(step);
        }
    }

    /// Writes 8 bytes, and flushes them.
    pub fn writes(&mut self, at: u64, word: u64) {
        self.steps(&[Step::Write { at, word }, Step::Flush { at, lines: 1 }]);
    }

    /// Writes 16 bytes, and flushes them.
    pub fn sets(&mut self, at: u64, words: [u64; 2]) {
        self.steps(&[Step::WritePair { at, words }, Step::Flush { at, lines: 1 }]);
    }

    pub fn orders(&mut self, all: &[[u64; 2]]) {
        for words in all {
            self.steps(&[Step::Order {
                unit: 0,
                words: *words,
            }]);
        }
    }

    fn access(&mut self, place: u16, address: u64, is_write: bool) -> Vec<Outcome> {
        let outcomes = self.0.access(&RAM, place, address, is_write);
        outcomes.into_iter().collect()
    }

    pub fn reads(&mut self, address: u64) -> Vec<Outcome> {
        self.access(DISK, address, false)
    }

    pub fn sends(&mut self, place: u16, address: u64, value: u64) -> Vec<Sent> {
        self.0
            .message(&RAM, place, address, value)
            .into_iter()
            .collect()
    }
}

/// Everything that forgets what [`DISK`] can use.
fn forget_all() -> [[u64; 2]; 3] {
    [
        forget_context(DISK, DOMAIN),
        forget_domain(DOMAIN),
        wait(ANSWERS),
    ]
}

fn is_broken(outcomes: &[Outcome]) -> bool {
    matches!(outcomes, [Outcome::Broken(_)])
}

#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_device_reaches_its_page() {
    let mut bench = Bench::hard();
    assert_eq!(bench.reads(ADDRESS), REACHED);
    let last = [Outcome::Reaches(TARGET + 0xfff)];
    assert_eq!(bench.access(DISK, ADDRESS + 0xfff, true), last);
    for address in [0, ADDRESS - 1, ADDRESS + 0x1000, TARGET, 0xfee0_0000] {
        assert_eq!(bench.reads(address), BLOCKED, "{address:#x}");
    }
    // The next bus has no table yet.
    for place in [OTHER, 0x0118] {
        assert_eq!(bench.access(place, ADDRESS, false), BLOCKED);
    }
}

/// Section 3.7.1: a right must be granted on each level.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn rights_count_on_every_level() {
    for (level, at) in ENTRIES.into_iter().enumerate() {
        let next = TABLES.get(level + 1).copied();
        let entry = next.map_or(page(TARGET, true, true), table);
        for (right, is_write) in [(READS, false), (WRITES, true)] {
            let mut bench = Bench::hard();
            bench.writes(at, entry & !right);
            assert_eq!(bench.access(DISK, ADDRESS, is_write), BLOCKED);
            assert_eq!(bench.access(DISK, ADDRESS, !is_write), REACHED);
        }
        // Without both, nothing else in the entry counts.
        let mut bench = Bench::hard();
        bench.writes(at, !0b11);
        assert_eq!(bench.reads(ADDRESS), BLOCKED);
    }
}

/// Section 7.1.3, LGN.1: the smaller one of both widths counts.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn an_address_can_be_too_wide() {
    for (width, is_reached) in [(39, false), (48, true)] {
        let mut bench = Bench::new(Unit {
            width,
            ..hard(None)
        });
        bench.writes(TABLES[0] + 8, table(TABLES[1]));
        let expected = if is_reached { REACHED } else { BLOCKED };
        assert_eq!(bench.reads(1 << 39 | ADDRESS), expected);
        assert_eq!(bench.reads(1 << 48 | ADDRESS), BLOCKED);
    }
}

/// Section 9.3. Bits 70:67 are ignored, and all others have one right value.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn every_bit_of_a_context_entry_counts() {
    for bit in 0..128 {
        let mut bench = Bench::hard();
        let mut words = context(TABLES[0], DOMAIN);
        words[bit / 64] ^= 1 << (bit % 64);
        bench.sets(context_at(DISK), words);
        let outcomes = bench.reads(ADDRESS);
        match bit {
            0 => assert_eq!(outcomes, BLOCKED),
            // FPD changes only what is blocked.
            1 => {
                assert_eq!(outcomes, REACHED);
                assert_eq!(bench.reads(0), [Outcome::BlockedInSilence]);
            }
            // Another table.
            12..39 => assert_ne!(outcomes, REACHED),
            67..=70 => assert_eq!(outcomes, REACHED),
            // Another domain.
            73..80 => assert_eq!(outcomes, REACHED),
            _ => assert!(is_broken(&outcomes), "bit {bit}: {outcomes:?}"),
        }
    }
}

/// Tables 42 to 47.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn reserved_bits_of_entries_are_noticed() {
    for (level, at) in ENTRIES.into_iter().enumerate() {
        let next = TABLES.get(level + 1).copied();
        let entry = next.map_or(page(TARGET, true, true), table);
        for bit in (2..12).chain(39..64) {
            let mut bench = Bench::hard();
            bench.writes(at, entry ^ 1 << bit);
            let outcomes = bench.reads(ADDRESS);
            let is_page = level == 3;
            match bit {
                // SNP.
                11 if is_page => assert_eq!(outcomes, [Outcome::ReachesPastCaches(TARGET)]),
                // PS exists above level 1.
                11 | 39..=51 | 61 | 62 => assert!(is_broken(&outcomes), "{level} {bit}"),
                7 if !is_page => assert!(is_broken(&outcomes), "{level} {bit}"),
                _ => assert_eq!(outcomes, REACHED, "{level} {bit}"),
            }
        }
    }
}

/// `ECAP.SC` = 0: SNP is reserved, so the device can go past the caches.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn an_iommu_may_not_protect_the_caches() {
    let mut bench = Bench::new(Unit {
        controls_snoop: false,
        ..hard(None)
    });
    assert!(is_broken(&bench.reads(ADDRESS)));
    let mut bench = Bench::new(Unit {
        controls_snoop: false,
        ..hard(None)
    });
    bench.writes(ENTRIES[3], page(TARGET, true, false));
    assert_eq!(bench.reads(ADDRESS), [Outcome::ReachesPastCaches(TARGET)]);
}

// Caches.

/// Section 6.2.7: a translation counts without a look at the context entry.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_translation_outlives_the_context_entry() {
    let mut bench = Bench::hard();
    assert_eq!(bench.reads(ADDRESS), REACHED);
    bench.sets(context_at(DISK), [0; 2]);
    let either = [Outcome::Blocked, REACHED[0]];
    assert_eq!(bench.reads(ADDRESS), either);
    // The wrong domain for the translations.
    let commands = [
        forget_context(DISK, DOMAIN),
        forget_domain(DOMAIN + 1),
        wait(ANSWERS),
    ];
    bench.orders(&commands);
    assert_eq!(bench.reads(ADDRESS), either);
    // Until the wait has ended, nothing is certain.
    let [first, second, last] = forget_all();
    bench.orders(&[first, second]);
    assert_eq!(bench.reads(ADDRESS), either);
    bench.orders(&[last]);
    assert_eq!(bench.reads(ADDRESS), BLOCKED);
    assert_eq!(bench.0.problem(), None);
}

/// Section 6.2.2.1: "software must serially invalidate the context-cache, […] and the IOTLB."
/// In the wrong order, a new translation can come from the old context entry.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn the_order_of_commands_matters() {
    let mut bench = Bench::hard();
    bench.reads(ADDRESS);
    bench.sets(context_at(DISK), [0; 2]);
    bench.orders(&[forget_domain(DOMAIN), forget_context(DISK, DOMAIN)]);
    bench.reads(ADDRESS);
    bench.orders(&[wait(ANSWERS)]);
    assert_eq!(bench.reads(ADDRESS), [Outcome::Blocked, REACHED[0]]);
    assert!(bench.0.problem().is_some());
}

/// Section 6.2.5: entries that lead to tables are remembered too, and not only with Pages that
/// were used. The hint (IH) keeps them.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn tables_are_remembered() {
    let next = ADDRESS + 0x1000;
    for (mask, has_hint, is_forgotten) in [(0, false, true), (0, true, false), (1, false, true)] {
        let mut bench = Bench::hard();
        bench.reads(ADDRESS);
        // The table of level 1 is taken away.
        bench.writes(ENTRIES[2], 0);
        let [low, high] = forget_pages(DOMAIN, ADDRESS, mask);
        let hint = if has_hint { 1 << 6 } else { 0 };
        bench.orders(&[[low, high | hint], wait(ANSWERS)]);
        bench.writes(ENTRIES[3] + 8, page(TARGET, true, true));
        let expected = if is_forgotten {
            BLOCKED.to_vec()
        } else {
            vec![BLOCKED[0], REACHED[0]]
        };
        assert_eq!(bench.reads(next), expected, "{mask} {has_hint}");
    }
}

/// A command for a few Pages leaves the others.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_command_names_a_range() {
    let mut bench = Bench::hard();
    for number in 0..4 {
        bench.writes(ENTRIES[3] + 8 * number, page(TARGET, true, true));
        bench.reads(ADDRESS + 0x1000 * number);
    }
    for number in 0..4 {
        bench.writes(ENTRIES[3] + 8 * number, 0);
    }
    // Bit 12 does not count, because the mask is 1.
    bench.orders(&[forget_pages(DOMAIN, ADDRESS + 0x1000, 1), wait(ANSWERS)]);
    let left: Vec<_> = (0..4)
        .map(|number| bench.reads(ADDRESS + 0x1000 * number).len())
        .collect();
    assert_eq!(left, [1, 1, 2, 2]);
}

/// Section 6.1. What is missing is remembered if CM is 1, and a context entry then has the
/// domain 0 (section 6.2.2).
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn missing_entries_can_be_remembered() {
    for remembers_missing in [false, true] {
        let mut bench = Bench::new(Unit {
            remembers_missing,
            ..hard(None)
        });
        // Nothing but the context entry is missing for the other device.
        bench.access(OTHER, ADDRESS, false);
        bench.reads(ADDRESS + 0x1000);
        bench.sets(context_at(OTHER), context(TABLES[0], DOMAIN));
        bench.writes(ENTRIES[3] + 8, page(TARGET, true, true));
        let count = if remembers_missing { 2 } else { 1 };
        assert_eq!(bench.access(OTHER, ADDRESS, false).len(), count);
        assert_eq!(bench.reads(ADDRESS + 0x1000).len(), count);
        let all = [
            forget_context(OTHER, DOMAIN),
            forget_domain(DOMAIN),
            wait(ANSWERS),
        ];
        bench.orders(&all);
        assert_eq!(bench.reads(ADDRESS + 0x1000), REACHED);
        assert_eq!(bench.access(OTHER, ADDRESS, false).len(), count);
        bench.orders(&[forget_context(OTHER, 0), all[1], all[2]]);
        assert_eq!(bench.access(OTHER, ADDRESS, false), REACHED);
    }
}

/// Section 6.5.4: only a command with DR and DW waits for what a device has begun.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_command_waits_for_accesses() {
    let mut bench = Bench::hard();
    bench.reads(ADDRESS);
    bench.access(DISK, ADDRESS, true);
    let [low, high] = forget_domain(DOMAIN);
    let without = |flag: u64| [[low & !flag, high], wait(ANSWERS)];
    bench.orders(&without(1 << 6 | 1 << 7));
    assert_eq!(bench.0.begun().len(), 2);
    bench.orders(&without(1 << 6));
    let begun = bench.0.begun();
    assert!(matches!(begun[..], [access] if access.is_write));
    bench.orders(&without(1 << 7));
    assert_eq!(bench.0.begun(), []);
}

/// Section 9.3: "must always reference same address translation".
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_domain_has_one_set_of_tables() {
    let mut bench = Bench::hard();
    bench.sets(context_at(OTHER), context(TABLES[0], DOMAIN));
    bench.reads(ADDRESS);
    bench.access(OTHER, ADDRESS, false);
    assert_eq!(bench.0.problem(), None);
    bench.sets(context_at(OTHER), context(TABLES[1], DOMAIN));
    bench.access(OTHER, ADDRESS, false);
    assert!(bench.0.problem().is_some());
}

// The caches of the processor.

/// Section 3.10: "These accesses are not required to be snooped if the C field is reported as
/// 0." A command does not help, because the old entry is read again.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn an_iommu_can_miss_what_was_not_flushed() {
    for is_coherent in [false, true] {
        let mut bench = Bench::new(Unit {
            is_coherent,
            ..hard(None)
        });
        bench.reads(ADDRESS);
        let (at, word) = (ENTRIES[3], 0);
        bench.steps(&[Step::Write { at, word }]);
        bench.orders(&forget_all());
        let expected = if is_coherent {
            BLOCKED.to_vec()
        } else {
            vec![BLOCKED[0], REACHED[0]]
        };
        assert_eq!(bench.reads(ADDRESS), expected);
        // A flush alone is too late, because the IOMMU has read the old entry since then.
        bench.steps(&[Step::Flush { at, lines: 1 }]);
        assert_eq!(bench.reads(ADDRESS), expected);
        bench.orders(&forget_all());
        assert_eq!(bench.reads(ADDRESS), BLOCKED);
    }
}

/// The zeros of a new table must arrive before the entry that leads there is written, because
/// that entry can arrive by itself at any time.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn zeros_must_arrive_before_the_entry_above() {
    let new = POOL_START + 0x8000;
    let entry = Step::Write {
        at: ENTRIES[1] + 8,
        word: table(new),
    };
    let address = ADDRESS + (1 << 30);
    for is_flushed_first in [true, false] {
        let mut bench = Bench::hard();
        bench.steps(&[Step::Clear { at: new }]);
        if is_flushed_first {
            bench.steps(&[Step::Flush { at: new, lines: 64 }]);
        }
        bench.steps(&[entry]);
        let is_right = bench.reads(address) == BLOCKED;
        assert_eq!(is_right, is_flushed_first);
        // The dirt is remembered now. Later flushes change nothing about that.
        bench.steps(&[Step::Flush { at: new, lines: 64 }]);
        bench.steps(&[Step::Flush {
            at: ENTRIES[1],
            lines: 1,
        }]);
        assert_eq!(bench.reads(address) == BLOCKED, is_flushed_first);
    }
}

// Interrupts.

const VECTOR: u64 = 0xc3;

/// Figure 5-2: the index is the handle, or the handle and the value together.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_message_names_an_entry() {
    let mut bench = Bench::hard();
    bench.sets(interrupt_at(47), interrupt(DISK, VECTOR, PROCESSOR));
    let works = [Sent::Interrupt {
        vector: VECTOR,
        processor: PROCESSOR,
    }];
    for (address, value) in [
        (MESSAGE, 47),
        (MESSAGE | 40 << 5, 7),
        (0xfee0_0010 | 47 << 5, 0xffff_ffff),
        // Bits 1:0 do not count.
        (MESSAGE | 0b11, 47),
    ] {
        assert_eq!(bench.sends(DISK, address, value), works, "{address:#x}");
        // Section 5.1.4: the sender is checked.
        assert_eq!(bench.sends(OTHER, address, value), [Sent::Blocked]);
    }
    for (address, value) in [
        // An empty entry, and one behind the end.
        (MESSAGE, 46),
        (MESSAGE, 256 + 47),
        (MESSAGE | 1 << 2, 47),
        // A reserved bit of the value.
        (MESSAGE, 1 << 16 | 47),
        // The old format, which would name a vector.
        (0xfee0_0000 | PROCESSOR << 12, VECTOR),
        (0xfee0_0008, 47),
    ] {
        assert_eq!(bench.sends(DISK, address, value), [Sent::Blocked]);
    }
}

/// Section 9.9.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn every_bit_of_an_entry_for_an_interrupt_counts() {
    let works = Sent::Interrupt {
        vector: VECTOR,
        processor: PROCESSOR,
    };
    for bit in 0..128 {
        let mut bench = Bench::hard();
        let mut words = interrupt(DISK, VECTOR, PROCESSOR);
        words[bit / 64] ^= 1 << (bit % 64);
        bench.sets(interrupt_at(0), words);
        let sent = bench.sends(DISK, MESSAGE, 0);
        match bit {
            0 | 64..80 => assert_eq!(sent, [Sent::Blocked]),
            // FPD: others are blocked without a report.
            1 => assert_eq!(bench.sends(OTHER, MESSAGE, 0), [Sent::BlockedInSilence]),
            // RH, the processor with the lowest priority, and AVAIL.
            3 | 5 | 8..=11 => assert_eq!(sent, [works]),
            16..24 | 32..64 => assert_ne!(sent, [works]),
            _ => assert!(matches!(sent[..], [Sent::Broken(_)]), "bit {bit}: {sent:?}"),
        }
    }
    // Without `IRTA_REG.EIME`, the number of the processor has another place.
    let mut paper = Bench::hard().0;
    let registers = Registers {
        root: ROOT,
        interrupts: INTERRUPTS,
        entries: 256,
        is_wide: false,
    };
    let mut narrow = Bench(Paper::new(
        &Scene {
            units: vec![hard(None)],
            ..Scene::with_iommu()
        },
        registers,
    ));
    std::mem::swap(&mut narrow.0.copies, &mut paper.copies);
    narrow.sets(interrupt_at(0), interrupt(DISK, VECTOR, PROCESSOR << 8));
    assert_eq!(narrow.sends(DISK, MESSAGE, 0), [works]);
    narrow.sets(interrupt_at(1), interrupt(DISK, VECTOR, PROCESSOR));
    assert!(matches!(
        narrow.sends(DISK, MESSAGE, 1)[..],
        [Sent::Broken(_)]
    ));
}

/// Section 6.4.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn entries_for_interrupts_are_remembered() {
    let mut bench = Bench::hard();
    bench.sends(DISK, MESSAGE, 5);
    bench.sets(interrupt_at(5), interrupt(DISK, VECTOR, PROCESSOR));
    assert_eq!(bench.sends(DISK, MESSAGE, 5).len(), 2);
    bench.orders(&[forget_interrupt(4), wait(ANSWERS)]);
    assert_eq!(bench.sends(DISK, MESSAGE, 5).len(), 2);
    // Table 25: a mask of 1 names the entries 4 and 5.
    let [low, high] = forget_interrupt(4);
    bench.orders(&[[low | 1 << 27, high], wait(ANSWERS)]);
    assert_eq!(bench.sends(DISK, MESSAGE, 5).len(), 1);
    // Another owner.
    bench.sets(interrupt_at(5), interrupt(OTHER, VECTOR, PROCESSOR));
    assert_eq!(bench.sends(DISK, MESSAGE, 5).len(), 2);
    // Without bit 4, the command names all entries.
    let [low, high] = forget_interrupt(0);
    bench.orders(&[[low & !(1 << 4), high], wait(ANSWERS)]);
    assert_eq!(bench.sends(DISK, MESSAGE, 5), [Sent::Blocked]);
}

// Commands.

/// Section 6.5.2: reserved bits and unknown types stop the queue. So the wait never ends.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn wrong_commands_are_refused() {
    let commands = [
        // The bits that are reserved, or that change the type.
        (
            forget_context(DISK, DOMAIN),
            [0..4, 6..16, 50..128].to_vec(),
        ),
        (
            forget_domain(DOMAIN),
            [0..4, 8..16, 32..64, 71..76].to_vec(),
        ),
        (forget_interrupt(5), [0..4, 5..27, 48..128].to_vec()),
        (wait(ANSWERS), [0..4, 5..6, 7..32, 64..66].to_vec()),
    ];
    for (words, ranges) in commands {
        for bit in ranges.into_iter().flatten() {
            let mut wrong = words;
            wrong[bit / 64] ^= 1 << (bit % 64);
            let mut bench = Bench::hard();
            bench.orders(&[wrong]);
            // Some single bits lead to another command that exists. The next bits of it are
            // wrong then, or it does something else.
            let is_other = wrong[0] & 0xf != words[0] & 0xf && bench.0.problem().is_none();
            assert!(is_other || bench.0.problem().is_some(), "{wrong:x?}");
        }
        let mut bench = Bench::hard();
        bench.orders(&[words]);
        assert_eq!(bench.0.problem(), None);
    }
    for words in [
        // No granularity.
        [1, 0],
        [2, 0],
        // A mask that not every IOMMU accepts.
        forget_pages(DOMAIN, 0, 10),
        // The caches of processes and devices.
        [3, 0],
        [6, 0],
    ] {
        let mut bench = Bench::hard();
        bench.orders(&[words]);
        assert!(bench.0.problem().is_some(), "{words:x?}");
    }
}

/// Section 6.5.2.1: translations are always forgotten after context entries, by a command that
/// is not smaller.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn context_entries_need_a_second_command() {
    let everywhere = |[low, high]: [u64; 2]| [low & !(0b11 << 4) | 0b01 << 4, high];
    let (device, domain) = (forget_context(DISK, DOMAIN), forget_domain(DOMAIN));
    for (commands, is_right) in [
        (vec![device], false),
        (vec![domain, device], false),
        (vec![device, forget_pages(DOMAIN, 0, 9)], false),
        (vec![device, domain], true),
        (vec![device, everywhere(domain)], true),
        (vec![everywhere(device), domain], false),
        (vec![everywhere(device), everywhere(domain)], true),
    ] {
        let mut bench = Bench::hard();
        bench.orders(&commands);
        bench.orders(&[wait(ANSWERS)]);
        assert_eq!(bench.0.problem().is_none(), is_right, "{commands:x?}");
    }
}

/// A command for one device also names those that the mask leaves open (table 21).
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_mask_names_several_functions() {
    let mut bench = Bench::hard();
    bench.sets(context_at(OTHER), context(TABLES[0], DOMAIN));
    let places = [DISK, OTHER];
    let read = |bench: &mut Bench| places.map(|place| bench.access(place, ADDRESS, false).len());
    read(&mut bench);
    for place in places {
        bench.sets(context_at(place), [0; 2]);
    }
    let [low, high] = forget_context(DISK, DOMAIN);
    let command = |mask: u64| {
        [
            [low | mask << 48, high],
            forget_domain(DOMAIN),
            wait(ANSWERS),
        ]
    };
    // Bit 2 of the place is another function than 1.
    bench.orders(&command(1));
    assert_eq!(read(&mut bench), [1, 2]);
    bench.orders(&command(3));
    assert_eq!(read(&mut bench), [1, 1]);
    let left: BTreeSet<_> = bench.access(OTHER, ADDRESS, false).into_iter().collect();
    assert_eq!(left, BTreeSet::from(BLOCKED));
}
