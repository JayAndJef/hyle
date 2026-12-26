//! What the disk says about itself: registers and descriptions, checked.
//!
//! Sections without another name are those of the NVM Express Base Specification 1.4.
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        reason = "all numbers here come from the disk, which can lie"
    )
)]

use crate::trouble::Trouble;

/// How many bytes a description has.
pub(crate) const DESCRIPTION: usize = 4_096;

/// The longest queue that the driver uses: its commands fill one Page.
const LONGEST_QUEUE: u16 = 64;

/// The register with the capabilities (section 3.1.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Capabilities(pub(crate) u64);

impl Capabilities {
    /// Returns the bits from `first` on. `mask` says how many.
    const fn bits(self, first: u32, mask: u64) -> u64 {
        self.0.wrapping_shr(first) & mask
    }

    /// Checks what the driver cannot do without.
    ///
    /// # Errors
    /// [`Trouble::NoCommandSet`], [`Trouble::LargePages`], [`Trouble::NoQueue`].
    pub(crate) const fn check(self) -> Result<(), Trouble> {
        // CSS, bit 0: the commands for blocks.
        if self.bits(37, 1) == 0 {
            return Err(Trouble::NoCommandSet);
        }
        // MPSMIN: the smallest Page has 4,096 × 2^n bytes.
        if self.bits(48, 0xf) != 0 {
            return Err(Trouble::LargePages);
        }
        if self.queue_size() < 2 {
            return Err(Trouble::NoQueue);
        }
        Ok(())
    }

    /// Returns how many entries the queues for blocks get. MQES is one less than the most.
    pub(crate) const fn queue_size(self) -> u16 {
        let [low, high, ..] = self.0.to_le_bytes();
        let most = u16::from_le_bytes([low, high]);
        if most >= LONGEST_QUEUE {
            LONGEST_QUEUE
        } else {
            most.saturating_add(1)
        }
    }

    /// Returns how many bytes are between two doorbells: 4 × 2^DSTRD.
    pub(crate) fn stride(self) -> u64 {
        let shift = u32::try_from(self.bits(32, 0xf)).unwrap_or_default();
        4_u64.wrapping_shl(shift)
    }

    /// Returns how long the disk may take to be switched on or off, in units of half a second.
    pub(crate) const fn time(self) -> u64 {
        self.bits(24, 0xff)
    }

    /// Returns whether there is another register with the time for switching on. Version 2.0 has
    /// added it (section 3.1.4.1 of version 2.1, CRMS). Before, these bits were 0.
    pub(crate) const fn has_ready_times(self) -> bool {
        self.bits(59, 0b11) != 0
    }
}

/// What the driver needs to know about the controller (figure 251).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Controller {
    /// The most blocks in one command, 1 to 16.
    pub(crate) most_blocks: u64,
    /// Whether it has a cache that can lose something.
    pub(crate) has_cache: bool,
    /// The highest number that a namespace can have.
    pub(crate) namespaces: u32,
}

impl Controller {
    /// Reads the description.
    ///
    /// # Errors
    /// [`Trouble::NoDisk`], [`Trouble::OtherEntries`].
    pub(crate) fn read(bytes: &[u8; DESCRIPTION]) -> Result<Self, Trouble> {
        /// The most blocks that a request of a client has.
        const MOST: u64 = 16;
        // CNTRLTYPE: 0 is what disks before version 1.4 say, 1 is one with blocks. 2 only knows
        // the names of others, and 3 only manages.
        if !matches!(byte(bytes, 111), 0 | 1) {
            return Err(Trouble::NoDisk);
        }
        // SQES and CQES: the smallest and the largest entry of a queue, as powers of 2.
        for (place, size) in [(512, 6), (513, 4)] {
            let sizes = byte(bytes, place);
            if sizes & 0xf > size || sizes >> 4 < size {
                return Err(Trouble::OtherEntries);
            }
        }
        // MDTS: the longest command has 4,096 × 2^n bytes. 0 means that there is no limit.
        let most_blocks = match byte(bytes, 77) {
            0 => MOST,
            limit => 1_u64.checked_shl(limit.into()).unwrap_or(MOST).min(MOST),
        };
        Ok(Self {
            most_blocks,
            // VWC.
            has_cache: byte(bytes, 525) & 1 != 0,
            // NN.
            namespaces: four(bytes, 516),
        })
    }
}

/// What the driver needs to know about a namespace (figure 249).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Namespace {
    /// Its number.
    pub(crate) number: u32,
    /// How many sectors it has.
    pub(crate) sectors: u64,
    /// How many bytes a sector has: 512 or 4,096.
    pub(crate) sector_size: u32,
    /// Whether the disk refuses to write there.
    pub(crate) is_protected: bool,
}

impl Namespace {
    /// Reads the description of the namespace with this number.
    ///
    /// # Errors
    /// [`Trouble::NoNamespace`], [`Trouble::WrongFormat`].
    pub(crate) fn read(number: u32, bytes: &[u8; DESCRIPTION]) -> Result<Self, Trouble> {
        // NSZE. A namespace that is not active is described with zeros only.
        let sectors = eight(bytes, 0);
        if sectors == 0 {
            return Err(Trouble::NoNamespace);
        }
        let format = format(bytes).ok_or(Trouble::WrongFormat)?;
        // Its bytes are: two for MS, the additional bytes for each sector, then LBADS, the size
        // as a power of 2.
        let [extra_low, extra_high, size, _] = format.to_le_bytes();
        let sector_size = match size {
            9 => 512,
            12 => 4_096,
            _ => return Err(Trouble::WrongFormat),
        };
        // DPS, bits 0 to 2: checks for each sector, which need additional bytes.
        if [extra_low, extra_high] != [0, 0] || byte(bytes, 29) & 0b111 != 0 {
            return Err(Trouble::WrongFormat);
        }
        Ok(Self {
            number,
            sectors,
            sector_size,
            // NSATTR. Before version 1.4, this byte was reserved, and 0.
            is_protected: byte(bytes, 99) & 1 != 0,
        })
    }
}

/// Returns the format that the namespace has: an entry of the table at byte 128. `None` if it
/// names one that does not exist.
///
/// Up to 16 formats, FLBAS has the number in its lowest 4 bits. Newer disks can have 64, and then
/// bits 5 and 6 belong to the number (figure 114 of the NVM Command Set Specification 1.1).
fn format(bytes: &[u8; DESCRIPTION]) -> Option<u32> {
    // NLBAF is one less than what it means. NULBAF was reserved, and 0.
    let more = byte(bytes, 82);
    let count = u16::from(byte(bytes, 25))
        .checked_add(1)?
        .checked_add(more.into())?;
    let chosen = byte(bytes, 26);
    let high = if count > 16 {
        chosen >> 1 & 0b11_0000
    } else {
        0
    };
    let number = u16::from(chosen & 0xf | high);
    if number >= count.min(64) {
        return None;
    }
    let place = number.checked_mul(4)?.checked_add(128)?;
    Some(four(bytes, place.into()))
}

/// Returns the lowest number in a list of namespaces (section 4.10). `None` if it is empty.
///
/// # Errors
/// [`Trouble::Nonsense`] if there can be no such number.
pub(crate) fn first_namespace(
    list: &[u8; DESCRIPTION],
    highest: u32,
) -> Result<Option<u32>, Trouble> {
    match four(list, 0) {
        0 => Ok(None),
        number if number > highest => Err(Trouble::Nonsense),
        number => Ok(Some(number)),
    }
}

/// Reads a byte of a description. The place is always a constant below 4,096.
fn byte(bytes: &[u8; DESCRIPTION], place: usize) -> u8 {
    bytes.get(place).copied().unwrap_or(0)
}

/// Reads 32 bits.
fn four(bytes: &[u8; DESCRIPTION], place: usize) -> u32 {
    let four = bytes.get(place..).and_then(|rest| rest.first_chunk());
    u32::from_le_bytes(four.copied().unwrap_or_default())
}

/// Reads 64 bits.
fn eight(bytes: &[u8; DESCRIPTION], place: usize) -> u64 {
    let eight = bytes.get(place..).and_then(|rest| rest.first_chunk());
    u64::from_le_bytes(eight.copied().unwrap_or_default())
}
