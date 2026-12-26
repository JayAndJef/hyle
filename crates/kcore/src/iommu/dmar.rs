//! The table DMAR, in which the firmware describes the IOMMUs of Intel.
//!
//! The kernel does not use them yet. It only reads which addresses it must keep from
//! programs. The numbers come from chapter 8 of Intel's manual about them (D51397,
//! revision 5.20).

use crate::addr::{PhysAddr, SizeBits};
use crate::boot::Block;
use crate::bytes::{bytes_at, u16_at, u64_at};

/// The letters with which the table starts.
pub(super) const SIGNATURE: [u8; 4] = *b"DMAR";

/// Where the first block starts, after 48 bytes about all of them (section 8.1).
pub(super) const FIRST_BLOCK: usize = 48;

/// The kind of block that describes an IOMMU (section 8.3).
const UNIT: u16 = 0;

/// The kind of block that describes an area of RAM for a device (section 8.4).
const AREA: u16 = 1;

/// Reports whether a table is the DMAR, from its first bytes.
#[must_use]
pub fn is_dmar(header: &[u8]) -> bool {
    bytes_at(header, 0) == Some(SIGNATURE)
}

/// Returns the addresses that a block names, if it names any.
pub(super) fn kept(block: &[u8]) -> Option<Block> {
    let start = u64_at(block, 8)?;
    let len = match u16_at(block, 0)? {
        UNIT => {
            let [size] = bytes_at(block, 5)?;
            // The registers have 2^size Pages. Only the lowest 4 bits count.
            let pages = 1_u64.checked_shl(u32::from(size & 0xf))?;
            pages.saturating_mul(SizeBits::PAGE.bytes())
        }
        // This one names the last byte instead of the length.
        AREA => u64_at(block, 16)?.checked_sub(start)?.saturating_add(1),
        _ => return None,
    };
    Some(Block {
        start: PhysAddr::new(start),
        // What lies after the last address cannot be used anyway.
        len: len.min(u64::MAX.saturating_sub(start)),
    })
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;
    use crate::iommu::Kept;
    use crate::iommu::testing::{fix_sum, table};

    /// Builds a DMAR with these blocks.
    fn dmar(blocks: &[&[u8]]) -> Vec<u8> {
        let mut content = std::vec![0; 12];
        // The width of addresses, and that interrupts can be limited.
        (content[0], content[1]) = (38, 1);
        content.extend(blocks.concat());
        table(b"DMAR", &content)
    }

    /// Builds a block about an IOMMU with 2^`size` Pages of registers.
    fn unit(size: u8, registers: u64) -> Vec<u8> {
        let mut block = std::vec![0, 0, 24, 0, 1, size, 0, 0];
        block.extend(registers.to_le_bytes());
        // An I/O APIC with the number 2, at f0:1f.0.
        block.extend([3, 8, 0, 0, 2, 0xf0, 0x1f, 0]);
        block
    }

    /// Builds a block about an area for the device 00:14.0.
    fn area(first: u64, last: u64) -> Vec<u8> {
        let mut block = std::vec![1, 0, 32, 0, 0, 0, 0, 0];
        block.extend(first.to_le_bytes());
        block.extend(last.to_le_bytes());
        block.extend([1, 8, 0, 0, 0, 0, 0x14, 0]);
        block
    }

    fn all_kept(table: &[u8]) -> Vec<(u64, u64)> {
        Kept::new(table)
            .map(|block| (block.start.raw(), block.len))
            .collect()
    }

    #[test]
    fn registers_and_areas_are_kept() {
        let table = dmar(&[
            &unit(0, 0xfed9_0000),
            &unit(0xf3, 0xfed9_1000),
            // A block about ports, which names no addresses.
            &[2, 0, 8, 0, 1, 0, 0, 0],
            &area(0x7b80_0000, 0x7fff_ffff),
            // A kind that does not exist yet.
            &[99, 0, 4, 0],
            &area(0x1000, 0x1fff),
        ]);
        assert!(is_dmar(&table) && !is_dmar(b"IVRS"));
        let expected = [
            (0xfed9_0000, 0x1000),
            (0xfed9_1000, 0x8000),
            (0x7b80_0000, 0x480_0000),
            (0x1000, 0x1000),
        ];
        assert_eq!(all_kept(&table), expected);
        // What is wrong ends the list, but what came before it counts.
        let [good, more] = [unit(0, 0x1000), unit(0, 0x2000)];
        for wrong in [&[0, 0, 3, 0][..], &[0, 0, 0, 0], &[0, 0, 200, 0]] {
            let table = dmar(&[&good, wrong, &more]);
            assert_eq!(all_kept(&table), [(0x1000, 0x1000)]);
        }
    }

    #[test]
    fn impossible_ranges_do_no_harm() {
        let table = dmar(&[
            &area(0x2000, 0x1fff),
            &area(0x3000, 0x2000),
            &area(0, u64::MAX),
            &unit(15, u64::MAX - 0xfff),
            // Too short for their kinds.
            &[0, 0, 4, 0],
            &[1, 0, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ]);
        assert_eq!(all_kept(&table), [(0, u64::MAX), (u64::MAX - 0xfff, 0xfff)]);
    }

    #[test]
    fn damaged_tables_name_nothing_or_less() {
        let good = dmar(&[&unit(0, 0xfed9_0000), &area(0x1000, 0x1fff)]);
        for length in 0..good.len() {
            assert_eq!(all_kept(&good[..length]), []);
        }
        let step = if cfg!(miri) { 29 } else { 1 };
        for at in (0..good.len()).step_by(step) {
            for value in (0..=255).step_by(step) {
                let mut bad = good.clone();
                bad[at] = value;
                if bad != good {
                    assert_eq!(all_kept(&bad), []);
                }
                fix_sum(&mut bad);
                assert!(all_kept(&bad).len() <= bad.len() / 4);
            }
        }
    }
}
