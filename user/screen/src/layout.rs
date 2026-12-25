//! Where everything is on the screen, and which screens the server can use.

use core::fmt;

use protocol::memory::{DeviceAddress, DeviceRange, PAGE_SIZE};
use protocol::programs::{Colour, Screen};
use protocol::terminal::Size;

use crate::font::FontSize;

/// How many columns should fit, if a smaller font can do that.
const ENOUGH_COLUMNS: u32 = 100;

/// The most memory that a screen may have, 64 MiB.
const MAX_MEMORY: u64 = 64 << 20;

/// The places of the cells on a screen that the server can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The screen.
    screen: Screen,
    /// The size of the characters.
    font: FontSize,
    /// The Pages in which its memory lies.
    range: DeviceRange,
}

/// Why the server cannot use a screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unusable {
    /// A pixel does not have 2, 3 or 4 bytes.
    PixelSize,
    /// A colour does not lie within the pixel.
    Colours,
    /// A row has fewer bytes than its pixels need.
    RowSize,
    /// It has more than 64 MiB of memory.
    TooLarge,
    /// Not a single character fits.
    TooSmall,
    /// There can be no memory at its address.
    Address,
}

impl fmt::Display for Unusable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::PixelSize => "its pixels do not have 16, 24 or 32 bits",
            Self::Colours => "its colours do not lie within the pixels",
            Self::RowSize => "its rows are shorter than their pixels",
            Self::TooLarge => "it has more than 64 MiB of memory",
            Self::TooSmall => "not a single character fits",
            Self::Address => "there can be no memory at its address",
        })
    }
}

impl Layout {
    /// Checks the screen and chooses the font: `wanted` if at least one character of it fits,
    /// and otherwise the largest one with 100 columns, or the smallest.
    ///
    /// # Errors
    /// [`Unusable`] says why the server cannot use the screen.
    pub fn new(screen: Screen, wanted: Option<FontSize>) -> Result<Self, Unusable> {
        let bits = screen.bits_per_pixel;
        if !matches!(bits, 16 | 24 | 32) {
            return Err(Unusable::PixelSize);
        }
        let is_inside = |Colour { shift, size }| u32::from(shift) + u32::from(size) <= bits;
        if ![screen.red, screen.green, screen.blue]
            .into_iter()
            .all(is_inside)
        {
            return Err(Unusable::Colours);
        }
        let row_size = u64::from(screen.row_size);
        if u64::from(screen.width) * u64::from(bits / 8) > row_size {
            return Err(Unusable::RowSize);
        }
        // Both numbers have 32 bits, so this cannot overflow.
        let memory = row_size * u64::from(screen.height);
        if memory > MAX_MEMORY {
            return Err(Unusable::TooLarge);
        }

        let columns = |font: FontSize| screen.width / font.width();
        let fits = |font: &FontSize| columns(*font) > 0 && screen.height >= font.height();
        let mut largest = FontSize::ALL.into_iter().filter(fits);
        let font = wanted
            .filter(fits)
            .or_else(|| largest.find(|font| columns(*font) >= ENOUGH_COLUMNS))
            .or_else(|| Some(FontSize::Small).filter(fits))
            .ok_or(Unusable::TooSmall)?;

        // The first pixel need not be at the start of a Page.
        let before = screen.address % PAGE_SIZE;
        let pages = (before + memory).div_ceil(PAGE_SIZE);
        let range = DeviceAddress::new(screen.address - before)
            .and_then(|start| DeviceRange::new(start, pages))
            .ok_or(Unusable::Address)?;
        Ok(Self {
            screen,
            font,
            range,
        })
    }

    /// Returns the Pages in which the memory of the screen lies. The server maps exactly these.
    #[must_use]
    pub const fn range(&self) -> DeviceRange {
        self.range
    }

    /// Returns the size of the characters.
    #[must_use]
    pub const fn font(&self) -> FontSize {
        self.font
    }

    /// Returns how many characters fit.
    #[must_use]
    pub fn size(&self) -> Size {
        Size {
            columns: u64::from(self.screen.width / self.font.width()),
            rows: u64::from(self.screen.height / self.font.height()),
        }
    }

    /// Returns the screen.
    pub(crate) const fn screen(&self) -> &Screen {
        &self.screen
    }

    /// Returns how many bytes a pixel has: 2, 3 or 4.
    pub(crate) const fn pixel_size(&self) -> u32 {
        self.screen.bits_per_pixel / 8
    }

    /// Returns where the first pixel of a row of pixels is, counted from the start of the
    /// range.
    pub(crate) fn row_start(&self, row: u64) -> u64 {
        // At most 64 MiB, if the screen has this row.
        (self.screen.address % PAGE_SIZE)
            .saturating_add(row.saturating_mul(u64::from(self.screen.row_size)))
    }
}
