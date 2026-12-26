//! Tables and commands for IOMMUs of Intel, written by hand from the manual. The stand-in for
//! the kernel uses them, and so do the tests of the paper IOMMU.
//!
//! Nothing here comes from the code or its design. So if the code writes other values, one of
//! the two has misread the manual, or the manual allows both.

/// "Present", in the entries of all tables but those for Pages.
pub const PRESENT: u64 = 1;
/// Tables 42 to 47, bit 0: reading is allowed.
pub const READS: u64 = 1;
/// Tables 42 to 47, bit 1: writing is allowed.
pub const WRITES: u64 = 1 << 1;
/// Table 47, bit 11 (SNP): the access goes through the caches, whatever the device asks for.
pub const SNOOPS: u64 = 1 << 11;
/// Section 9.3, bits 66:64 (AW): four levels. These are bits 2:0 of the high word.
pub const FOUR_LEVELS: u64 = 0b010;
/// Section 9.9, bit 4: the line stays active.
pub const LEVEL: u64 = 1 << 4;
/// Section 9.9, bits 83:82 (SVT): only the place in the entry may send this. These are bits
/// 19:18 of the high word.
pub const CHECKS_PLACE: u64 = 0b01 << 18;
/// Table 13, bits 4 and 3: the new format, with a part of the index in the value.
pub const MESSAGE: u64 = 0xfee0_0018;

// Where the stand-in has its tables. The scenes say that addresses have 39 bits.

/// The root table, with 16 bytes for each bus.
pub const ROOT: u64 = 0x9_0000_0000;
/// The context tables of the 256 buses, one after the other.
pub const CONTEXTS: u64 = 0x9_0010_0000;
/// The table for all interrupts, with 256 entries.
pub const INTERRUPTS: u64 = 0x9_0020_0000;
/// Where the answers of waits are written.
pub const ANSWERS: u64 = 0x9_0030_0000;

/// Returns where the context entry of a device is.
pub const fn context_at(place: u16) -> u64 {
    CONTEXTS + 16 * widen(place)
}

/// Returns where the entry for an interrupt is.
pub const fn interrupt_at(index: u16) -> u64 {
    INTERRUPTS + 16 * widen(index)
}

/// The entry of a bus in the root table (section 9.1).
pub const fn root(contexts: u64) -> [u64; 2] {
    [contexts | PRESENT, 0]
}

/// The context entry of a device that uses the tables below `top` (section 9.3). The domain is
/// in bits 87:72.
pub const fn context(top: u64, domain: u16) -> [u64; 2] {
    [top | PRESENT, widen(domain) << 8 | FOUR_LEVELS]
}

/// An entry of level 1, which maps a Page (table 47).
pub const fn page(at: u64, can_write: bool, snoops: bool) -> u64 {
    let write = if can_write { WRITES } else { 0 };
    let snoop = if snoops { SNOOPS } else { 0 };
    at | READS | write | snoop
}

/// An entry that leads to another table (tables 42, 44 and 46).
pub const fn table(at: u64) -> u64 {
    at | READS | WRITES
}

/// The entry for an interrupt that only this place can send (section 9.9). The number of the
/// processor is in bits 63:32, which is right if `IRTA_REG.EIME` is 1.
pub const fn interrupt(place: u16, vector: u64, processor: u64) -> [u64; 2] {
    let low = PRESENT | vector << 16 | processor << 32;
    [low, widen(place) | CHECKS_PLACE]
}

/// The register of an interrupt controller for a line (figure 5-3). `is_low` is bit 13.
pub const fn register(index: u16, vector: u64, stays_active: bool, is_low: bool) -> u64 {
    let index = widen(index);
    let level = if stays_active { 1 << 15 } else { 0 };
    let low = if is_low { 1 << 13 } else { 0 };
    vector | level | low | 1 << 48 | (index & 0x7fff) << 49 | index >> 15 << 11
}

/// Forgets the context entry of a device, if it was in this domain (section 6.5.2.1). One that
/// was missing is remembered with the domain 0 (section 6.2.2).
pub const fn forget_context(place: u16, domain: u16) -> [u64; 2] {
    [1 | 0b11 << 4 | widen(domain) << 16 | widen(place) << 32, 0]
}

/// Forgets all translations of a domain, and waits for the accesses that use them (section
/// 6.5.2.3, with DW in bit 6 and DR in bit 7).
pub const fn forget_domain(domain: u16) -> [u64; 2] {
    [2 | 0b10 << 4 | 1 << 6 | 1 << 7 | widen(domain) << 16, 0]
}

/// The same for 2^`mask` Pages (table 22), with the entries that lead to tables.
pub const fn forget_pages(domain: u16, address: u64, mask: u64) -> [u64; 2] {
    let [low, _] = forget_domain(domain);
    [low | 0b01 << 4, address | mask]
}

/// Forgets the entry for an interrupt (section 6.5.2.8).
pub const fn forget_interrupt(index: u16) -> [u64; 2] {
    [4 | 1 << 4 | widen(index) << 32, 0]
}

/// Waits until all commands before have ended, and then writes 7 to this address (section
/// 6.5.2.9).
pub const fn wait(at: u64) -> [u64; 2] {
    [5 | 1 << 5 | 7 << 32, at]
}

pub const fn widen(number: u16) -> u64 {
    #[expect(clippy::as_conversions, reason = "`from` is not const")]
    let wide = number as u64;
    wide
}
