//! Tables and commands for an IOMMU of AMD, written by hand from the manual (48882, revision
//! 3.10). The stand-in for the kernel uses them, and so do the tests of the paper IOMMU.
//!
//! Nothing here comes from the code or its design. So if the code writes other values, one of
//! the two has misread the manual, or the manual allows both.

use crate::numbers::PROCESSOR;

/// "Present", in all entries of tables, and "valid" in the entry of a device.
pub const PRESENT: u64 = 1;
/// Bit 1 of the entry of a device: the information about translation is valid.
pub const TRANSLATES: u64 = 1 << 1;
/// Table 17: the IOMMU sets the coherent attribute itself, whatever the device asks for.
pub const COHERENT: u64 = 1 << 60;
/// Tables 7, 17 and 18: reading is allowed.
pub const READS: u64 = 1 << 61;
/// Tables 7, 17 and 18: writing is allowed.
pub const WRITES: u64 = 1 << 62;
/// Table 7, bits 189:188: fixed interrupts are looked up in the table. These are bits 61:60 of
/// the third word.
pub const REMAPS: u64 = 0b10 << 60;
/// Table 7, bits 132:129: a table with 2^6 = 64 entries.
pub const LENGTH: u64 = 6 << 1;
/// Table 7, bits 105:104 (`SysMgt`): only the messages for interrupts on lines pass. These are
/// bits 41:40 of the second word.
pub const LINES: u64 = 0b10 << 40;
/// The domain of all blocked devices. No translation is ever remembered for it.
pub const NO_DOMAIN: u64 = 0xffff;
/// The addresses in an interrupt table that the entry can hold.
const TABLE_ADDRESS: u64 = 0x000f_ffff_ffff_ff80;

/// An entry of level 1, which maps a Page (table 17).
pub const fn page(at: u64, can_write: bool) -> u64 {
    let write = if can_write { WRITES } else { 0 };
    at | PRESENT | READS | COHERENT | write
}

/// An entry that leads to a table of level `next` (table 18).
pub const fn table(at: u64, next: u64) -> u64 {
    at | PRESENT | READS | WRITES | next << 9
}

/// The entry of a device that reaches nothing and sends nothing: tables 8 and 9, with V = 1,
/// TV = 0, IV = 1 and `IntCtl` = 00.
pub const fn blocked() -> [u64; 4] {
    [PRESENT, NO_DOMAIN | LINES, 1, 0]
}

/// The first two words of the entry of a device that uses the tables below `top`, with four
/// levels.
pub const fn memory(top: u64, domain: u64) -> [u64; 2] {
    let first = top | PRESENT | TRANSLATES | 4 << 9 | READS | WRITES;
    [first, domain | LINES]
}

/// The third word of the entry of a device whose messages are looked up in this table.
pub const fn interrupts(table: u64) -> u64 {
    1 | LENGTH | (table & TABLE_ADDRESS) | REMAPS
}

/// The entry of a message that arrives with this vector (table 20).
pub const fn message(vector: u32) -> u32 {
    // The number of a controller has 8 bits.
    #[expect(clippy::as_conversions, reason = "`try_from` is not const")]
    let processor = PROCESSOR as u32;
    vector << 16 | processor << 8 | 1
}

/// Forgets the entry of a device (section 2.4.2).
pub const fn forget_device(place: u16) -> [u64; 2] {
    [2 << 60 | widen(place), 0]
}

/// Forgets all translations of a domain, also those of the upper levels (section 2.4.3).
pub const fn forget_domain(domain: u16) -> [u64; 2] {
    [3 << 60 | widen(domain) << 32, 0x7fff_ffff_ffff_f003]
}

/// Forgets the message entries of a device (section 2.4.5).
pub const fn forget_messages(place: u16) -> [u64; 2] {
    [5 << 60 | widen(place), 0]
}

/// Waits until all commands before have ended, and then writes 7 to this address (section
/// 2.4.1).
pub const fn wait(at: u64) -> [u64; 2] {
    [1 << 60 | at | 1, 7]
}

const fn widen(number: u16) -> u64 {
    #[expect(clippy::as_conversions, reason = "`from` is not const")]
    let wide = number as u64;
    wide
}
