//! What the core gives the kernel for the time before the first program and besides rounds,
//! against the manual. `real` uses the rest of it on every computer.

use kcore::addr::PhysAddr;
use kcore::iommu::areas::AreaSets;
use kcore::iommu::dmar::{Bridges, Description};
use kcore::iommu::intel;
use kcore::iommu::reports::{Report, Request};

use super::dmar::describe;
use super::hand;
use super::laptop;
use super::manual::{Bench, DISK};
use crate::numbers::{PROCESSOR, Scene, Step};
use crate::unit::{Outcome, Sent};

/// The firmware can have used other tables. After these commands, nothing of them is left.
#[test]
fn the_first_commands_forget_everything() {
    const VECTOR: u64 = 0x51;
    let mut bench = Bench::hard();
    let at = hand::interrupt_at(3);
    bench.sets(at, hand::interrupt(DISK, VECTOR, PROCESSOR));
    let works = Sent::Interrupt {
        vector: VECTOR,
        processor: PROCESSOR,
    };
    let old = bench.reads(super::manual::ADDRESS);
    assert!(matches!(old[..], [Outcome::Reaches(_)]));
    assert_eq!(bench.sends(DISK, hand::MESSAGE, 3), [works]);
    bench.sets(at, [0; 2]);
    bench.sets(hand::context_at(DISK), [0; 2]);
    bench.orders(&intel::FORGET_ALL);
    bench.orders(&[intel::wait(PhysAddr::new(hand::ANSWERS), 1)]);
    assert_eq!(bench.reads(super::manual::ADDRESS), [Outcome::Blocked]);
    assert_eq!(bench.sends(DISK, hand::MESSAGE, 3), [Sent::Blocked]);
    // And nothing is on its way, as after a round.
    assert!(bench.has_begun_nothing());
}

/// Follows tables of an area as tables 42 to 47 say, for an IOMMU without Snoop Control that
/// knows entries for 2 MiB.
fn follow(tables: &dyn Fn(u64) -> u64, top: u64, address: u64) -> Option<u64> {
    let mut table = top;
    for level in [4, 3, 2, 1] {
        let shift = 12 + 9 * (level - 1);
        let entry = tables(table + 8 * (address >> shift & 511));
        if entry & 0b11 == 0 {
            return None;
        }
        assert_eq!(entry & 0b11, 0b11, "section 3.16 asks for both");
        assert_eq!(entry >> 39 & 0x1fff, 0, "{entry:#x}: 51:HAW are reserved");
        assert_eq!(entry >> 61 & 0b11, 0, "{entry:#x}");
        assert_eq!(entry >> 11 & 1, 0, "{entry:#x}: SNP is reserved");
        let target = entry & 0x7f_ffff_f000;
        let is_large = entry >> 7 & 1 == 1;
        if level == 1 {
            return Some(target | address & 0xfff);
        }
        if is_large {
            assert_eq!(level, 2, "not every IOMMU has Pages of 1 GiB");
            assert_eq!(target & 0x1f_ffff, 0, "{entry:#x}: 20:12 are reserved");
            return Some(target | address & 0x1f_ffff);
        }
        table = target;
    }
    unreachable!("level 1 is the last one")
}

/// "It reaches exactly these areas", also if they are large, touch each other, or start in the
/// middle of 2 MiB.
#[test]
fn large_areas_are_exact() {
    const GRAPHICS: u16 = super::GRAPHICS;
    const MIB: u64 = 1 << 20;
    let screen = 0x7c00_0000;
    let areas = vec![
        // Three Pages before a border of 2 MiB, and one after a later border.
        (GRAPHICS, screen - 0x3000, 3 + 64 * 256 + 1),
        (GRAPHICS, 0x3fff_f000, 2),
        (GRAPHICS, 0x4000_1000, 511),
        (DISK, screen + 2 * MIB, 512),
    ];
    let scene = Scene {
        areas: areas.clone(),
        ..laptop(&Scene::with_iommu())
    };
    let description = Description::read(&describe(&scene, 2), &Bridges::NONE).unwrap();
    let sets = AreaSets::with_format(&description.areas, intel::AREAS).unwrap();
    for place in [GRAPHICS, DISK] {
        let top = PhysAddr::new(0x10_0000);
        let tables = sets.tables(sets.of(place).unwrap());
        let read = |at: u64| {
            let distance = at - top.raw();
            let table = usize::try_from(distance / 4096).unwrap();
            assert!(table < tables.count(), "{at:#x} is behind the last table");
            let index = u16::try_from(distance % 4096 / 8).unwrap();
            tables.entry(table, index, top)
        };
        let is_in = |address: u64| {
            let mut own = areas.iter().filter(|area| area.0 == place);
            own.any(|(_, start, count)| (*start..start + 4096 * count).contains(&address))
        };
        let edges = areas.iter().flat_map(|(_, start, count)| {
            let end = start + 4096 * count;
            [*start, end, start + 2 * MIB, end - 2 * MIB]
        });
        for edge in edges.chain([0, 1 << 30, 1 << 38]) {
            for address in [edge.saturating_sub(1), edge, edge + 0xfff, edge + 0x1000] {
                let expected = is_in(address).then_some(address);
                let found = follow(&read, top.raw(), address);
                assert_eq!(found, expected, "{place:#x} at {address:#x}");
            }
        }
    }
    assert_eq!(sets.of(25), None);
}

/// Section 11.4.7.6: F is bit 127, T1 bit 126 (1 for reading), the reason is in 103:96, the
/// place in 79:64, and the Page in 63:12.
fn fault(reason: u64, is_read: bool) -> [u64; 2] {
    let read = if is_read { 1 << 62 } else { 0 };
    [0x1234_5000, 1 << 63 | read | reason << 32 | 0x1a3]
}

/// Tables 15 and 30 name the reasons. "The line says `read` or `write` if the hardware reports
/// it."
#[test]
fn what_is_blocked_becomes_a_report() {
    let place = 0x1a3;
    let blocked = |what| Some(Report::Blocked { place, what });
    // LRT.2, LCT.2, LGN.1 to LGN.3.
    for reason in [0x1, 0x2, 0x4, 0x5, 0x6] {
        let report = intel::read_report(fault(reason, true));
        assert_eq!(report, blocked(Request::Read(0x1234_5000)));
        let report = intel::read_report(fault(reason, false));
        assert_eq!(report, blocked(Request::Write(0x1234_5000)));
    }
    // A reserved bit in the message, an index that is too large, an entry that is missing, the
    // old format, and a wrong sender.
    for reason in [0x20, 0x21, 0x22, 0x25, 0x26] {
        for is_read in [false, true] {
            let report = intel::read_report(fault(reason, is_read));
            assert_eq!(report, blocked(Request::Interrupt), "{reason:#x}");
        }
    }
    // Reserved bits in tables, and tables that cannot be read. These are mistakes of the kernel.
    for reason in [0x3, 0xa, 0xb, 0xc, 0x24] {
        let report = intel::read_report(fault(reason, true));
        assert_eq!(report, Some(Report::WrongEntry { place }), "{reason:#x}");
    }
    for reason in [0x7, 0x8, 0x9, 0x23] {
        let report = intel::read_report(fault(reason, true));
        assert_eq!(report, Some(Report::UnreadableTable { place }));
    }
    let [low, high] = fault(1, true);
    assert_eq!(intel::read_report([low, high & !(1 << 63)]), None);
}

/// `real` reports what the core writes outside of all tables as `Elsewhere`, and the harness does
/// not look after such a step. This shows that the paper IOMMU still remembers it: a table is
/// made there later, and the flush of its zeros was forgotten.
#[test]
fn what_is_written_elsewhere_counts_later() {
    let new = crate::numbers::POOL_START + 0x8000;
    let address = super::manual::ADDRESS + (1 << 30);
    for is_flushed in [true, false] {
        let mut bench = Bench::hard();
        let (at, count, word) = (new, 512, 0);
        bench.steps(&[Step::Elsewhere { at, count, word }]);
        if is_flushed {
            bench.steps(&[Step::FlushElsewhere { at, lines: 64 }]);
        }
        bench.writes(super::manual::ENTRIES[1] + 8, hand::table(new));
        assert_eq!(bench.reads(address) == [Outcome::Blocked], is_flushed);
    }
}
