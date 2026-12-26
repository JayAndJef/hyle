//! What the definitions of `_S5_` say: the numbers that mean "off".

use super::every;
use super::tables::{
    BOTH, Definition, Entry, Extended, HEADER, Plan, dsdt, list_length, ssdt, switch,
};

/// The numbers for a computer with two ports.
fn kinds(programs: &[Vec<u8>]) -> Option<(u64, u64)> {
    let found = switch(&BOTH.bytes(), programs)?;
    Some((found.kind_a, found.kind_b))
}

/// The number for a computer with one port. The second one must then be 0.
fn only_kind(programs: &[Vec<u8>]) -> Option<u64> {
    let plan = Plan {
        old_b: 0,
        new_b: Extended::NONE,
        ..BOTH
    };
    let found = switch(&plan.bytes(), programs)?;
    assert_eq!((found.control_b, found.kind_b), (0, 0));
    Some(found.kind_a)
}

/// The numbers of a DSDT with one definition.
fn kinds_of(definition: &Definition) -> Option<(u64, u64)> {
    kinds(&[dsdt(&definition.bytes())])
}

fn entries(entries: &[Entry]) -> Definition {
    Definition::new(entries)
}

/// Something that is no number: the name of another object.
fn name() -> Entry {
    Entry::Other(b"ABCD".to_vec())
}

/// "An entry is a plain number if it is `0x00` or `0x01`, or `0x0a`, `0x0b`, `0x0c` or `0x0e`
/// with the 1, 2, 4 or 8 bytes of the number after it."
#[test]
fn a_number_has_up_to_five_forms() {
    for first in (0..8).step_by(every(7)) {
        for second in (0..8).step_by(every(7)) {
            for one in Entry::forms(first) {
                for other in Entry::forms(second) {
                    let definition = entries(&[one.clone(), other]);
                    let expected = Some((first.into(), second.into()));
                    assert_eq!(kinds_of(&definition), expected, "{definition:?}");
                    let found = only_kind(&[dsdt(&definition.bytes())]);
                    assert_eq!(found, Some(first.into()), "{definition:?}");
                }
            }
        }
    }
}

/// "With two or more entries, the first is `kind_a` and the second `kind_b`." The others mean
/// nothing, whatever they are.
#[test]
fn only_the_first_two_entries_count() {
    let two = [Entry::One(3), Entry::One(4)];
    let others = [
        vec![],
        vec![Entry::Short(false)],
        vec![Entry::Short(false), Entry::Short(false)],
        vec![Entry::One(200), Entry::Eight(u64::MAX)],
        vec![name()],
        vec![Entry::Other(vec![0xff]), Entry::One(0)],
        vec![Entry::One(1); 5],
    ];
    for others in others {
        let definition = entries(&[&two[..], &others].concat());
        assert_eq!(kinds_of(&definition), Some((3, 4)), "{definition:?}");
    }
    // As many as a list can have.
    let mut definition = entries(&vec![Entry::One(1); 255]);
    definition.entries[..2].clone_from_slice(&two);
    definition.width = 2;
    assert_eq!(kinds_of(&definition), Some((3, 4)));
}

/// "With only one, they are its two lowest bytes."
#[test]
fn a_single_entry_holds_both_numbers() {
    for first in 0..8_u8 {
        for second in (0..8_u8).step_by(every(3)) {
            let both = u16::from_le_bytes([first, second]);
            let expected = Some((first.into(), second.into()));
            for entry in [
                Entry::Two(both),
                Entry::Four(both.into()),
                Entry::Eight(both.into()),
                // "its two lowest bytes": the others do not count.
                Entry::Four(u32::from(both) | 0xabcd_0000),
                Entry::Eight(u64::from(both) | 0x0123_4567_89ab_0000),
            ] {
                let definition = entries(&[entry]);
                assert_eq!(kinds_of(&definition), expected, "{definition:?}");
            }
        }
        for entry in Entry::forms(first) {
            let definition = entries(&[entry]);
            let expected = Some((first.into(), 0));
            assert_eq!(kinds_of(&definition), expected, "{definition:?}");
        }
    }
    for wrong in [0x0008_u16, 0x0800, 0x0708, 0x0807, 0xff00, 0x00ff] {
        for entry in [Entry::Two(wrong), Entry::Four(wrong.into())] {
            assert_eq!(kinds_of(&entries(&[entry])), None, "{wrong:#x}");
        }
    }
    assert_eq!(kinds_of(&entries(&[Entry::One(8)])), None);
    assert_eq!(kinds_of(&entries(&[name()])), None);
}

/// "The length of the list, which takes 1 byte plus the number in the two highest bits of its
/// first byte".
#[test]
fn the_length_of_a_list_takes_1_to_4_bytes() {
    let usual = Definition::usual(5, 6);
    // Without more bytes, the length of a short list is the first byte alone.
    assert_eq!(usual.bytes()[6], 10);
    for width in 1..=4 {
        let definition = Definition {
            width,
            ..usual.clone()
        };
        assert_eq!(kinds_of(&definition), Some((5, 6)), "{width} bytes");
    }
    // Lists that need so many bytes. The two numbers come first, then a long text.
    for (width, length) in [(1, 40), (2, 100), (2, 4_000), (3, 5_000), (4, 1_100_000)] {
        let text = [&[0x0d][..], &vec![b'a'; length], &[0]].concat();
        let definition = Definition {
            width,
            ..entries(&[Entry::One(5), Entry::One(6), Entry::Other(text)])
        };
        assert_eq!(kinds_of(&definition), Some((5, 6)), "{length} bytes");
    }
    // The example of the ACPI specification: the lowest 4 bits come first.
    assert_eq!(list_length(0x1234, 3), [0x84, 0x23, 0x01]);
}

/// "`0x08`, then `0x5c` or nothing, then the four letters `_S5_`".
#[test]
fn the_name_can_start_at_the_root() {
    for is_absolute in [false, true] {
        let definition = Definition {
            is_absolute,
            ..Definition::usual(5, 6)
        };
        assert_eq!(kinds_of(&definition), Some((5, 6)));
    }
}

/// The name alone is no definition, and neither is one of something else than a list. So
/// they count for nothing: alone they say nothing, and beside a definition they do no harm.
#[test]
fn a_name_is_not_always_a_definition() {
    let list = &Definition::usual(1, 2).bytes()[5..];
    let with = |before: &[u8], name: &[u8; 4]| [before, name, list].concat();
    let others = [
        // Only used, or the name of a method, a field or a device.
        b"_S5_".to_vec(),
        with(&[], b"_S5_"),
        with(&[0x5c], b"_S5_"),
        with(&[0x70], b"_S5_"),
        with(&[0x14, 0x0a], b"_S5_"),
        with(&[0x5b, 0x82, 0x0f], b"_S5_"),
        // Another way to the name.
        with(&[0x08, 0x5e], b"_S5_"),
        with(&[0x08, 0x5c, 0x5c], b"_S5_"),
        with(&[0x08, 0x00], b"_S5_"),
        with(&[0x08, 0x2e, b'_', b'S', b'B', b'_'], b"_S5_"),
        // Another name.
        with(&[0x08], b"_S4_"),
        with(&[0x08], b"_S5W"),
        with(&[0x08], b"_s5_"),
        with(&[0x08], b"XS5_"),
        with(&[0x08, 0x5c], b"_S3_"),
        // Not a list, but a number, a text, a buffer, or a list of another kind.
        b"\x08_S5_\x0a\x05".to_vec(),
        b"\x08_S5_\x00".to_vec(),
        b"\x08_S5_\x0dabc\x00".to_vec(),
        b"\x08_S5_\x11\x05\x0a\x02\x01\x02".to_vec(),
        b"\x08_S5_\x13\x06\x04\x01\x02\x00\x00".to_vec(),
        b"\x08\x5c_S5_PKG_".to_vec(),
    ];
    let right = Definition::usual(5, 6).bytes();
    for other in others {
        // So that nothing after it looks like a part of it.
        let other = [&other[..], &[0xa3, 0xa3]].concat();
        assert_eq!(kinds(&[dsdt(&other)]), None, "{other:x?}");
        for both in [
            vec![dsdt(&[&other[..], &right].concat())],
            vec![dsdt(&[&right[..], &other].concat())],
            vec![dsdt(&other), ssdt(&right)],
            vec![dsdt(&right), ssdt(&other)],
        ] {
            assert_eq!(kinds(&both), Some((5, 6)), "{other:x?}");
        }
    }
}

/// "a number above 7": all 8 bytes of an entry count, not only the lowest.
#[test]
fn numbers_end_at_7() {
    let wrong = [
        Entry::One(8),
        Entry::One(0x0d),
        Entry::One(0xff),
        Entry::Two(8),
        Entry::Two(0x0105),
        Entry::Four(0x0001_0005),
        Entry::Four(0x8000_0000),
        Entry::Eight(8),
        Entry::Eight(0x1_0000_0005),
        Entry::Eight(1 << 63),
    ];
    for wrong in wrong {
        refused_where_a_number_is_needed(&wrong);
    }
}

/// "an entry that is no plain number where a number is needed".
#[test]
fn an_entry_must_be_a_plain_number() {
    let numbers = [0x00, 0x01, 0x0a, 0x0b, 0x0c, 0x0e];
    for first in (0..=255)
        .filter(|first| !numbers.contains(first))
        .step_by(every(31))
    {
        // What follows would be a fine number.
        let bytes = vec![first, 1, 0, 0, 0, 0, 0, 0, 0];
        refused_where_a_number_is_needed(&Entry::Other(bytes));
    }
}

/// Puts an entry into both places. Without a second port, no second number is needed.
fn refused_where_a_number_is_needed(wrong: &Entry) {
    let rest = [Entry::One(0), Entry::One(0)];
    let first = entries(&[&[wrong.clone(), Entry::One(5)], &rest[..]].concat());
    assert_eq!(kinds_of(&first), None, "{wrong:x?}");
    assert_eq!(only_kind(&[dsdt(&first.bytes())]), None, "{wrong:x?}");
    let second = entries(&[&[Entry::One(5), wrong.clone()], &rest[..]].concat());
    assert_eq!(kinds_of(&second), None, "{wrong:x?}");
    // "If there is no second port, `kind_b` is 0, whatever stands there."
    let found = only_kind(&[dsdt(&second.bytes())]);
    assert_eq!(found, Some(5), "{wrong:x?}");
    // "one of them has": a right definition beside it does not help.
    let right = Definition::usual(5, 5).bytes();
    for wrong in [first, second] {
        let wrong = wrong.bytes();
        for programs in [
            vec![dsdt(&right), ssdt(&wrong)],
            vec![dsdt(&wrong), ssdt(&right)],
            vec![dsdt(&[&right[..], &wrong].concat())],
            vec![dsdt(&[&wrong[..], &right].concat())],
        ] {
            assert_eq!(kinds(&programs), None, "{wrong:x?}");
        }
    }
}

/// The same for the second byte of a single entry.
#[test]
fn without_a_second_port_the_second_byte_does_not_count() {
    for both in [0x0005, 0x0705, 0x0805, 0xff05] {
        let definition = entries(&[Entry::Two(both)]);
        assert_eq!(only_kind(&[dsdt(&definition.bytes())]), Some(5));
    }
    for both in [0x0008, 0x0508] {
        let definition = entries(&[Entry::Two(both)]);
        assert_eq!(only_kind(&[dsdt(&definition.bytes())]), None);
    }
}

/// "from the DSDT and from all tables with the signature `SSDT`".
#[test]
fn a_definition_can_be_in_any_table() {
    let right = Definition::usual(5, 6).bytes();
    let filler = [0x10, 0x05, b'_', b'S', b'B', b'_'];
    assert_eq!(kinds(&[dsdt(&right)]), Some((5, 6)));
    for place in 0..10 {
        let mut programs = vec![dsdt(&filler)];
        for index in 0..10 {
            programs.push(ssdt(if index == place { &right } else { &filler }));
        }
        assert_eq!(kinds(&programs), Some((5, 6)), "SSDT {place}");
    }
}

#[test]
fn without_a_definition_nothing_is_known() {
    assert_eq!(kinds(&[dsdt(&[])]), None);
    assert_eq!(
        kinds(&[dsdt(&[0x08; 100]), ssdt(&[]), ssdt(&[0x12; 50])]),
        None
    );
    assert_eq!(only_kind(&[dsdt(&[])]), None);
}

/// "two definitions differ", and otherwise there can be as many as the firmware likes.
#[test]
fn several_definitions_must_agree() {
    let right = Definition::usual(5, 6);
    let absolute = Definition {
        is_absolute: true,
        ..right.clone()
    };
    let (right, absolute) = (right.bytes(), absolute.bytes());
    for programs in [
        vec![dsdt(&[&right[..], &right].concat())],
        vec![dsdt(&[&right[..], &[0xa3; 9], &absolute].concat())],
        vec![dsdt(&right), ssdt(&right)],
        vec![dsdt(&right), ssdt(&absolute), ssdt(&right), ssdt(&[])],
        vec![dsdt(&[]), ssdt(&right), ssdt(&[]), ssdt(&right)],
    ] {
        assert_eq!(kinds(&programs), Some((5, 6)));
        assert_eq!(only_kind(&programs), Some(5));
    }
    for (first, second) in [(4, 6), (5, 5), (6, 5), (0, 0), (0, 6), (5, 0)] {
        let other = Definition::usual(first, second).bytes();
        for programs in [
            vec![dsdt(&[&right[..], &other].concat())],
            vec![dsdt(&[&other[..], &right].concat())],
            vec![dsdt(&right), ssdt(&other)],
            vec![dsdt(&[]), ssdt(&other), ssdt(&right)],
            // Neither the majority nor the last one wins.
            vec![dsdt(&right), ssdt(&right), ssdt(&other)],
            vec![dsdt(&right), ssdt(&other), ssdt(&right)],
            vec![dsdt(&other), ssdt(&right), ssdt(&right)],
        ] {
            assert_eq!(kinds(&programs), None, "{first} and {second}");
            if first != 5 {
                assert_eq!(only_kind(&programs), None, "{first} and {second}");
            }
        }
    }
}

/// "Everything up to the last entry that counts must lie in the table." What comes later need
/// not.
#[test]
fn a_definition_can_run_out_of_its_table() {
    let forms: [fn(u8) -> Entry; 4] = [
        Entry::One,
        |value| Entry::Two(value.into()),
        |value| Entry::Four(value.into()),
        |value| Entry::Eight(value.into()),
    ];
    for form in forms {
        for width in 1..=4 {
            let definition = Definition {
                width,
                ..entries(&[form(5), form(6), form(1), form(1)])
            };
            let bytes = definition.bytes();
            let entry = form(5).bytes().len();
            // The byte 0x08, the name, 0x12, the length, and how many entries there are.
            let needed = 1 + 4 + 1 + usize::from(width) + 1 + 2 * entry;
            for len in (0..=bytes.len()).rev().step_by(every(5)) {
                let expected = if len >= needed { Some((5, 6)) } else { None };
                let found = kinds(&[dsdt(&bytes[..len])]);
                assert_eq!(found, expected, "{len} bytes of {definition:?}");
            }
        }
    }
    // A single entry.
    let bytes = entries(&[Entry::Four(0x0605)]).bytes();
    for len in 0..bytes.len() {
        assert_eq!(kinds(&[dsdt(&bytes[..len])]), None, "{len} bytes");
    }
}

/// A definition does not go on in the next table.
#[test]
fn tables_are_read_one_by_one() {
    let bytes = Definition::usual(5, 6).bytes();
    for at in 1..10 {
        let (start, end) = bytes.split_at(at);
        assert_eq!(kinds(&[dsdt(start), ssdt(end)]), None, "cut at {at}");
    }
}

/// Without an entry there is no number.
#[test]
fn an_empty_list_says_nothing() {
    // The bytes after it are no entries, even if they look like some.
    let bytes = [&entries(&[]).bytes()[..], &[0x0a, 5, 0x0a, 6]].concat();
    assert_eq!(kinds(&[dsdt(&bytes)]), None);
    assert_eq!(only_kind(&[dsdt(&bytes)]), None);
}

/// The first byte after the header, the last ones of the table, and all places between.
#[test]
fn a_definition_can_be_at_any_place() {
    let right = Definition::usual(5, 6).bytes();
    for before in (0..70).step_by(every(23)) {
        for after in [0, 1, 7] {
            let contents = [&vec![0x08; before][..], &right, &vec![0x5c; after]].concat();
            let program = dsdt(&contents);
            assert_eq!(program.len(), HEADER + before + right.len() + after);
            assert_eq!(kinds(&[program]), Some((5, 6)), "after {before} bytes");
        }
    }
}

/// Real ones have up to a few hundred KiB. The time must grow with the length, and not with
/// its square: then this test would take minutes.
#[test]
fn a_long_table_takes_no_long_time() {
    let right = Definition::usual(5, 6).bytes();
    let size = if cfg!(miri) { 2 << 10 } else { 2 << 20 };
    for filler in [&b"\x08"[..], b"\x08\x5c", b"\x08_S5", b"\x08_S5_", b"\x5c"] {
        let mut contents = filler.repeat(size / filler.len());
        contents.push(0xa3);
        contents.extend(&right);
        assert_eq!(kinds(&[dsdt(&contents)]), Some((5, 6)));
    }
}
