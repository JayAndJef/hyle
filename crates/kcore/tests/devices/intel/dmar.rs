//! How the table DMAR is read, with bytes from chapter 8 of the manual.
//!
//! The tests say what a reader must find, and what it must refuse. "The kernel uses all IOMMUs
//! of a computer, or none", so a table that is damaged or says something impossible leads to
//! none. They run on the reader of `kcore`, and on `by_hand`, which was written from the manual.
//! It shows that the tests make sense.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use kcore::acpi::Controllers;
use kcore::iommu::dmar::{self, Description, Problem, Search};
use kcore::iommu::{Kept, MAX_UNITS};

use crate::numbers::Scene;

/// What is behind the bridge at a place: its first and its last bus.
type Bridges = fn(u16) -> Option<(u8, u8)>;

/// Reads a DMAR. The numbers are those of the I/O APICs that the MADT names.
type Reader = fn(&[u8], Bridges, &[u8]) -> Result<Found, String>;

const READERS: [Reader; 2] = [by_hand, core];

/// What a reader finds.
#[derive(Clone, Debug, Default)]
struct Found {
    /// The address of the registers of each IOMMU, and how many Pages they take.
    units: Vec<(u64, u64)>,
    /// Which devices are behind which IOMMU.
    behind: Behind,
    /// The number of each I/O APIC and its place.
    controllers: BTreeSet<(u8, u16)>,
    /// For each area the place of a device, the first and the last byte.
    areas: BTreeSet<(u16, u64, u64)>,
}

#[derive(Clone, Debug)]
enum Behind {
    ByHand {
        /// The places that the table names for one of them.
        named: Vec<(RangeInclusive<u16>, usize)>,
        /// The IOMMU for all other places.
        rest: Option<usize>,
    },
    Core(Box<Description>),
}

impl Default for Behind {
    fn default() -> Self {
        Self::ByHand {
            named: Vec::new(),
            rest: None,
        }
    }
}

impl Found {
    fn unit_of(&self, place: u16) -> Option<usize> {
        match &self.behind {
            Behind::ByHand { named, rest } => {
                let own = named.iter().find(|(places, _)| places.contains(&place));
                own.map(|(_, unit)| *unit).or(*rest)
            }
            // The core only says which places nobody may connect, if some of the IOMMUs cannot
            // force accesses through the caches.
            Behind::Core(description) => {
                let is_unlimited = |weak: Option<usize>| {
                    let mut can_force = [true; MAX_UNITS];
                    if let Some(weak) = weak {
                        can_force[weak] = false;
                    }
                    description.unlimited(&can_force).contains(place)
                };
                if is_unlimited(None) {
                    return None;
                }
                let units: Vec<_> = { 0..self.units.len() }
                    .filter(|unit| is_unlimited(Some(*unit)))
                    .collect();
                assert_eq!(units.len(), 1, "{place:#x} is behind one IOMMU");
                units.first().copied()
            }
        }
    }

    /// Reports whether some IOMMU is for this place. If the table says that something without
    /// buses is a bridge, the core takes devices for hidden, and does not know which one it is.
    fn has_unit(&self, place: u16) -> bool {
        match &self.behind {
            Behind::ByHand { .. } => self.unit_of(place).is_some(),
            Behind::Core(description) => !description.unlimited(&[true; MAX_UNITS]).contains(place),
        }
    }

    fn has_rest(&self) -> bool {
        match &self.behind {
            Behind::ByHand { rest, .. } => rest.is_some(),
            Behind::Core(description) => description.has_unit_for_rest(),
        }
    }
}

/// The reader of `kcore`, used as `kernel` does. It says why it refuses a table.
fn core(bytes: &[u8], bridges: Bridges, controllers: &[u8]) -> Result<Found, String> {
    let mut known = dmar::Bridges::NONE;
    let description = loop {
        match Description::read(bytes, &known) {
            Ok(description) => break description,
            Err(Problem::Unusable(reason)) => return Err(reason.to_string()),
            Err(Problem::Bridge(place)) => {
                // Bits 23:16 are 1 for a bridge. Then come its own bus, and those behind it.
                let (kind, buses) = match bridges(place) {
                    Some((first, last)) => {
                        let [_, own] = place.to_le_bytes();
                        (1 << 16, u32::from_le_bytes([own, first, last, 0]))
                    }
                    None => (0, 0),
                };
                if !known.add(place, kind, buses) {
                    return Err("too many bridges".into());
                }
            }
        }
    };
    let reason = |reason: kcore::iommu::Unusable| reason.to_string();
    description.check_flags().map_err(reason)?;
    description
        .check_controllers(&wiring(controllers))
        .map_err(reason)?;
    let units = description.units.iter().flatten();
    let areas = description.areas.iter().flatten().flat_map(|area| {
        let (first, last) = (area.start.raw(), area.start.raw() + area.len - 1);
        assert!(area.read && area.write, "section 3.16 asks for both");
        (area.first..=area.last).map(move |place| (place, first, last))
    });
    Ok(Found {
        units: units
            .map(|unit| (unit.registers.raw(), unit.size / 4096))
            .collect(),
        controllers: description.controllers.iter().flatten().copied().collect(),
        areas: areas.collect(),
        behind: Behind::Core(Box::new(description)),
    })
}

/// Returns what the MADT says about I/O APICs with these numbers. The first one has all 128 lines.
pub fn wiring(numbers: &[u8]) -> Controllers {
    let mut table = b"APIC".to_vec();
    table.extend([0; 32]);
    table.extend([0, 0, 0xe0, 0xfe, 1, 0, 0, 0]);
    for (index, number) in (0_u32..).zip(numbers) {
        table.extend([1, 12, *number, 0]);
        table.extend((0xfec0_0000 + 0x1000 * index).to_le_bytes());
        table.extend((128 * index).to_le_bytes());
    }
    let length = u32::try_from(table.len()).unwrap();
    table[4..8].copy_from_slice(&length.to_le_bytes());
    fix_sum(&mut table);
    let mut controllers = Controllers::new(&table).unwrap();
    controllers.set_lines(0, 128);
    controllers
}

/// Returns the DMAR of a computer. All paths start at the bus of the device, and the I/O APIC has
/// this number.
pub fn describe(scene: &Scene, number: u8) -> Vec<u8> {
    let of = |kind, number, place: u16| {
        let [low, bus] = place.to_le_bytes();
        scope(kind, number, bus, &[(low >> 3, low & 7)])
    };
    let mut blocks = Vec::new();
    for (index, registers) in (0..scene.units.len()).zip((0xfed9_0000..).step_by(4096)) {
        let named = &scene.units[index].scope;
        let places = named.iter().flatten();
        let mut scopes: Vec<_> = places
            .filter(|place| **place != Scene::CONTROLLER)
            .map(|place| of(ENDPOINT, 0, *place))
            .collect();
        if scene.unit_of(Scene::CONTROLLER) == Some(index) {
            scopes.push(of(IO_APIC, number, Scene::CONTROLLER));
        }
        blocks.push(unit(named.is_none(), 0, 0, registers, &scopes));
    }
    for (place, start, count) in &scene.areas {
        let last = start + 4096 * count - 1;
        blocks.push(area(0, *start, last, &[of(ENDPOINT, 0, *place)]));
    }
    table(&blocks)
}

/// Returns the number of a place.
const fn at(bus: u16, device: u16, function: u16) -> u16 {
    bus << 8 | device << 3 | function
}

/// Behind 00:07.0 are the buses 1 and 2, with another bridge at 01:00.0. 00:1c.0 has only bus 3,
/// and 00:1d.0 was never set up.
fn bridges(place: u16) -> Option<(u8, u8)> {
    const ROOT_PORT: u16 = at(0, 7, 0);
    const SECOND: u16 = at(1, 0, 0);
    const OTHER_PORT: u16 = at(0, 0x1c, 0);
    match place {
        ROOT_PORT => Some((1, 2)),
        SECOND => Some((2, 2)),
        OTHER_PORT => Some((3, 3)),
        _ => None,
    }
}

// Tables.

const ENDPOINT: u8 = 1;
const BRIDGE: u8 = 2;
const IO_APIC: u8 = 3;
const HPET: u8 = 4;
const NAMED_BY_ACPI: u8 = 5;

/// Section 8.3.1: an entry that names a device by its path from this bus.
fn scope(kind: u8, number: u8, bus: u8, path: &[(u8, u8)]) -> Vec<u8> {
    let length = u8::try_from(6 + 2 * path.len()).unwrap();
    let mut entry = vec![kind, length, 0, 0, number, bus];
    entry.extend(
        path.iter()
            .flat_map(|(device, function)| [*device, *function]),
    );
    entry
}

/// A block with the right length.
fn block(kind: u16, body: &[u8], scopes: &[Vec<u8>]) -> Vec<u8> {
    let scopes = scopes.concat();
    let length = u16::try_from(4 + body.len() + scopes.len()).unwrap();
    let mut block = kind.to_le_bytes().to_vec();
    block.extend(length.to_le_bytes());
    block.extend(body);
    block.extend(scopes);
    block
}

/// Section 8.3. `size` is a power of two of Pages.
fn unit(is_for_rest: bool, size: u8, group: u16, registers: u64, scopes: &[Vec<u8>]) -> Vec<u8> {
    let mut body = vec![u8::from(is_for_rest), size];
    body.extend(group.to_le_bytes());
    body.extend(registers.to_le_bytes());
    block(0, &body, scopes)
}

/// Section 8.4.
fn area(group: u16, first: u64, last: u64, scopes: &[Vec<u8>]) -> Vec<u8> {
    let mut body = vec![0, 0];
    body.extend(group.to_le_bytes());
    body.extend(first.to_le_bytes());
    body.extend(last.to_le_bytes());
    block(1, &body, scopes)
}

/// Section 8.1, for addresses with 39 bits. Bit 0 of `flags` says that interrupts can be
/// limited.
fn table_with(flags: u8, blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut table = b"DMAR".to_vec();
    table.extend([0; 4]);
    table.extend([1, 0]);
    table.extend(b"HYLE  PAPER   ");
    table.extend([0; 8]);
    table.extend([1, 0, 0, 0]);
    table.truncate(36);
    table.extend([38, flags]);
    table.extend([0; 10]);
    table.extend(blocks.concat());
    let length = u32::try_from(table.len()).unwrap();
    table[4..8].copy_from_slice(&length.to_le_bytes());
    fix_sum(&mut table);
    table
}

fn table(blocks: &[Vec<u8>]) -> Vec<u8> {
    table_with(1, blocks)
}

/// "Entire table must sum to zero."
fn fix_sum(table: &mut [u8]) {
    if table.len() > 9 {
        table[9] = 0;
        let sum = table.iter().fold(0_u8, |sum, byte| sum.wrapping_add(*byte));
        table[9] = sum.wrapping_neg();
    }
}

/// The IOMMU for all others, with the I/O APIC that has the number 2.
fn rest() -> Vec<u8> {
    unit(
        true,
        0,
        0,
        0xfed9_1000,
        &[scope(IO_APIC, 2, 0, &[(0x1e, 7)])],
    )
}

fn read_all(table: &[u8]) -> [Result<Found, String>; READERS.len()] {
    READERS.map(|read| read(table, bridges, &[2]))
}

#[track_caller]
fn finds(blocks: &[Vec<u8>], check: impl Fn(&Found)) {
    for found in read_all(&table(blocks)) {
        check(&found.unwrap());
    }
}

#[track_caller]
fn is_refused(table: &[u8]) {
    for found in read_all(table) {
        assert!(found.is_err(), "{found:x?}");
    }
}

// What a right table says.

/// Table 33 of the manual, byte by byte, for the computer in figure 8-1. The manual leaves the
/// addresses of registers open, and the numbers x and y.
#[test]
fn the_example_of_the_manual() {
    let (x, y) = (2, 0);
    let mut bytes = Vec::new();
    // Offset 0: the header.
    bytes.extend(b"DMAR");
    bytes.extend([152, 0, 0, 0, 1, 0]);
    bytes.extend([0; 26]);
    bytes.extend([38, 1]);
    bytes.extend([0; 10]);
    // Offset 48: the first IOMMU, with 00:04.0 and 00:05.0.
    bytes.extend([0, 0, 32, 0, 0, 0, 0, 0]);
    bytes.extend(0xfed9_0000_u64.to_le_bytes());
    bytes.extend([1, 8, 0, 0, 0, 0, 4, 0]);
    bytes.extend([1, 8, 0, 0, 0, 0, 5, 0]);
    // Offset 80: the second one, with all that is behind 00:07.0.
    bytes.extend([0, 0, 24, 0, 0, 0, 0, 0]);
    bytes.extend(0xfed9_1000_u64.to_le_bytes());
    bytes.extend([2, 8, 0, 0, 0, 0, 7, 0]);
    // Offset 104: the third one, with all others, the I/O APIC and the HPET.
    bytes.extend([0, 0, 32, 0, 1, 0, 0, 0]);
    bytes.extend(0xfed9_2000_u64.to_le_bytes());
    bytes.extend([3, 8, 0, 0, x, 0, 31, 7]);
    bytes.extend([4, 8, 0, 0, y, 0, 31, 6]);
    // Offset 136: a block about a cache in 00:05.0.
    bytes.extend([5, 0, 16, 0, 1, 0, 0, 0]);
    bytes.extend([1, 8, 0, 0, 0, 0, 5, 0]);
    assert_eq!(bytes.len(), 152);
    fix_sum(&mut bytes);
    for found in read_all(&bytes) {
        let found = found.unwrap();
        assert_eq!(
            found.units,
            [(0xfed9_0000, 1), (0xfed9_1000, 1), (0xfed9_2000, 1)]
        );
        for (place, expected) in [
            (at(0, 4, 0), 0),
            (at(0, 5, 0), 0),
            // "The specified bridge device and all its downstream devices."
            (at(0, 7, 0), 1),
            (at(1, 0, 0), 1),
            (at(2, 31, 7), 1),
            (at(0, 30, 0), 2),
            (at(0, 5, 1), 2),
            (at(0, 31, 7), 2),
            (at(3, 0, 0), 2),
        ] {
            assert_eq!(found.unit_of(place), Some(expected), "{place:#x}");
        }
        assert_eq!(found.controllers, BTreeSet::from([(x, at(0, 31, 7))]));
        assert_eq!(found.areas, BTreeSet::new());
    }
    let kept: Vec<_> = Kept::new(&bytes)
        .map(|block| (block.start.raw(), block.len))
        .collect();
    let registers = [0xfed9_0000, 0xfed9_1000, 0xfed9_2000];
    assert_eq!(kept, registers.map(|start| (start, 0x1000)));
}

/// "With Intel's, one is there for all devices that no other one names, or else each PCI device
/// that the kernel finds at boot is named."
#[test]
fn each_device_must_have_an_iommu() {
    // The second bus is behind 00:1c.0, which has only bus 3.
    let scopes = [
        scope(ENDPOINT, 0, 0, &[(3, 0)]),
        scope(BRIDGE, 0, 0, &[(0x1c, 0)]),
        scope(IO_APIC, 2, 0xff, &[(0, 0)]),
    ];
    let named = [unit(false, 0, 0, 0xfed9_0000, &scopes)];
    finds(&named, |found| {
        assert!(!found.has_rest());
        for (place, unit) in [
            (at(0, 3, 0), Some(0)),
            (at(0, 0x1c, 0), Some(0)),
            (at(3, 0, 0), Some(0)),
            (at(3, 31, 7), Some(0)),
            (at(0, 3, 1), None),
            (at(0, 2, 7), None),
            (at(2, 31, 7), None),
            (at(4, 0, 0), None),
        ] {
            assert_eq!(found.unit_of(place), unit, "{place:#x}");
            if let Behind::Core(description) = &found.behind {
                let is_named = description.check_device(place).is_ok();
                assert_eq!(is_named, unit.is_some(), "{place:#x}");
            }
        }
    });
    let with_rest = [&named[..], &[unit(true, 0, 0, 0xfed9_1000, &[])]].concat();
    finds(&with_rest, |found| {
        assert!(found.has_rest());
        assert_eq!(found.unit_of(at(4, 0, 0)), Some(1));
        if let Behind::Core(description) = &found.behind {
            assert_eq!(description.check_device(at(4, 0, 0)), Ok(()));
        }
    });
}

/// Every PCI device is found, and nothing else. The first function says in bit 23 whether there
/// are others.
#[test]
fn the_search_finds_every_device() {
    const SEVERAL: u32 = 1 << 23;
    let devices = [
        (at(0, 0, 0), 0),
        (at(0, 3, 0), SEVERAL),
        // Functions can have gaps.
        (at(0, 3, 2), 0),
        (at(0, 3, 7), 0),
        (at(0, 4, 0), 1 << 16),
        (at(1, 0, 0), SEVERAL | 1 << 16),
        (at(1, 0, 1), 0),
        (at(0x80, 31, 0), 0),
        (at(255, 31, 0), SEVERAL),
        (at(255, 31, 7), SEVERAL),
    ];
    let mut search = Search::ALL;
    let mut found = Vec::new();
    while let Some(place) = search.place() {
        let device = devices.iter().find(|(other, _)| *other == place);
        let (name, kind) = device.map_or((u32::MAX, u32::MAX), |(_, kind)| (0x1234_8086, *kind));
        if search.next(name, kind) {
            found.push(place);
        }
    }
    assert_eq!(found, devices.map(|(place, _)| place));
}

/// Two IOMMUs, and areas for a keyboard and the graphics chip.
#[test]
fn a_laptop() {
    let graphics = scope(ENDPOINT, 0, 0, &[(2, 0)]);
    let keyboard = scope(ENDPOINT, 0, 0, &[(0x14, 0)]);
    let blocks = [
        unit(false, 0, 0, 0xfed9_0000, std::slice::from_ref(&graphics)),
        rest(),
        area(0, 0x7b00_0000, 0x7b01_ffff, &[keyboard]),
        area(0, 0x7c00_0000, 0x7fff_ffff, &[graphics]),
    ];
    finds(&blocks, |found| {
        assert_eq!(found.unit_of(at(0, 2, 0)), Some(0));
        assert_eq!(found.unit_of(at(0, 0x14, 0)), Some(1));
        let areas = [
            (at(0, 0x14, 0), 0x7b00_0000, 0x7b01_ffff),
            (at(0, 2, 0), 0x7c00_0000, 0x7fff_ffff),
        ];
        assert_eq!(found.areas, BTreeSet::from(areas));
    });
    let kept: Vec<_> = Kept::new(&table(&blocks))
        .map(|block| (block.start.raw(), block.len))
        .collect();
    let expected = [
        (0xfed9_0000, 0x1000),
        (0xfed9_1000, 0x1000),
        (0x7b00_0000, 0x2_0000),
        (0x7c00_0000, 0x400_0000),
    ];
    assert_eq!(kept, expected);
}

/// The bits 3:0 of the size are a power of two, and the others are reserved.
#[test]
fn registers_can_take_several_pages() {
    let big = unit(
        false,
        3,
        0,
        0xfed8_0000,
        &[scope(ENDPOINT, 0, 0, &[(2, 0)])],
    );
    finds(&[big, rest()], |found| {
        assert_eq!(found.units[0], (0xfed8_0000, 8));
    });
}

/// "Each subsequent pair resides on the bus directly behind the bus of the device identified by
/// the previous pair."
#[test]
fn a_path_leads_through_bridges() {
    let first = 0x7b00_0000;
    let blocks = [
        rest(),
        area(
            0,
            first,
            first + 0xfff,
            &[
                scope(ENDPOINT, 0, 0, &[(0x1c, 0), (0, 1)]),
                scope(ENDPOINT, 0, 0, &[(7, 0), (0, 0), (5, 3)]),
                // It can also start at another bus.
                scope(ENDPOINT, 0, 1, &[(0, 0), (6, 0)]),
            ],
        ),
    ];
    finds(&blocks, |found| {
        let places: Vec<u16> = found.areas.iter().map(|area| area.0).collect();
        assert_eq!(places, [at(2, 5, 3), at(2, 6, 0), at(3, 0, 1)]);
    });
    // The same for the scope of an IOMMU and for an I/O APIC.
    let deep = unit(
        false,
        0,
        0,
        0xfed9_0000,
        &[
            scope(BRIDGE, 0, 0, &[(7, 0), (0, 0)]),
            scope(IO_APIC, 9, 0, &[(0x1c, 0), (4, 0)]),
        ],
    );
    finds(&[deep, rest()], |found| {
        assert_eq!(found.unit_of(at(1, 0, 0)), Some(0));
        assert_eq!(found.unit_of(at(2, 9, 0)), Some(0));
        assert_eq!(found.unit_of(at(1, 1, 0)), Some(1));
        assert!(found.controllers.contains(&(9, at(3, 4, 0))));
    });
}

/// A bridge that was not set up leads nowhere. Whatever the reader does then, it must not give
/// the area to another device.
#[test]
fn a_path_can_lead_nowhere() {
    let device = scope(ENDPOINT, 0, 0, &[(0x1d, 0), (3, 0)]);
    let blocks = [rest(), area(0, 0x7b00_0000, 0x7b00_0fff, &[device])];
    for found in read_all(&table(&blocks)) {
        assert!(found.is_err() || found.is_ok_and(|found| found.areas.is_empty()));
    }
}

/// "For forward compatibility, software skips structures it does not comprehend." The same goes
/// for entries of a kind that is "reserved for future use".
#[test]
fn unknown_parts_are_skipped() {
    let blocks = [
        block(99, &[1, 2, 3], &[]),
        unit(
            false,
            0,
            0,
            0xfed9_0000,
            &[
                scope(77, 0, 0, &[(9, 0)]),
                scope(NAMED_BY_ACPI, 1, 0, &[(0x15, 0)]),
                scope(ENDPOINT, 0, 0, &[(2, 0)]),
            ],
        ),
        block(4, &[0, 0, 0, 1, b'X', 0], &[]),
        rest(),
        block(0xffff, &[], &[]),
    ];
    finds(&blocks, |found| {
        assert_eq!(found.units.len(), 2);
        assert_eq!(found.unit_of(at(0, 9, 0)), Some(1));
        assert_eq!(found.unit_of(at(0, 0x15, 0)), Some(0));
        assert_eq!(found.unit_of(at(0, 2, 0)), Some(0));
    });
}

/// "It must be enumerated by BIOS after all other" ones. If a table breaks this rule, a reader
/// can refuse it. But if it takes the table, devices that another block names belong there.
#[test]
fn the_iommu_for_all_others_may_not_be_the_last() {
    let named = unit(
        false,
        0,
        0,
        0xfed9_0000,
        &[scope(ENDPOINT, 0, 0, &[(2, 0)])],
    );
    for found in read_all(&table(&[rest(), named])).into_iter().flatten() {
        let unit = found.unit_of(at(0, 2, 0)).unwrap();
        assert_eq!(found.units[unit].0, 0xfed9_0000);
        let unit = found.unit_of(at(0, 3, 0)).unwrap();
        assert_eq!(found.units[unit].0, 0xfed9_1000);
    }
}

// What cannot be used.

/// "There is one group of buses", interrupts can be limited, "and the firmware says where each
/// interrupt controller is".
#[test]
fn some_computers_are_refused() {
    let named = |group, registers| {
        unit(
            false,
            0,
            group,
            registers,
            &[scope(ENDPOINT, 0, 0, &[(2, 0)])],
        )
    };
    finds(&[named(0, 0xfed9_0000), rest()], |_| ());
    // No IOMMU.
    is_refused(&table(&[]));
    // Two for all others.
    let second = unit(true, 0, 0, 0xfed9_0000, &[]);
    is_refused(&table(&[second, rest()]));
    // Another group of buses.
    is_refused(&table(&[named(1, 0xfed9_0000), rest()]));
    // Bit 0 of the flags.
    is_refused(&table_with(0, &[rest()]));
    // The I/O APIC 2 is missing.
    let other = unit(
        true,
        0,
        0,
        0xfed9_1000,
        &[scope(IO_APIC, 3, 0, &[(0x1e, 7)])],
    );
    is_refused(&table(&[other]));
    // Registers at an impossible address, or twice at the same one.
    for registers in [0, 0xfed9_0800, u64::MAX - 0xfff, 0xfed9_1000] {
        is_refused(&table(&[named(0, registers), rest()]));
    }
}

/// "The firmware's table is not damaged, and does not contradict itself."
#[test]
fn contradictions_are_refused() {
    let device = scope(ENDPOINT, 0, 0, &[(2, 0)]);
    let one = |registers, scopes: &[Vec<u8>]| unit(false, 0, 0, registers, scopes);
    let first = one(0xfed8_0000, std::slice::from_ref(&device));
    // A device behind two IOMMUs, also if one of them has a whole bus, in both orders.
    let bus = one(0xfed8_1000, &[scope(BRIDGE, 0, 0, &[(7, 0)])]);
    let behind = one(0xfed8_2000, &[scope(ENDPOINT, 0, 2, &[(5, 0)])]);
    let same = one(0xfed8_3000, std::slice::from_ref(&device));
    finds(&[first.clone(), bus.clone(), rest()], |_| ());
    is_refused(&table(&[first.clone(), same, rest()]));
    is_refused(&table(&[bus.clone(), behind.clone(), rest()]));
    is_refused(&table(&[behind, bus, rest()]));
    // The same one may name a device twice.
    let twice = one(0xfed8_0000, &[device.clone(), device]);
    finds(&[twice, rest()], |found| {
        assert_eq!(found.unit_of(at(0, 2, 0)), Some(0));
    });
    // The registers of the first one have 32 Pages, and contain those of the second.
    is_refused(&table(&[unit(false, 5, 0, 0xfed8_0000, &[]), rest()]));
    is_refused(&table(&[rest(), unit(false, 5, 0, 0xfed8_0000, &[])]));
    // An I/O APIC at two places.
    let other = one(0xfed8_0000, &[scope(IO_APIC, 2, 0, &[(0x1f, 0)])]);
    is_refused(&table(&[other, rest()]));
}

/// Bits 1 and 3 of the flags: the firmware asks not to use an x2APIC, which the kernel always
/// does, or no IOMMU. Bit 2 only says something about the firmware.
#[test]
fn the_firmware_can_ask_for_no_iommu() {
    for (flags, is_right) in [
        (0b0001, true),
        (0b0101, true),
        (0b0011, false),
        (0b1001, false),
    ] {
        for found in read_all(&table_with(flags, &[rest()])) {
            assert_eq!(found.is_ok(), is_right, "{flags:#b}: {found:x?}");
        }
    }
}

/// Reads a table with the core, and returns which places nobody may connect if only these
/// IOMMUs can force accesses through the caches.
fn unlimited(blocks: &[Vec<u8>], can_force: &[bool]) -> impl Fn(u16) -> bool + use<> {
    let found = core(&table(blocks), bridges, &[2]).unwrap();
    let mut all = [false; MAX_UNITS];
    all[..can_force.len()].copy_from_slice(can_force);
    let Behind::Core(description) = found.behind else {
        panic!("this is the reader by hand");
    };
    let places = description.unlimited(&all);
    move |place| places.contains(place)
}

/// "Such devices stay blocked": those behind an IOMMU without Snoop Control.
#[test]
fn places_that_can_pass_the_caches() {
    let blocks = [
        unit(
            false,
            0,
            0,
            0xfed8_0000,
            &[scope(ENDPOINT, 0, 0, &[(2, 0)])],
        ),
        unit(false, 0, 0, 0xfed8_1000, &[scope(BRIDGE, 0, 0, &[(7, 0)])]),
        rest(),
    ];
    for (can_force, expected) in [
        ([true, true, true], [false, false, false, false, false]),
        ([false, true, true], [true, false, false, false, false]),
        ([true, false, true], [false, true, true, false, false]),
        ([true, true, false], [false, false, false, true, true]),
    ] {
        let is_unlimited = unlimited(&blocks, &can_force);
        let places = [at(0, 2, 0), at(0, 7, 0), at(2, 31, 7), at(3, 0, 0), 0xffff];
        assert_eq!(places.map(is_unlimited), expected, "{can_force:?}");
    }
    // 00:1d.0 should be a bridge, but nothing is behind it yet. So nobody knows which devices
    // the first IOMMU will get. That does not matter if it can do the same as the others.
    let hidden = [
        unit(
            false,
            0,
            0,
            0xfed8_0000,
            &[scope(BRIDGE, 0, 0, &[(0x1d, 0)])],
        ),
        rest(),
    ];
    let is_unlimited = unlimited(&hidden, &[false, true]);
    assert!(is_unlimited(at(9, 0, 0)));
    let is_unlimited = unlimited(&hidden, &[true, true]);
    assert!(!is_unlimited(at(9, 0, 0)));
}

/// Section 8.9 and bit 2 of the flags in section 8.3.1: "system software must not Set the SNP
/// field in any leaf second-stage paging structure entries" for such a device. So the kernel
/// cannot limit it safely.
#[test]
fn some_devices_must_pass_the_caches() {
    let special = |flags: u8| {
        let mut device = scope(ENDPOINT, 0, 0, &[(3, 0)]);
        device[2] = flags;
        [rest(), block(6, &[0; 4], &[device])]
    };
    for flags in 0..32 {
        let is_unlimited = unlimited(&special(flags), &[true]);
        assert_eq!(is_unlimited(at(0, 3, 0)), flags & 1 << 2 != 0, "{flags:#b}");
        assert!(!is_unlimited(at(0, 3, 1)));
        assert!(!is_unlimited(at(0, 2, 7)));
    }
}

/// Such an area is never allowed. A reader can refuse the table or leave out the area.
#[track_caller]
fn is_never_allowed(first: u64, last: u64) {
    let device = [scope(ENDPOINT, 0, 0, &[(0x14, 0)])];
    for found in read_all(&table(&[rest(), area(0, first, last, &device)])) {
        assert!(
            found.as_ref().map_or(true, |found| found.areas.is_empty()),
            "{first:#x} to {last:#x}: {found:x?}"
        );
    }
}

/// The last byte comes after the first, and both exist.
#[test]
fn impossible_areas_are_never_allowed() {
    for (first, last) in [
        (0x7b00_1000, 0x7b00_0fff),
        (0x7b00_1000, 0x1000),
        (0, u64::MAX),
        (u64::MAX - 0xfff, u64::MAX),
    ] {
        is_never_allowed(first, last);
    }
    // Of a device in another group.
    let device = [scope(ENDPOINT, 0, 0, &[(0x14, 0)])];
    is_refused(&table(&[
        rest(),
        area(1, 0x7b00_0000, 0x7b00_0fff, &device),
    ]));
}

/// "The base address of each RMRR region must be 4KB aligned and the size must be an integer
/// multiple of 4KB." The page says that a device "reaches exactly these areas", and that the
/// table "is not damaged".
#[test]
fn areas_with_a_part_of_a_page_are_never_allowed() {
    is_never_allowed(0x7b00_0800, 0x7b00_1fff);
    is_never_allowed(0x7b00_0000, 0x7b00_1800);
}

/// A length of 0 would never end, and others would leave the table or the block.
#[test]
fn wrong_lengths_are_refused() {
    let scopes = [scope(ENDPOINT, 0, 0, &[(2, 0)])];
    let good = [
        unit(false, 0, 0, 0xfed9_0000, &scopes),
        rest(),
        area(0, 0x7b00_0000, 0x7b00_0fff, &scopes),
    ];
    let whole = table(&good);
    let starts = [48, 48 + good[0].len(), 48 + good[0].len() + good[1].len()];
    for (index, start) in starts.into_iter().enumerate() {
        let right = good[index].len();
        // Shorter than the header of a block, than one of this kind, or in the middle of an
        // entry. Or longer than the table.
        let fixed = if index == 2 { 24 } else { 16 };
        let lengths = (0..fixed).chain([right - 1, right - 2, right + 200, 0xffff]);
        for length in lengths {
            let mut wrong = whole.clone();
            let length = u16::try_from(length).unwrap().to_le_bytes();
            wrong[start + 2..start + 4].copy_from_slice(&length);
            fix_sum(&mut wrong);
            is_refused(&wrong);
        }
        // The entry in this block: no path, half a pair, or behind the end.
        for length in [0, 1, 5, 6, 7, 9, 10, 255] {
            let mut wrong = whole.clone();
            wrong[start + fixed + 1] = length;
            fix_sum(&mut wrong);
            is_refused(&wrong);
        }
    }
}

/// Only the length says where a block of an unknown kind ends. It cannot be shorter than its own
/// header, even if what follows looks like another block, as it does here with 2.
#[test]
fn wrong_lengths_of_unknown_blocks_are_refused() {
    let unknown = block(99, &4_u16.to_le_bytes(), &[]);
    let whole = table(&[unknown, rest()]);
    for length in [0, 1, 2, 3, 200] {
        let mut wrong = whole.clone();
        wrong[50] = length;
        fix_sum(&mut wrong);
        is_refused(&wrong);
    }
    for found in read_all(&whole) {
        assert_eq!(found.unwrap().units.len(), 1);
    }
}

/// The header and the sum.
#[test]
fn damaged_tables_are_refused() {
    let good = table(&[rest()]);
    for length in 0..good.len() {
        is_refused(&good[..length]);
    }
    for (place, value) in [
        (0, b'X'),
        (4, 47),
        (4, 255),
        (7, 1),
        (9, good[9] ^ 1),
        (60, 7),
    ] {
        let mut wrong = good.clone();
        wrong[place] = value;
        is_refused(&wrong);
    }
    let mut wrong = good;
    wrong[0] = b'X';
    fix_sum(&mut wrong);
    is_refused(&wrong);
}

/// Whatever a byte holds, the reader comes to an end, and never says that a device has no
/// IOMMU if one is there for all others.
#[test]
fn any_byte_can_be_wrong() {
    let scopes = [
        scope(BRIDGE, 0, 0, &[(7, 0), (0, 0)]),
        scope(HPET, 0, 0, &[(0x1e, 6)]),
    ];
    let good = table(&[
        unit(false, 0, 0, 0xfed9_0000, &scopes),
        rest(),
        area(0, 0x7b00_0000, 0x7b00_0fff, &scopes[..1]),
    ]);
    let step = if cfg!(miri) { 29 } else { 1 };
    for place in (0..good.len()).step_by(step) {
        for value in (0..=255).step_by(step) {
            let mut wrong = good.clone();
            wrong[place] = value;
            fix_sum(&mut wrong);
            for found in read_all(&wrong).into_iter().flatten() {
                assert!(!found.has_rest() || found.has_unit(at(9, 9, 1)));
                for (_, first, last) in found.areas {
                    assert!(first < last && first % 4096 == 0 && last % 4096 == 4095);
                }
            }
        }
    }
}

// The reader by hand.

const DAMAGED: &str = "the table is damaged";

fn take<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N], &'static str> {
    let part = bytes.get(at..at + N).ok_or(DAMAGED)?;
    Ok(part.try_into().unwrap())
}

fn by_hand(bytes: &[u8], bridges: Bridges, controllers: &[u8]) -> Result<Found, String> {
    Ok(read_by_hand(bytes, bridges, controllers)?)
}

fn read_by_hand(bytes: &[u8], bridges: Bridges, controllers: &[u8]) -> Result<Found, &'static str> {
    let length = usize::try_from(u32::from_le_bytes(take(bytes, 4)?)).unwrap();
    let table = bytes.get(..length).ok_or(DAMAGED)?;
    let sum = table.iter().fold(0_u8, |sum, byte| sum.wrapping_add(*byte));
    if take(table, 0)? != *b"DMAR" || length < 48 || sum != 0 {
        return Err(DAMAGED);
    }
    if table[37] & 1 == 0 {
        return Err("interrupts cannot be limited");
    }
    if table[37] & 0b1010 != 0 {
        return Err("the firmware wants no IOMMU or no x2APIC");
    }
    let mut found = Found::default();
    let mut rest = &table[48..];
    while !rest.is_empty() {
        let kind = u16::from_le_bytes(take(rest, 0)?);
        let length = usize::from(u16::from_le_bytes(take(rest, 2)?));
        if length < 4 || length > rest.len() {
            return Err(DAMAGED);
        }
        let (block, others) = rest.split_at(length);
        rest = others;
        match kind {
            0 => read_unit(block, bridges, &mut found)?,
            1 => read_area(block, bridges, &mut found)?,
            _ => {}
        }
    }
    if found.units.is_empty() {
        return Err("there is no IOMMU");
    }
    let is_named = |number: &u8| found.controllers.iter().any(|(named, _)| named == number);
    if !controllers.iter().all(is_named) {
        return Err("the place of an interrupt controller is not known");
    }
    Ok(found)
}

fn read_unit(block: &[u8], bridges: Bridges, found: &mut Found) -> Result<(), &'static str> {
    let registers = u64::from_le_bytes(take(block, 8)?);
    if take(block, 6)? != [0, 0] {
        return Err("there is another group of buses");
    }
    let pages = 1 << (block[5] & 0xf);
    let ends_before = |start: u64, pages: u64, other: u64| start + 4096 * pages <= other;
    let is_known = |(other, count): &(u64, u64)| {
        registers >> 52 == 0
            && !ends_before(registers, pages, *other)
            && !ends_before(*other, *count, registers)
    };
    let is_known = found.units.iter().any(is_known);
    let is_aligned = registers.is_multiple_of(4096 * pages);
    if registers == 0 || !is_aligned || is_known || registers >> 52 != 0 {
        return Err("the registers of an IOMMU have an impossible address");
    }
    let unit = found.units.len();
    found.units.push((registers, pages));
    let Behind::ByHand { named, rest } = &mut found.behind else {
        return Err("this is the other reader");
    };
    if block[4] & 1 == 1 && rest.replace(unit).is_some() {
        return Err("two IOMMUs are for all other devices");
    }
    for (kind, number, place) in read_scopes(&block[16..], bridges)? {
        let place = place.ok_or("a path leads nowhere")?;
        let is_same = |(other, at): &(u8, u16)| *other == number && *at != place;
        if kind == IO_APIC && found.controllers.iter().any(is_same) {
            return Err("an interrupt controller has two places");
        }
        match kind {
            ENDPOINT | HPET | NAMED_BY_ACPI => named.push((place..=place, unit)),
            BRIDGE => {
                named.push((place..=place, unit));
                if let Some((first, last)) = bridges(place) {
                    let places = u16::from(first) << 8..=u16::from(last) << 8 | 0xff;
                    named.push((places, unit));
                }
            }
            IO_APIC => {
                found.controllers.insert((number, place));
                named.push((place..=place, unit));
            }
            _ => {}
        }
    }
    for (index, (places, unit)) in named.iter().enumerate() {
        let is_other = |(others, other): &(RangeInclusive<u16>, usize)| {
            other != unit && others.start() <= places.end() && places.start() <= others.end()
        };
        if named[..index].iter().any(is_other) {
            return Err("a device is behind two IOMMUs");
        }
    }
    Ok(())
}

fn read_area(block: &[u8], bridges: Bridges, found: &mut Found) -> Result<(), &'static str> {
    let first = u64::from_le_bytes(take(block, 8)?);
    let last = u64::from_le_bytes(take(block, 16)?);
    if take(block, 6)? != [0, 0] {
        return Err("there is another group of buses");
    }
    if first % 4096 != 0 || last % 4096 != 4095 || last < first || last >> 52 != 0 {
        return Err("an area is impossible");
    }
    for (_, _, place) in read_scopes(&block[24..], bridges)? {
        let place = place.ok_or("a path leads nowhere")?;
        found.areas.insert((place, first, last));
    }
    Ok(())
}

/// Returns the kind, the number and the place of each entry. The place is missing if the path
/// leads through something that is no bridge.
type Scope = (u8, u8, Option<u16>);

fn read_scopes(mut bytes: &[u8], bridges: Bridges) -> Result<Vec<Scope>, &'static str> {
    let mut scopes = Vec::new();
    while !bytes.is_empty() {
        let [kind, length, _, _, number, bus] = take(bytes, 0)?;
        let length = usize::from(length);
        if length < 8 || length % 2 != 0 || length > bytes.len() {
            return Err(DAMAGED);
        }
        let (entry, others) = bytes.split_at(length);
        bytes = others;
        let mut bus = Some(bus);
        let mut place = None;
        for pair in entry[6..].chunks(2) {
            let [device, function] = [pair[0], pair[1]].map(u16::from);
            if device > 31 || function > 7 {
                return Err("there is no such device");
            }
            place = bus.map(|bus| at(u16::from(bus), device, function));
            bus = place.and_then(bridges).map(|(first, _)| first);
        }
        scopes.push((kind, number, place));
    }
    Ok(scopes)
}
