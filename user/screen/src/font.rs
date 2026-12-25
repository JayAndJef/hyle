//! The shapes of the characters.
//!
//! They come from the crate `spleen-font`, which brings one file for each size. Only the files
//! are used, and not the functions of the crate that read them, because version 0.2.0 does that
//! wrongly in two ways:
//!
//! - **It mixes up two bytes at the start of the file with 8 × 16 pixels,** which has an older
//!   format than the others. So it takes a character there for 3 pixels high. It also expects
//!   the list of characters in UTF-8, but this file has it in UTF-16.
//! - **It does not find characters that share a shape,** such as `A` in Greek and in Latin. In
//!   the other two files, these are about 300 of 700, and all lines for drawing boxes are among
//!   them.
//!
//! It also searches the whole list for a character. Here, a sorted table is made at the start,
//! and finding a character takes about ten steps.

use alloc::vec::Vec;

use spleen_font::{FONT_8X16, FONT_12X24, FONT_16X32};

/// The size of all characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontSize {
    /// 8 × 16 pixels.
    Small,
    /// 12 × 24 pixels.
    Middle,
    /// 16 × 32 pixels.
    Large,
}

impl FontSize {
    /// All sizes, with the largest first.
    pub const ALL: [Self; 3] = [Self::Large, Self::Middle, Self::Small];

    /// Returns how many pixels a character is wide.
    #[must_use]
    pub const fn width(self) -> u32 {
        match self {
            Self::Small => 8,
            Self::Middle => 12,
            Self::Large => 16,
        }
    }

    /// Returns how many pixels a character is high.
    #[must_use]
    pub const fn height(self) -> u32 {
        self.width() * 2
    }

    /// Returns the file with the shapes.
    const fn file(self) -> &'static [u8] {
        match self {
            Self::Small => FONT_8X16,
            Self::Middle => FONT_12X24,
            Self::Large => FONT_16X32,
        }
    }

    /// Returns how many bytes a row of a shape has.
    const fn row_size(self) -> usize {
        match self {
            Self::Small => 1,
            Self::Middle | Self::Large => 2,
        }
    }

    /// Returns how many bytes a shape has.
    const fn shape_size(self) -> usize {
        self.height() as usize * self.row_size()
    }
}

/// The start of a file in the older format, PSF 1. The mode and the height follow in one byte
/// each.
const OLD_START: [u8; 2] = [0x36, 0x04];

/// The start of a file in the newer format, PSF 2. Seven numbers of 32 bits follow: the
/// version, where the shapes are, flags, how many shapes there are, how many bytes each one
/// has, its height, and its width.
const NEW_START: [u8; 4] = [0x72, 0xb5, 0x4a, 0x86];

/// Which shape a character has.
type Table = Vec<(char, u16)>;

/// One size of the font.
#[derive(Debug)]
pub struct Font {
    /// The size.
    size: FontSize,
    /// All shapes, one after the other. Each row of a shape starts with a new byte, and its
    /// highest bit is at the left.
    shapes: &'static [u8],
    /// The shape of each character, sorted by the character.
    table: Table,
}

impl Font {
    /// Reads the file for this size. Returns `None` if it is broken. The tests make sure that
    /// none is.
    #[must_use]
    pub fn new(size: FontSize) -> Option<Self> {
        let file = size.file();
        let read = if file.starts_with(&OLD_START) {
            read_old
        } else {
            read_new
        };
        let (shapes, mut table) = read(file, size)?;
        // The first of several shapes counts, because the order of equal ones stays.
        table.sort_by_key(|(character, _)| *character);
        table.dedup_by_key(|(character, _)| *character);
        Some(Self {
            size,
            shapes,
            table,
        })
    }

    /// Returns the size.
    #[must_use]
    pub const fn size(&self) -> FontSize {
        self.size
    }

    /// Returns the shape of a character. It is empty for control characters, and a box for a
    /// character that the font does not have.
    #[must_use]
    pub fn shape(&self, character: char) -> Shape {
        let character = if character.is_control() {
            ' '
        } else {
            character
        };
        let index = self.table.binary_search_by_key(&character, |(key, _)| *key);
        let shape = index.ok().and_then(|index| {
            let (_, shape) = self.table.get(index)?;
            let size = self.size.shape_size();
            let start = usize::from(*shape).checked_mul(size)?;
            self.shapes.get(start..)?.get(..size)
        });
        Shape {
            size: self.size,
            rows: shape,
        }
    }
}

/// Reads a file in the older format.
fn read_old(file: &'static [u8], size: FontSize) -> Option<(&'static [u8], Table)> {
    let mut table = Vec::new();
    let (&[_, _, mode, height], rest) = file.split_first_chunk()?;
    if u32::from(height) != size.height() {
        return None;
    }
    let count = if mode & 1 == 0 { 256 } else { 512 };
    let (shapes, list) = rest.split_at_checked(size.shape_size() * count)?;
    // For each shape: characters of two bytes, and `0xffff` at the end. The format also
    // has sequences of several characters, but this file has none.
    let (units, _) = list.as_chunks();
    let units = units.split(|unit| *unit == [0xff, 0xff]);
    for (index, units) in (0..).zip(units).take(count) {
        let units = units.iter().map(|unit| u16::from_le_bytes(*unit));
        let characters = units.filter_map(|unit| char::from_u32(u32::from(unit)));
        table.extend(characters.map(|character| (character, index)));
    }
    Some((shapes, table))
}

/// Reads a file in the newer format.
fn read_new(file: &'static [u8], size: FontSize) -> Option<(&'static [u8], Table)> {
    let mut table = Vec::new();
    let rest = file.strip_prefix(&NEW_START)?;
    let (numbers, _) = rest.split_first_chunk::<28>()?;
    let (numbers, _) = numbers.as_chunks();
    let mut numbers = numbers.iter().map(|number| u32::from_le_bytes(*number));
    let [_, start, _, count, shape_size, height, width] =
        [(); 7].map(|()| numbers.next().unwrap_or(0));
    let shape_size = usize::try_from(shape_size).ok()?;
    if [width, height] != [size.width(), size.height()] || shape_size != size.shape_size() {
        return None;
    }
    let count = usize::try_from(count).ok()?;
    let shapes = file.get(usize::try_from(start).ok()?..)?;
    let (shapes, list) = shapes.split_at_checked(shape_size.checked_mul(count)?)?;
    // The same in UTF-8, with one byte as the mark. `0xfe` begins the sequences.
    let lists = list.split(|byte| *byte == 0xff);
    for (index, list) in (0..).zip(lists).take(count) {
        let single = list.split(|byte| *byte == 0xfe).next()?;
        let characters = str::from_utf8(single).ok()?.chars();
        table.extend(characters.map(|character| (character, index)));
    }
    Some((shapes, table))
}

/// What a character looks like.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    /// Its size.
    size: FontSize,
    /// The rows in the font. Without them, it is an empty box.
    rows: Option<&'static [u8]>,
}

impl Shape {
    /// Returns a row of pixels. The highest bit is at the left, and set where the character is.
    #[must_use]
    pub fn row(&self, row: u32) -> u16 {
        let Some(rows) = self.rows else {
            return self.row_of_box(row);
        };
        let index = usize::try_from(row).unwrap_or(usize::MAX);
        match rows.chunks_exact(self.size.row_size()).nth(index) {
            Some([left]) => u16::from_be_bytes([*left, 0]),
            Some([left, right]) => u16::from_be_bytes([*left, *right]),
            _ => 0,
        }
    }

    /// Returns a row of the empty box. It leaves one pixel free at the left and at the right,
    /// and an eighth of the height above and below.
    const fn row_of_box(&self, row: u32) -> u16 {
        let margin = self.size.height() / 8;
        let last = self.size.height() - margin - 1;
        // The pixels from the second one on, and from the last but one on.
        let left = u16::MAX >> 1;
        let right = u16::MAX >> (self.size.width() - 1);
        if row < margin || row > last {
            0
        } else if row == margin || row == last {
            left & !right
        } else {
            left & !(left >> 1) | (right << 1) & !right
        }
    }
}
