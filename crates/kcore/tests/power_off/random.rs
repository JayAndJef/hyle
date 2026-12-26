//! Random tables, slightly damaged ones, and bytes that make no sense.

use std::cell::Cell;

use abi::PowerOff;
use kcore::acpi::{Fadt, OffKinds, is_dsdt, is_fadt, is_ssdt};
use proptest::prelude::*;
use proptest::sample::{Index, select};
use proptest::test_runner::{Config, TestCaseError, TestRunner};

use super::paper::decide;
use super::tables::{Definition, Entry, Extended, HEADER, Plan, dsdt, seal, ssdt, switch, table};

fn config(cases: u32) -> Config {
    Config {
        cases: if cfg!(miri) { 2 } else { cases },
        failure_persistence: None,
        ..Config::default()
    }
}

/// A port for one of the two control registers.
fn control_port() -> impl Strategy<Value = u16> {
    prop_oneof![Just(0x604), 1..=0xfffe_u16, 0xfff0..=0xfffe_u16]
}

/// Numbers for switching off that a computer could have.
fn possible() -> impl Strategy<Value = PowerOff> {
    let command = prop_oneof![
        1 => Just((0, 0)),
        3 => (1..=0xffff_u64, 0..=255_u64),
    ];
    let second = prop::option::of((control_port(), 0..8_u64));
    (control_port(), 0..8_u64, second, command).prop_map(
        |(control_a, kind_a, second, (command, enable))| {
            let (control_b, kind_b) = second.unwrap_or_default();
            PowerOff {
                control_a: control_a.into(),
                kind_a,
                control_b: control_b.into(),
                kind_b,
                command,
                enable,
            }
        },
    )
}

/// A FADT that says this about the ports, in one of the ways that exist.
fn fadt_for(wanted: PowerOff) -> impl Strategy<Value = Vec<u8>> {
    let length = select(vec![116, 129, 132, 147, 148, 183, 184, 195, 196, 244, 276]);
    let numbers = (any::<u32>(), any::<u64>(), any::<u32>(), 1..=255_u8);
    let choices = (any::<[bool; 2]>(), any::<[u32; 2]>(), any::<u8>());
    let unused = (any::<u32>(), any::<[u8; 2]>(), any::<bool>());
    let all = (length, numbers, choices, unused);
    all.prop_map(move |(length, numbers, (is_new, other, kind), unused)| {
        let (old_dsdt, new_dsdt, flags, disable) = numbers;
        // Returns what is in the old place and in the extended one.
        let places = |port: u64, end: usize, is_new: bool, other: u32| {
            let old = u32::try_from(port).unwrap();
            if length < end {
                // Nobody can see the extended place.
                (old, Extended::port(other.into()))
            } else if is_new && port != 0 {
                (other, Extended::port(port))
            } else {
                (old, Extended { kind, address: 0 })
            }
        };
        let (old_a, new_a) = places(wanted.control_a, 184, is_new[0], other[0]);
        let (old_b, new_b) = places(wanted.control_b, 196, is_new[1], other[1]);
        let (command, [enable, disable]) = match (wanted.command, unused) {
            // Two ways to say that nothing is handed over.
            (0, (_, numbers, true)) => (0, numbers),
            (0, (command, _, false)) => (command, [0, 0]),
            // An `enable` of 0 needs a number that undoes it.
            (command, _) => {
                let enable = u8::try_from(wanted.enable).unwrap();
                (u32::try_from(command).unwrap(), [enable, disable])
            }
        };
        let plan = Plan {
            length,
            old_dsdt,
            new_dsdt,
            command,
            enable,
            disable,
            old_a,
            new_a,
            old_b,
            new_b,
            flags: flags & !(1 << 20),
        };
        plan.bytes()
    })
}

/// A number in one of its forms.
fn form(value: u64) -> impl Strategy<Value = Entry> {
    select(Entry::forms(u8::try_from(value).unwrap()))
}

/// Entries that mean nothing after the first two.
fn other_entries() -> impl Strategy<Value = Vec<Entry>> {
    let entry = prop_oneof![
        3 => (0..8_u64).prop_flat_map(form),
        1 => any::<u8>().prop_map(Entry::One),
        1 => Just(Entry::Other(b"ABCD".to_vec())),
    ];
    prop::collection::vec(entry, 0..4)
}

/// A definition that says these two numbers. Without a second port, there can be anything
/// in the place of the second number.
fn definition_for(wanted: PowerOff) -> impl Strategy<Value = Definition> {
    let (first, second) = (wanted.kind_a, wanted.kind_b);
    let both = u16::try_from(first | second << 8).unwrap();
    let nobody_needs_it = prop_oneof![
        any::<u64>().prop_map(Entry::Eight),
        any::<u8>().prop_map(|byte| Entry::One(byte.max(8))),
        Just(Entry::Other(b"ABCD".to_vec())),
        // Nothing at all: the list ends before it.
        Just(Entry::Other(vec![])),
    ];
    let second = if wanted.control_b == 0 {
        prop_oneof![form(second), nobody_needs_it].boxed()
    } else {
        form(second).boxed()
    };
    let several = (form(first), second, other_entries());
    let entries = prop_oneof![
        3 => several.prop_map(|(first, second, others)| [vec![first, second], others].concat()),
        1 => (0..3).prop_map(move |size| vec![match size {
            0 => Entry::Two(both),
            1 => Entry::Four(both.into()),
            _ => Entry::Eight(both.into()),
        }]),
    ];
    let widths = (any::<bool>(), 1..=4_u8);
    (entries, widths).prop_map(|(entries, (is_absolute, width))| Definition {
        is_absolute,
        width,
        entries,
    })
}

/// Bytes between the definitions. They hold no definition, but many of them look like the
/// start of one.
fn between() -> impl Strategy<Value = Vec<u8>> {
    let piece = prop_oneof![
        2 => prop::collection::vec(any::<u8>(), 0..6),
        2 => select(vec![
            b"_S5_".to_vec(),
            b"\x5c_S5_\x12\x04\x02\x01\x01".to_vec(),
            b"\x08_S5_".to_vec(),
            b"\x08_S4_\x12\x04\x02\x01\x01".to_vec(),
            b"\x08_S3_\x12\x04\x02\x00\x00".to_vec(),
            b"\x08_S5_\x0a\x12".to_vec(),
            b"\x08".to_vec(),
            b"\x08\x5c".to_vec(),
            b"\x12".to_vec(),
        ]),
    ];
    // A byte that is in no definition separates the pieces.
    prop::collection::vec(piece, 0..5).prop_map(|pieces| {
        let mut bytes = vec![0xa3];
        for piece in pieces {
            bytes.extend(piece);
            bytes.push(0xa3);
        }
        bytes
    })
}

/// A DSDT and up to 3 SSDTs, with this definition once or more often.
fn programs_with(definition: Definition) -> impl Strategy<Value = Vec<Vec<u8>>> {
    let bytes = definition.bytes();
    let program = prop::collection::vec((between(), any::<bool>()), 1..3);
    (
        prop::collection::vec(program, 1..=4),
        any::<Index>(),
        between(),
    )
        .prop_map(move |(mut programs, at, last)| {
            // At least one table has it.
            let index = at.index(programs.len());
            programs[index][0].1 = true;
            let contents = programs.into_iter().map(|pieces| {
                let pieces = pieces.into_iter().map(|(before, has_one)| {
                    let one = if has_one { &bytes[..] } else { &[] };
                    [&before[..], one].concat()
                });
                [pieces.collect::<Vec<_>>().concat(), last.clone()].concat()
            });
            let programs = contents.enumerate().map(|(index, contents)| match index {
                0 => dsdt(&contents),
                _ => ssdt(&contents),
            });
            programs.collect()
        })
}

/// Numbers, and tables from which the kernel must find exactly these.
fn found_again() -> impl Strategy<Value = (PowerOff, Vec<u8>, Vec<Vec<u8>>)> {
    possible().prop_flat_map(|wanted| {
        let programs = definition_for(wanted).prop_flat_map(programs_with);
        (Just(wanted), fadt_for(wanted), programs)
    })
}

/// Changes to a few bytes of one of the tables, after its header.
fn damage() -> impl Strategy<Value = Vec<(Index, Index, u8)>> {
    let special = vec![
        0, 1, 2, 5, 7, 8, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x12, 0x40, 0x5c, 0xff,
    ];
    let value = prop_oneof![2 => select(special), 1 => any::<u8>()];
    prop::collection::vec((any::<Index>(), any::<Index>(), value), 1..5)
}

/// The places of the FADT and of the definitions that decide something. Random places would
/// mostly hit bytes that mean nothing.
fn places_that_matter(bytes: &[u8]) -> Vec<usize> {
    if is_fadt_by_hand(bytes) {
        let fields = Plan::FIELDS.iter().filter(|(at, _)| *at != 0);
        let places = fields.flat_map(|(at, len)| *at..at + len);
        return places.filter(|at| *at < bytes.len()).collect();
    }
    let names = (HEADER..bytes.len()).filter(|at| bytes[*at..].starts_with(b"_S5_"));
    let around = names.flat_map(|at| at.saturating_sub(2).max(HEADER)..(at + 16).min(bytes.len()));
    around.collect()
}

fn is_fadt_by_hand(bytes: &[u8]) -> bool {
    bytes.starts_with(b"FACP")
}

/// Counts what the page has said, to show that the random tables are worth their time.
#[derive(Default)]
struct Verdicts {
    known: Cell<u32>,
    nothing: Cell<u32>,
}

impl Verdicts {
    /// Compares the kernel with the page.
    fn compare(&self, fadt: &[u8], programs: &[Vec<u8>]) -> Result<(), TestCaseError> {
        let expected = decide(fadt, programs);
        let count = match expected {
            Some(_) => &self.known,
            None => &self.nothing,
        };
        count.set(count.get() + 1);
        prop_assert_eq!(switch(fadt, programs), expected);
        Ok(())
    }

    /// At least one of 10 tables says something, and one says nothing.
    fn are_mixed(&self) {
        let (known, nothing) = (self.known.get(), self.nothing.get());
        let least = (known + nothing) / 10;
        let is_mixed = known >= least && nothing >= least;
        assert!(cfg!(miri) || is_mixed, "{known} and {nothing}");
    }
}

/// The numbers come first, and then tables that say them. So nothing here reads a table but
/// the kernel.
#[test]
fn the_kernel_finds_the_numbers_that_were_written() {
    let mut runner = TestRunner::new(config(6_000));
    let result = runner.run(&found_again(), |(wanted, fadt, programs)| {
        prop_assert_eq!(switch(&fadt, &programs), Some(wanted));
        // The second decision must be right too, or comparing with it means nothing.
        prop_assert_eq!(decide(&fadt, &programs), Some(wanted));
        Ok(())
    });
    result.unwrap();
}

#[test]
fn both_decisions_are_the_same_for_damaged_tables() {
    let verdicts = Verdicts::default();
    let mut runner = TestRunner::new(config(20_000));
    // Mostly with a right sum, because otherwise the changes do not matter.
    let has_sum = prop::bool::weighted(0.9);
    let damaged = (found_again(), damage(), has_sum);
    let result = runner.run(&damaged, |((_, fadt, programs), damage, has_sum)| {
        let mut tables = [vec![fadt], programs].concat();
        for (which, place, value) in damage {
            let which = which.index(tables.len());
            let table = &mut tables[which];
            let places = places_that_matter(table);
            if !places.is_empty() {
                table[places[place.index(places.len())]] = value;
                if has_sum {
                    seal(table);
                }
            }
        }
        verdicts.compare(&tables[0], &tables[1..])
    });
    result.unwrap();
    verdicts.are_mixed();
}

/// Tables that lack their last bytes or have some too many, but have the right length and
/// sum for what is left.
#[test]
fn both_decisions_are_the_same_for_shorter_tables() {
    let verdicts = Verdicts::default();
    let mut runner = TestRunner::new(config(6_000));
    let cut = (found_again(), any::<[Index; 2]>(), any::<bool>());
    let result = runner.run(&cut, |((_, fadt, programs), [which, at], ends_inside)| {
        let mut tables = [vec![fadt], programs].concat();
        let which = which.index(tables.len());
        let bytes = &tables[which];
        let places = places_that_matter(bytes);
        let end = if ends_inside && !places.is_empty() {
            places[at.index(places.len())]
        } else {
            HEADER + at.index(bytes.len() - HEADER + 1)
        };
        let signature = bytes[..4].try_into().unwrap();
        tables[which] = table(signature, &bytes[HEADER..end]);
        verdicts.compare(&tables[0], &tables[1..])
    });
    result.unwrap();
    verdicts.are_mixed();
}

/// Definitions made of the bytes that matter, in any order, after a right start.
#[test]
fn both_decisions_are_the_same_for_any_list() {
    let special = vec![
        0, 0, 1, 1, 2, 4, 5, 6, 7, 8, 0x0a, 0x0a, 0x0a, 0x0b, 0x0c, 0x0e, 0x12, 0x41, 0x5c, 0xff,
    ];
    let list = prop::collection::vec(select(special), 0..24);
    let start = select(vec![
        &b"\x08_S5_\x12"[..],
        b"\x08\x5c_S5_\x12",
        b"\x08_S5_\x12\x3f\x02",
    ]);
    let definitions = prop::collection::vec((start, list), 1..3);
    let has_second = any::<bool>();
    let verdicts = Verdicts::default();
    let mut runner = TestRunner::new(config(20_000));
    let result = runner.run(&(definitions, has_second), |(definitions, has_second)| {
        let plan = Plan {
            old_b: if has_second { 0x1904 } else { 0 },
            ..super::tables::OLD
        };
        let contents = definitions
            .iter()
            .map(|(start, list)| [start, &list[..]].concat());
        let program = dsdt(&contents.collect::<Vec<_>>().concat());
        verdicts.compare(&plan.bytes(), &[program])
    });
    result.unwrap();
    let known = verdicts.known.get();
    assert!(
        cfg!(miri) || known >= 100,
        "only {known} lists say something"
    );
}

/// Reads bytes as each of the tables, in the order that the kernel uses.
fn read_all(first: &[u8], second: &[u8]) {
    for bytes in [first, second] {
        let _ = (is_fadt(bytes), is_dsdt(bytes), is_ssdt(bytes));
    }
    let mut kinds = OffKinds::new();
    kinds.read(second);
    kinds.read(first);
    if let Some(fadt) = Fadt::new(first) {
        let _ = (fadt.dsdt(), fadt.power_off(&kinds));
    }
}

/// The reader must never leave the bytes, whatever they contain: wrong sums, a length that
/// is not theirs, or not even a whole header.
#[test]
fn no_bytes_stop_the_kernel() {
    let start = select(vec![
        &b""[..],
        b"FACP",
        b"DSDT",
        b"FACP\xf4\0\0\0",
        b"FACP\xff\xff\xff\xff",
        b"SSDT\x30\0\0\0",
        b"DSDT\0\0\0\0",
    ]);
    let tail = select(vec![
        &b""[..],
        b"\x08_S5_",
        b"\x08_S5_\x12",
        b"\x08_S5_\x12\xff\xff\xff",
        b"\x08\x5c_S5_\x12\xc0\0\0\0\xff\x0e",
        b"\x08_S5_\x12\x0a\x04\x0a",
        b"\x08",
        b"\x08\x5c",
        b"_S5_",
    ]);
    let bytes = || {
        (
            start.clone(),
            prop::collection::vec(any::<u8>(), 0..300),
            tail.clone(),
        )
    };
    let mut runner = TestRunner::new(config(10_000));
    let result = runner.run(
        &(bytes(), bytes(), any::<bool>()),
        |(first, second, is_right)| {
            let [mut first, mut second] =
                [first, second].map(|(start, middle, end)| [start, &middle, end].concat());
            if is_right {
                for bytes in [&mut first, &mut second] {
                    if let Some(length) = bytes.get(4..8) {
                        assert_eq!(length.len(), 4);
                        let length = u32::try_from(bytes.len()).unwrap();
                        bytes[4..8].copy_from_slice(&length.to_le_bytes());
                    }
                    if bytes.len() >= HEADER {
                        seal(bytes);
                    }
                }
            }
            read_all(&first, &second);
            Ok(())
        },
    );
    result.unwrap();
}

/// Every shorter piece of tables that are right, also in the middle of their headers. Then the
/// same pieces as whole tables, with their own length and sum.
#[test]
fn no_piece_of_a_table_stops_the_kernel() {
    let fadt = super::tables::BOTH.bytes();
    let program = super::tables::five_and_six();
    for len in 0..=fadt.len() {
        read_all(&fadt[..len], &program[..len.min(program.len())]);
    }
    for len in 0..=fadt.len() - HEADER {
        let program = &program[HEADER..];
        let program = dsdt(&program[..len.min(program.len())]);
        read_all(&table(*b"FACP", &fadt[HEADER..][..len]), &program);
    }
}
