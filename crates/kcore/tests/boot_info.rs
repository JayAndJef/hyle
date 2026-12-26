//! Where the fields of the boot information are, counted from the table in
//! `docs/spec/abi.md`, "Boot information". Programs of another version read it as well, so
//! the places matter and not only the names.

use core::mem::{offset_of, size_of};

use abi::{BootInfo, LAST_WORDS, LAST_WORDS_LENGTH, PowerOff};

/// The numbers before `power_off`: 11 single ones, 3 for `pci` and 11 for `screen`.
const BEFORE: usize = 11 + 3 + 11;

#[test]
fn the_new_fields_are_where_the_table_says() {
    assert_eq!(offset_of!(BootInfo, power_off), BEFORE * 8);
    assert_eq!(size_of::<PowerOff>(), 6 * 8);
    let boot_disk = (BEFORE + 6) * 8;
    assert_eq!(offset_of!(BootInfo, boot_disk), boot_disk);
    let text_size = boot_disk + 2 * 8;
    assert_eq!(offset_of!(BootInfo, text_size), text_size);
    let untyped = text_size + 8;
    assert_eq!(offset_of!(BootInfo, untyped), untyped);
    let devices = untyped + 200 * 16;
    assert_eq!(offset_of!(BootInfo, devices), devices);
    let text = devices + 150 * 16;
    assert_eq!(offset_of!(BootInfo, text), text);
    assert_eq!(size_of::<BootInfo>(), text + 2048);
    assert!(size_of::<BootInfo>() <= 2 * 4096, "it has two Pages");
}

#[test]
fn the_numbers_for_switching_off_have_the_order_of_the_table() {
    let places = [
        offset_of!(PowerOff, control_a),
        offset_of!(PowerOff, kind_a),
        offset_of!(PowerOff, control_b),
        offset_of!(PowerOff, kind_b),
        offset_of!(PowerOff, command),
        offset_of!(PowerOff, enable),
    ];
    assert_eq!(places, [0, 8, 16, 24, 32, 40]);
    let nothing = PowerOff::default();
    let numbers = [
        nothing.control_a,
        nothing.kind_a,
        nothing.control_b,
        nothing.kind_b,
        nothing.command,
        nothing.enable,
    ];
    assert_eq!(numbers, [0; 6], "all are 0 if the kernel does not know");
}

#[test]
fn the_numbers_spell_what_they_should() {
    assert_eq!(BootInfo::MAGIC, 0x6879_6c65_0000_0009);
    assert_eq!(BootInfo::MAGIC.to_be_bytes()[..4], *b"hyle");
    assert_eq!(BootInfo::TEXT, 2048);
    // `docs/spec/kernel-text.md`, "If the first program stops".
    assert_eq!(LAST_WORDS.to_be_bytes(), *b"hylestop");
    // 10 registers of 8 bytes.
    assert_eq!(LAST_WORDS_LENGTH, 80);
}
