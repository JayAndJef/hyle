//! Tests of `kcore::acpi` with tables made by hand from the ACPI specification, damaged
//! tables and random ones. `docs/design/devices.md`, "Finding the controllers", says
//! what the kernel reads from them.
//!
//! The design does not name the errors, so the tests only ask for some error.
#![expect(clippy::unwrap_used, reason = "a helper that fails must stop the test")]

#[path = "common/wires.rs"]
mod wires;

use kcore::acpi::{Controllers, Root, list_entry, table_length};
use kcore::addr::PhysAddr;
use proptest::prelude::*;
use proptest::sample::Index;
use proptest::test_runner::Config;

use wires::{FIRST_MESSAGE, INTERRUPTS, TIMER, Wire, interrupt, sources, wire};

/// The size of the header that every table except the RSDP starts with.
const HEADER: usize = 36;

/// Changes the byte at `place` so that the sum of all bytes is 0, as every table needs.
fn seal(bytes: &mut [u8], place: usize) {
    bytes[place] = 0;
    let sum = bytes.iter().fold(0_u8, |sum, byte| sum.wrapping_add(*byte));
    bytes[place] = sum.wrapping_neg();
}

/// The RSDP: signature, checksum, OEM, revision, and the address of the RSDT. From
/// revision 2 on also a length, the address of the XSDT, and a checksum of everything.
fn rsdp(revision: u8, narrow: u32, wide: u64) -> Vec<u8> {
    let mut bytes = b"RSD PTR \0BOCHS ".to_vec();
    bytes.push(revision);
    bytes.extend(narrow.to_le_bytes());
    seal(&mut bytes, 8);
    if revision >= 2 {
        bytes.extend(36_u32.to_le_bytes());
        bytes.extend(wide.to_le_bytes());
        bytes.extend([0; 4]);
        seal(&mut bytes, 32);
    }
    bytes
}

/// A table with its header: signature, length, revision, checksum, and who made it.
fn table(signature: [u8; 4], contents: &[u8]) -> Vec<u8> {
    let mut bytes = signature.to_vec();
    let length = u32::try_from(HEADER + contents.len()).unwrap();
    bytes.extend(length.to_le_bytes());
    bytes.extend([3, 0]);
    bytes.extend(b"BOCHS BXPC    \x01\0\0\0BXPC\x01\0\0\0");
    assert_eq!(bytes.len(), HEADER);
    bytes.extend(contents);
    seal(&mut bytes, 9);
    bytes
}

/// An entry of the MADT that the kernel must understand, or skip.
#[derive(Clone, Copy, Debug)]
enum Entry {
    /// Type 0: a processor.
    Processor,
    /// Type 1: an I/O APIC, with the address of its registers and the number of its
    /// first line.
    Controller { address: u32, base: u32 },
    /// Type 2: one of the numbers 0 to 15 arrives on this line, with these flags.
    Override { number: u8, line: u32, flags: u16 },
    /// Type 3: a line for a non-maskable interrupt.
    Reserved { line: u32 },
    /// Type 4: the pin of a processor for non-maskable interrupts. This is no line.
    ProcessorPin,
    /// A type that no version of the specification has yet.
    Unknown,
}

/// The flags of an override. Bits 0 and 1 are the polarity, bits 2 and 3 the trigger
/// mode, and 0 means as usual for the bus.
const AS_USUAL: u16 = 0;
const HIGH: u16 = 1;
const LOW: u16 = 3;
const CHANGES: u16 = 1 << 2;
const STAYS: u16 = 3 << 2;

impl Entry {
    fn bytes(self) -> Vec<u8> {
        let mut bytes = Vec::new();
        match self {
            Self::Processor => bytes.extend([0, 8, 0, 0, 1, 0, 0, 0]),
            Self::Controller { address, base } => {
                bytes.extend([1, 12, 0, 0]);
                bytes.extend(address.to_le_bytes());
                bytes.extend(base.to_le_bytes());
            }
            Self::Override {
                number,
                line,
                flags,
            } => {
                bytes.extend([2, 10, 0, number]);
                bytes.extend(line.to_le_bytes());
                bytes.extend(flags.to_le_bytes());
            }
            Self::Reserved { line } => {
                bytes.extend([3, 8, 0, 0]);
                bytes.extend(line.to_le_bytes());
            }
            Self::ProcessorPin => bytes.extend([4, 6, 0xff, 0, 0, 1]),
            Self::Unknown => bytes.extend([0x7f, 5, 1, 2, 3]),
        }
        assert_eq!(bytes.len(), usize::from(bytes[1]));
        bytes
    }
}

/// The MADT: where the processors find their own controller, flags, then the entries.
fn madt(entries: &[Entry]) -> Vec<u8> {
    let bytes: Vec<u8> = entries.iter().flat_map(|entry| entry.bytes()).collect();
    raw_madt(&bytes)
}

/// The MADT with any bytes after its two fixed numbers.
fn raw_madt(entries: &[u8]) -> Vec<u8> {
    let mut contents = 0xfee0_0000_u32.to_le_bytes().to_vec();
    contents.extend(1_u32.to_le_bytes());
    contents.extend(entries);
    table(*b"APIC", &contents)
}

/// Reads a MADT that must be right, and tells how many lines each controller has.
fn read(entries: &[Entry], lines: &[u8]) -> Controllers {
    let mut controllers = Controllers::new(&madt(entries)).unwrap();
    for (index, count) in lines.iter().enumerate() {
        controllers.set_lines(index, *count);
    }
    controllers
}

/// A line in numbers: the address of its controller, the pin, whether it stays active,
/// and whether it is active low.
type Line = (u64, u8, bool, bool);

fn line(controllers: &Controllers, number: u64) -> Option<Line> {
    let line = controllers.line(interrupt(number))?;
    let address = controllers.address(line.controller).unwrap();
    Some((address.raw(), line.pin, line.stays_active, line.active_low))
}

const FIRST: u64 = 0xfec0_0000;

/// One I/O APIC at the usual place, whose lines start at 0.
const USUAL: Entry = Entry::Controller {
    address: 0xfec0_0000,
    base: 0,
};

/// What QEMU describes: number 0 arrives on line 2, and four PCI interrupts stay active
/// and are active high.
fn qemu() -> Vec<Entry> {
    let mut entries = vec![Entry::Processor, USUAL];
    entries.push(Entry::Override {
        number: 0,
        line: 2,
        flags: AS_USUAL,
    });
    entries.extend([5, 9, 10, 11].map(|number| Entry::Override {
        number,
        line: number.into(),
        flags: STAYS | HIGH,
    }));
    entries.push(Entry::ProcessorPin);
    entries
}

// The way to the MADT.

#[test]
fn an_old_root_leads_to_a_narrow_list() {
    let bytes = rsdp(0, 0x1ffe_2355, 0);
    assert_eq!(bytes.len(), 20);
    let root = Root::new(&bytes).unwrap();
    assert_eq!(
        (root.list, root.is_wide),
        (PhysAddr::new(0x1ffe_2355), false)
    );
    // AMBIGUOUS: whoever reads the RSDP does not know its length before. So more bytes
    // after an old one are allowed, whatever they are.
    let mut longer = bytes;
    longer.extend([0xee; 16]);
    let root = Root::new(&longer).unwrap();
    assert_eq!(
        (root.list, root.is_wide),
        (PhysAddr::new(0x1ffe_2355), false)
    );
}

#[test]
fn a_new_root_leads_to_a_wide_list() {
    let bytes = rsdp(2, 0x1ffe_2355, 0x12_3456_789a_bcde);
    assert_eq!(bytes.len(), 36);
    let root = Root::new(&bytes).unwrap();
    let list = PhysAddr::new(0x12_3456_789a_bcde);
    assert_eq!((root.list, root.is_wide), (list, true));
}

/// "It checks lengths and checksums".
#[test]
fn a_damaged_root_is_refused() {
    for bytes in [rsdp(0, 0x1ffe_2355, 0), rsdp(2, 0x1ffe_2355, 0x1ffe_2399)] {
        for len in 0..bytes.len() {
            assert!(Root::new(&bytes[..len]).is_err(), "{len} bytes");
        }
        // Every byte counts for one of the two sums.
        for place in 0..bytes.len() {
            let mut damaged = bytes.clone();
            damaged[place] ^= 0x10;
            assert!(Root::new(&damaged).is_err(), "byte {place}");
        }
        // Right sums do not make another signature right.
        let mut other = bytes.clone();
        other[0] = b'X';
        seal(&mut other[..20], 8);
        if other.len() > 20 {
            seal(&mut other, 32);
        }
        assert!(Root::new(&other).is_err());
    }
}

/// "Returns the length that a table's header gives, from its first 36 bytes."
#[test]
fn a_table_says_how_long_it_is() {
    for len in [0, 1, 8, 300] {
        let bytes = table(*b"XSDT", &vec![7; len]);
        assert_eq!(table_length(&bytes[..HEADER]), Ok(HEADER + len));
    }
    let bytes = table(*b"XSDT", &[]);
    for len in 0..HEADER {
        assert!(table_length(&bytes[..len]).is_err(), "{len} bytes");
    }
    // Shorter than its own header.
    for length in [0_u32, 1, 35] {
        let mut wrong = bytes.clone();
        wrong[4..8].copy_from_slice(&length.to_le_bytes());
        seal(&mut wrong, 9);
        assert!(table_length(&wrong).is_err(), "{length}");
    }
}

/// The XSDT has addresses of 8 bytes and the RSDT of 4. Both follow the header, so those
/// of 8 bytes are not aligned.
#[test]
fn a_list_has_an_address_in_each_entry() {
    let addresses = [0x1ffe_1a2b, 0xffff_fff1, 0x1ffe_0001];
    let narrow = addresses.map(|address: u32| address.to_le_bytes()).concat();
    let list = table(*b"RSDT", &narrow);
    for (index, address) in addresses.into_iter().enumerate() {
        let entry = list_entry(&list, false, index);
        assert_eq!(entry, Some(PhysAddr::new(address.into())));
    }
    let far = [0x12_3456_789a_bcde_u64, 3, u64::MAX - 1];
    let wide = far.map(u64::to_le_bytes).concat();
    let wide = table(*b"XSDT", &wide);
    for (index, address) in far.into_iter().enumerate() {
        let entry = list_entry(&wide, true, index);
        assert_eq!(entry, Some(PhysAddr::new(address)));
    }
    for (list, is_wide) in [(&list, false), (&wide, true)] {
        for index in [3, 4, 100, usize::MAX / 8, usize::MAX / 4, usize::MAX] {
            assert_eq!(list_entry(list, is_wide, index), None, "{index}");
        }
        // The last entry is not complete.
        let cut = &list[..list.len() - 1];
        assert_eq!(list_entry(cut, is_wide, 2), None);
        for len in [0, 4, HEADER - 1, HEADER] {
            assert_eq!(list_entry(&list[..len], is_wide, 0), None);
        }
    }
}

// How interrupts are wired.

/// The computer that most tests run on. "In QEMU, for example, number 0 arrives on line
/// 2, so there is no number 2."
#[test]
fn qemu_has_one_controller_with_24_lines() {
    let controllers = read(&qemu(), &[24]);
    assert_eq!(controllers.address(0), Some(PhysAddr::new(FIRST)));
    assert_eq!(controllers.address(1), None);
    let expected = |number: u64| {
        let pin = u8::try_from(number).unwrap();
        match number {
            0 => Some((FIRST, 2, false, false)),
            2 => None,
            // "active high, unless the table says otherwise", which it does not.
            5 | 9 | 10 | 11 => Some((FIRST, pin, true, false)),
            1..=15 => Some((FIRST, pin, false, false)),
            // "stay active until served and are active low, as PCI requires".
            16..=23 => Some((FIRST, pin, true, true)),
            _ => None,
        }
    };
    for number in 0..INTERRUPTS {
        assert_eq!(line(&controllers, number), expected(number), "{number}");
    }
    let found = controllers.sources().map(Wire::from);
    assert_eq!(found, sources().map(Wire::from));
    assert_eq!(found[2], Wire::Missing);
    assert_eq!(found[130], Wire::Message);
    assert_eq!(found[176], Wire::Timer);
}

/// "Numbers 0 to 15 report changes and are active high, unless the table says otherwise."
#[test]
fn an_override_can_change_how_a_line_works() {
    for (flags, stays_active, active_low) in [
        (AS_USUAL, false, false),
        (HIGH, false, false),
        (LOW, false, true),
        (CHANGES, false, false),
        (CHANGES | HIGH, false, false),
        (CHANGES | LOW, false, true),
        (STAYS, true, false),
        (STAYS | HIGH, true, false),
        (STAYS | LOW, true, true),
    ] {
        for to in [9, 20] {
            let entry = Entry::Override {
                number: 9,
                line: to,
                flags,
            };
            let controllers = read(&[USUAL, entry], &[24]);
            let pin = u8::try_from(to).unwrap();
            let expected = Some((FIRST, pin, stays_active, active_low));
            assert_eq!(line(&controllers, 9), expected, "flags {flags:#x}");
            // The others are as usual.
            assert_eq!(line(&controllers, 8), Some((FIRST, 8, false, false)));
            assert_eq!(line(&controllers, 21), Some((FIRST, 21, true, true)));
            let source = Wire::from(controllers.sources()[9]);
            assert_eq!(source == Wire::StaysActive, stays_active);
        }
    }
}

/// "Each line has one number": "The number that the line would have by itself, below 16 or
/// above, then does not exist."
#[test]
fn an_override_takes_the_line_of_another_number() {
    let moved = |number, line| Entry::Override {
        number,
        line,
        flags: AS_USUAL,
    };
    let controllers = read(&[USUAL, moved(0, 2), moved(7, 20)], &[24]);
    assert_eq!(line(&controllers, 0), Some((FIRST, 2, false, false)));
    assert_eq!(line(&controllers, 7), Some((FIRST, 20, false, false)));
    // Nothing arrives at the lines 0 and 7 either: their numbers arrive elsewhere.
    for missing in [2, 20] {
        assert_eq!(line(&controllers, missing), None);
        let source = controllers.sources()[usize::try_from(missing).unwrap()];
        assert_eq!(Wire::from(source), Wire::Missing);
    }
    // Two that change places.
    let controllers = read(&[USUAL, moved(3, 4), moved(4, 3)], &[24]);
    assert_eq!(line(&controllers, 3), Some((FIRST, 4, false, false)));
    assert_eq!(line(&controllers, 4), Some((FIRST, 3, false, false)));
    // A chain: 0 arrives on 2, and 2 on 6. So only 6 does not exist.
    let controllers = read(&[USUAL, moved(0, 2), moved(2, 6)], &[24]);
    assert_eq!(line(&controllers, 0), Some((FIRST, 2, false, false)));
    assert_eq!(line(&controllers, 2), Some((FIRST, 6, false, false)));
    assert_eq!(line(&controllers, 6), None);
}

/// "If two overrides name one line, only the first one counts."
#[test]
fn a_line_belongs_to_the_first_override() {
    for (first, second) in [(0, 5), (5, 0)] {
        let moved = |number, flags| Entry::Override {
            number,
            line: 2,
            flags,
        };
        let entries = [moved(first, STAYS), USUAL, moved(second, AS_USUAL)];
        let controllers = read(&entries, &[24]);
        let expected = Some((FIRST, 2, true, false));
        assert_eq!(line(&controllers, first.into()), expected);
        assert_eq!(line(&controllers, 2), None);
        // AMBIGUOUS: does the second number not exist, or does it arrive on its own line,
        // as without the second override? "Only the first one counts" says the latter.
        let pin = second;
        let expected = Some((FIRST, pin, false, false));
        assert_eq!(line(&controllers, second.into()), expected);
    }
}

/// "Lines that the table reserves for non-maskable interrupts have no number either."
/// Entries of type 4 are about pins of processors, and take no line away.
#[test]
fn reserved_lines_have_no_number() {
    let entries = [
        Entry::Reserved { line: 8 },
        USUAL,
        Entry::Override {
            number: 0,
            line: 2,
            flags: AS_USUAL,
        },
        Entry::Reserved { line: 2 },
        Entry::Reserved { line: 17 },
        Entry::Reserved { line: 0xffff_ffff },
        Entry::ProcessorPin,
    ];
    let controllers = read(&entries, &[24]);
    for number in [0, 2, 8, 17] {
        assert_eq!(line(&controllers, number), None, "{number}");
    }
    assert_eq!(line(&controllers, 1), Some((FIRST, 1, false, false)));
    assert_eq!(line(&controllers, 16), Some((FIRST, 16, true, true)));
}

/// Several controllers, in any order, with a hole between their lines.
#[test]
fn several_controllers_share_the_numbers() {
    let entries = [
        Entry::Controller {
            address: 0xfec0_2000,
            base: 56,
        },
        USUAL,
        Entry::Override {
            number: 0,
            line: 30,
            flags: LOW,
        },
        Entry::Controller {
            address: 0xfec0_1000,
            base: 24,
        },
        Entry::Controller {
            address: 0xfec0_3000,
            base: 120,
        },
        Entry::Override {
            number: 1,
            line: 130,
            flags: AS_USUAL,
        },
    ];
    let mut controllers = Controllers::new(&madt(&entries)).unwrap();
    let counts = [
        (0xfec0_0000, 24),
        (0xfec0_1000, 16),
        (0xfec0_2000, 1),
        (0xfec0_3000, 24),
    ];
    for index in 0..4 {
        let address = controllers.address(index).unwrap().raw();
        let count = counts.iter().find(|(at, _)| *at == address);
        controllers.set_lines(index, count.unwrap().1);
    }
    assert_eq!(controllers.address(4), None);
    for (number, expected) in [
        (0, Some((0xfec0_1000, 6, false, true))),
        // Above 127 there are messages, but the line exists.
        (1, Some((0xfec0_3000, 10, false, false))),
        (2, Some((0xfec0_0000, 2, false, false))),
        (23, Some((0xfec0_0000, 23, true, true))),
        (24, Some((0xfec0_1000, 0, true, true))),
        (30, None),
        (39, Some((0xfec0_1000, 15, true, true))),
        (40, None),
        (55, None),
        (56, Some((0xfec0_2000, 0, true, true))),
        (57, None),
        (119, None),
        (120, Some((0xfec0_3000, 0, true, true))),
        (127, Some((0xfec0_3000, 7, true, true))),
        (128, None),
        (130, None),
    ] {
        assert_eq!(line(&controllers, number), expected, "{number}");
    }
}

/// "How many lines a controller has is not in the table: the `kernel` crate […] tells
/// `kcore`."
#[test]
fn a_line_exists_only_if_its_controller_has_it() {
    for count in [1, 16, 24, 120, 240, 255] {
        let controllers = read(&[USUAL], &[count]);
        for number in 0..FIRST_MESSAGE {
            let exists = number < count.into();
            assert_eq!(line(&controllers, number).is_some(), exists);
        }
    }
    // An override to a line that no controller has: the number does not exist, and its own
    // line stays without one.
    for far in [24, 200, u32::MAX] {
        let entry = Entry::Override {
            number: 5,
            line: far,
            flags: AS_USUAL,
        };
        let controllers = read(&[USUAL, entry], &[24]);
        assert_eq!(line(&controllers, 5), None);
        assert_eq!(line(&controllers, 6), Some((FIRST, 6, false, false)));
    }
    // The first line of this controller is so high that the last ones have no number of
    // 32 bits.
    let entry = Entry::Controller {
        address: 0xfec0_1000,
        base: 0xffff_fff0,
    };
    let controllers = read(&[entry, USUAL], &[24, 24]);
    assert_eq!(line(&controllers, 0), Some((FIRST, 0, false, false)));
}

/// "an override for one of the numbers 0 to 15 wins": there are no others.
#[test]
fn an_override_for_another_number_does_not_count() {
    let entry = Entry::Override {
        number: 20,
        line: 4,
        flags: LOW | STAYS,
    };
    let controllers = read(&[USUAL, entry], &[24]);
    assert_eq!(line(&controllers, 4), Some((FIRST, 4, false, false)));
    assert_eq!(line(&controllers, 20), Some((FIRST, 20, true, true)));
}

/// "Up to 8 I/O APICs".
#[test]
fn there_are_at_most_8_controllers() {
    let entry = |index: u32| Entry::Controller {
        address: 0xfec0_0000 + 0x1000 * index,
        base: 8 * index,
    };
    let entries: Vec<Entry> = (0..9).map(entry).collect();
    let controllers = read(&entries[..8], &[8; 8]);
    let expected = Some((FIRST + 0x7000, 7, true, true));
    assert_eq!(line(&controllers, 63), expected);
    assert_eq!(line(&controllers, 64), None);
    assert!(Controllers::new(&madt(&entries)).is_err());
}

/// The kernel needs only three types of entries, and skips the others by their length.
#[test]
fn other_entries_are_skipped() {
    let entries = [
        Entry::Unknown,
        Entry::Processor,
        Entry::Unknown,
        USUAL,
        Entry::ProcessorPin,
        Entry::Unknown,
    ];
    let controllers = read(&entries, &[24]);
    assert_eq!(line(&controllers, 23), Some((FIRST, 23, true, true)));
    // The shortest and the longest entry.
    let mut bytes = vec![0x80, 2];
    bytes.extend([0x81, 255]);
    bytes.extend([1; 253]);
    bytes.extend(USUAL.bytes());
    let controllers = Controllers::new(&raw_madt(&bytes)).unwrap();
    assert_eq!(controllers.address(0), Some(PhysAddr::new(FIRST)));
    assert_eq!(controllers.address(1), None);
}

/// "It checks lengths and checksums".
#[test]
fn a_damaged_table_is_refused() {
    let bytes = madt(&qemu());
    assert!(Controllers::new(&bytes).is_ok());
    for len in 0..bytes.len() {
        assert!(Controllers::new(&bytes[..len]).is_err(), "{len} bytes");
    }
    for place in 0..bytes.len() {
        let mut damaged = bytes.clone();
        damaged[place] ^= 0x04;
        assert!(Controllers::new(&damaged).is_err(), "byte {place}");
    }
    // Another table, with a right sum.
    assert!(Controllers::new(&table(*b"FACP", &bytes[HEADER..])).is_err());
    // Too short for the two fixed numbers.
    for len in [0, 4, 7] {
        assert!(Controllers::new(&table(*b"APIC", &vec![0; len])).is_err());
    }
}

/// An entry says how long it is. That can be too little for its type, too little for its
/// own two bytes, or more than the table has.
#[test]
fn an_entry_with_a_wrong_length_is_refused() {
    let entries = [
        USUAL,
        Entry::Override {
            number: 0,
            line: 2,
            flags: 0,
        },
        Entry::Reserved { line: 3 },
    ];
    for entry in entries {
        let right = entry.bytes();
        for length in 0..right.len() {
            // The bytes after it fit to the length that it claims.
            let mut wrong = right.clone();
            wrong[1] = u8::try_from(length).unwrap();
            if length >= 2 {
                wrong.truncate(length);
            }
            let read = Controllers::new(&raw_madt(&wrong));
            assert!(read.is_err(), "{entry:?} with {length} bytes");
        }
        let mut cut = Entry::Processor.bytes();
        cut.extend(&right[..right.len() - 1]);
        assert!(Controllers::new(&raw_madt(&cut)).is_err(), "{entry:?}");
        let mut long = right;
        long[1] += 1;
        assert!(Controllers::new(&raw_madt(&long)).is_err(), "{entry:?}");
    }
    // Entries of any type, with a length of 0 or 1: the kernel must not stay there.
    for kind in [0, 4, 0x7f, 0xff] {
        for length in [0, 1] {
            let bytes = [kind, length, 0, 0, 0, 0, 0, 0];
            assert!(Controllers::new(&raw_madt(&bytes)).is_err());
        }
    }
    // Only half of an entry's first two bytes.
    assert!(Controllers::new(&raw_madt(&[0x7f])).is_err());
}

// Random tables.

/// What the design says about a table in which no two overrides are about the same number
/// or the same line, and no two controllers have the same line.
fn expected(entries: &[Entry], counts: &[u8], number: u64) -> Option<Line> {
    if number >= FIRST_MESSAGE {
        return None;
    }
    let moved = |entry: &Entry| match *entry {
        Entry::Override {
            number: from,
            line,
            flags,
        } if u64::from(from) == number => Some((u64::from(line), flags)),
        _ => None,
    };
    let is_taken =
        |entry: &Entry| matches!(entry, Entry::Override { line, .. } if u64::from(*line) == number);
    let own = entries.iter().find_map(moved);
    if own.is_none() && entries.iter().any(is_taken) {
        return None;
    }
    let (at, flags) = own.unwrap_or((number, AS_USUAL));
    let is_reserved =
        |entry: &Entry| matches!(entry, Entry::Reserved { line } if u64::from(*line) == at);
    if entries.iter().any(is_reserved) {
        return None;
    }
    let controllers = entries.iter().filter_map(|entry| match *entry {
        Entry::Controller { address, base } => Some((u64::from(address), u64::from(base))),
        _ => None,
    });
    let (address, base) = controllers
        .zip(counts)
        .find(|((_, base), count)| (*base..*base + u64::from(**count)).contains(&at))?
        .0;
    let pin = u8::try_from(at - base).unwrap();
    Some(if number < 16 {
        (address, pin, flags & STAYS == STAYS, flags & LOW == LOW)
    } else {
        (address, pin, true, true)
    })
}

/// Controllers whose lines do not overlap, and up to 16 overrides of different numbers to
/// different lines, in any order.
fn sensible_table() -> impl Strategy<Value = (Vec<Entry>, Vec<u8>)> {
    let controllers = prop::collection::vec((0..12_u32, 1..60_u8), 1..=8);
    let flags = prop::sample::select(vec![0, 1, 3, 4, 5, 7, 12, 13, 15]);
    let moved = prop::collection::vec(prop::option::weighted(0.3, (any::<Index>(), flags)), 16);
    let reserved = prop::collection::vec(0..150_u32, 0..4);
    let order = any::<prop::sample::Index>();
    (controllers, moved, reserved, order).prop_map(|(controllers, moved, reserved, order)| {
        let (mut entries, mut counts) = (Vec::new(), Vec::new());
        let mut base = 0;
        for ((hole, count), index) in controllers.into_iter().zip(0..) {
            // Mostly without a hole.
            base += hole.saturating_sub(8);
            let address = 0xfec0_0000 + 0x1000 * index;
            entries.push(Entry::Controller { address, base });
            counts.push(count);
            base += u32::from(count);
        }
        let mut free: Vec<u32> = (0..140).collect();
        let mut others = vec![Entry::Processor, Entry::ProcessorPin, Entry::Unknown];
        for (number, moved) in (0..).zip(moved) {
            if let Some((line, flags)) = moved {
                let line = free.swap_remove(line.index(free.len().min(40)));
                others.push(Entry::Override {
                    number,
                    line,
                    flags,
                });
            }
        }
        others.extend(reserved.into_iter().map(|line| Entry::Reserved { line }));
        // The controllers keep their order, because `counts` has the same.
        let at = order.index(others.len());
        let last = others.split_off(at);
        others.extend(entries);
        others.extend(last);
        (others, counts)
    })
}

/// Checks what must hold for every table that the reader accepts: "Each line has one
/// number", and every line exists.
fn is_sane(controllers: &Controllers, counts: &[u8]) -> Result<(), TestCaseError> {
    let mut seen = Vec::new();
    let sources = controllers.sources().map(Wire::from);
    for (number, source) in (0..INTERRUPTS).zip(sources) {
        let line = controllers.line(interrupt(number));
        let wire = match &line {
            _ if number == TIMER => Wire::Timer,
            _ if number >= FIRST_MESSAGE => Wire::Message,
            None => Wire::Missing,
            Some(line) if line.stays_active => Wire::StaysActive,
            Some(_) => Wire::Changes,
        };
        prop_assert_eq!(source, wire);
        let Some(line) = line else { continue };
        prop_assert!(number < FIRST_MESSAGE && line.pin < counts[line.controller]);
        prop_assert!(controllers.address(line.controller).is_some());
        let place = (line.controller, line.pin);
        prop_assert!(!seen.contains(&place), "{:?} has two numbers", place);
        seen.push(place);
    }
    Ok(())
}

proptest! {
    #![proptest_config(Config {
        cases: if cfg!(miri) { 2 } else { 1000 },
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn a_random_table_is_read_as_the_design_says((entries, counts) in sensible_table()) {
        let controllers = read(&entries, &counts);
        for number in 0..INTERRUPTS {
            let found = line(&controllers, number);
            prop_assert_eq!(found, expected(&entries, &counts, number), "{}", number);
        }
        is_sane(&controllers, &counts)?;
    }

    /// Bytes that make no sense, with a right sum, a right signature and a right length.
    /// The reader "must never leave them, whatever they contain".
    #[test]
    fn a_damaged_random_table_stops_nobody(
        (entries, _) in sensible_table(),
        changes in prop::collection::vec((any::<Index>(), 0..16_u8), 1..6),
        counts in prop::collection::vec(any::<u8>(), 8),
    ) {
        let mut bytes: Vec<u8> = entries.iter().flat_map(|entry| entry.bytes()).collect();
        for (place, value) in changes {
            let place = place.index(bytes.len());
            bytes[place] = value;
        }
        if let Ok(mut controllers) = Controllers::new(&raw_madt(&bytes)) {
            for (index, count) in counts.iter().enumerate() {
                if controllers.address(index).is_some() {
                    controllers.set_lines(index, *count);
                }
            }
            // Two controllers can now have the same first line, and then their lines are
            // different ones with the same number.
            is_sane(&controllers, &counts)?;
        }
    }

    #[test]
    fn random_bytes_stop_nobody(bytes in prop::collection::vec(any::<u8>(), 0..120)) {
        let _ = Root::new(&bytes);
        let _ = table_length(&bytes);
        for index in [0, 1, 20, usize::MAX] {
            let _ = list_entry(&bytes, true, index);
            let _ = list_entry(&bytes, false, index);
        }
        prop_assert!(Controllers::new(&bytes).is_err());
        let _ = Controllers::new(&raw_madt(&bytes));
        let mut other = bytes;
        other.splice(..0, *b"RSD PTR ");
        prop_assert!(Root::new(&other[..8]).is_err());
        let _ = Root::new(&other);
    }
}

/// [`wire`] is what the other tests tell the core, so it must be what QEMU has.
#[test]
fn the_other_tests_use_the_lines_of_qemu() {
    let controllers = read(&qemu(), &[24]);
    for number in 0..FIRST_MESSAGE {
        let exists = line(&controllers, number).is_some();
        assert_eq!(wire(number).is_line(), exists, "{number}");
    }
}
