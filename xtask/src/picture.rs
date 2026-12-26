//! Turns a picture of Hyle's screen back into text.
//!
//! The fonts are those of the screen server, `docs/spec/screen.md`, and of the kernel,
//! `docs/spec/kernel-text.md`, but they are read here once more on purpose: if both used the same code, a mistake in it would never show.

use std::collections::HashMap;

use spleen_font::{FONT_8X16, FONT_12X24};

use crate::Result;

/// How the font file starts, in the format PSF 2.
const START: [u8; 4] = [0x72, 0xb5, 0x4a, 0x86];

/// The dots of one character, row by row.
type Shape = Vec<bool>;

/// All shapes, with the character for each.
pub struct Font {
    /// The size of a character in pixels.
    width: usize,
    height: usize,
    /// If characters share a shape, such as `A` in Latin and in Greek, it is the first one.
    characters: HashMap<Shape, char>,
}

impl Font {
    /// Reads the font of the screen server on the screens that we test. They have from 1,200 to
    /// 1,599 columns of pixels, and then the server takes this one.
    ///
    /// # Errors
    /// Fails if the file is not as expected.
    pub fn new() -> Result<Self> {
        Self::read(FONT_12X24).ok_or_else(|| "cannot read the font".to_owned())
    }

    /// Reads the font of the kernel.
    ///
    /// # Errors
    /// Fails if the file is not as expected.
    pub fn of_kernel() -> Result<Self> {
        Self::read_old(FONT_8X16).ok_or_else(|| "cannot read the font".to_owned())
    }

    /// Reads a file in the older format PSF 1: 4 bytes, then the shapes with one byte for each row
    /// of dots, and then the characters for each shape, as numbers of 16 bits.
    fn read_old(file: &[u8]) -> Option<Self> {
        /// How the file starts: the two bytes of the format, that it has 512 shapes and a list of
        /// characters, and the height.
        const START: [u8; 4] = [0x36, 0x04, 3, 16];
        const HEIGHT: usize = 16;
        let (shapes, names) = file.strip_prefix(&START)?.split_at_checked(512 * HEIGHT)?;
        let (names, _) = names.as_chunks();
        let names: Vec<u16> = names.iter().map(|name| u16::from_le_bytes(*name)).collect();
        let mut characters = HashMap::new();
        let (shapes, _) = shapes.as_chunks::<HEIGHT>();
        for (shape, names) in shapes.iter().zip(names.split(|name| *name == 0xffff)) {
            let dots = |row: &u8| {
                let row = *row;
                (0..8).map(move |x| row & (0x80 >> x) != 0)
            };
            let shape: Shape = shape.iter().flat_map(dots).collect();
            // Behind 0xfffe come characters that consist of several.
            let names = names.split(|name| *name == 0xfffe).next()?;
            for name in names {
                let name = char::from_u32(u32::from(*name))?;
                let known = characters.entry(shape.clone()).or_insert(name);
                *known = name.min(*known);
            }
        }
        Some(Self {
            width: 8,
            height: HEIGHT,
            characters,
        })
    }

    /// Reads a file in the format PSF 2.
    fn read(file: &[u8]) -> Option<Self> {
        if file.get(..4)? != START {
            return None;
        }
        let number = |index: usize| {
            let bytes = file.get(4 * index..)?.first_chunk()?;
            usize::try_from(u32::from_le_bytes(*bytes)).ok()
        };
        let [first, count, size, height, width] =
            [number(2)?, number(4)?, number(5)?, number(6)?, number(7)?];
        if (width, height) != (12, 24) {
            return None;
        }
        let shapes = file.get(first..)?.get(..count.checked_mul(size)?)?;
        let names = file.get(first..)?.get(shapes.len()..)?;
        let mut characters = HashMap::new();
        for (shape, names) in shapes
            .chunks_exact(size)
            .zip(names.split(|byte| *byte == 0xff))
        {
            let shape: Shape = shape
                .chunks_exact(size / height)
                .flat_map(|row| (0..width).map(move |x| row[x / 8] & (0x80 >> (x % 8)) != 0))
                .collect();
            // Behind 0xfe come characters that consist of several.
            let names = names.split(|byte| *byte == 0xfe).next()?;
            for name in str::from_utf8(names).ok()?.chars() {
                let known = characters.entry(shape.clone()).or_insert(name);
                *known = name.min(*known);
            }
        }
        Some(Self {
            width,
            height,
            characters,
        })
    }

    /// Returns the character with these dots. The cursor exchanges both colours, so the other
    /// way round counts too. A shape that is not in the font becomes U+FFFD.
    fn find(&self, mut shape: Shape) -> char {
        if let Some(character) = self.characters.get(&shape) {
            return *character;
        }
        for dot in &mut shape {
            *dot = !*dot;
        }
        self.characters.get(&shape).copied().unwrap_or('\u{fffd}')
    }

    /// Returns the width and the height of a picture in pixels.
    ///
    /// # Errors
    /// Fails if it is no file in the format PPM.
    pub fn size_of(picture: &[u8]) -> Result<(usize, usize)> {
        let picture = Picture::read(picture).ok_or("QEMU's picture cannot be read")?;
        Ok((picture.width, picture.height))
    }

    /// Checks that a picture has only white characters on black, also where no character fits.
    /// [`Font::read_picture`] accepts any two colours for each character, and also exchanged.
    ///
    /// # Errors
    /// Fails if it has another colour, or a character on white.
    pub fn check_white_on_black(&self, picture: &[u8]) -> Result {
        let picture = Picture::read(picture).ok_or("QEMU's picture cannot be read")?;
        for (index, colour) in picture.pixels.iter().enumerate() {
            let (y, x) = (index / picture.width, index % picture.width);
            let is_black = *colour == [0; 3];
            let is_outside = y >= picture.height / self.height * self.height
                || x >= picture.width / self.width * self.width;
            // No character that the kernel uses has its first dot set.
            let is_first = y % self.height == 0 && x % self.width == 0;
            if !is_black && (is_outside || is_first || *colour != [0xff; 3]) {
                return Err(format!("the pixel at {x}, {y} has the colour {colour:?}"));
            }
        }
        Ok(())
    }

    /// Returns the rows of text in a picture, without the spaces at their ends. `picture` is a
    /// file in the format PPM, as QEMU writes it.
    ///
    /// # Errors
    /// Fails if it is no such file.
    pub fn read_picture(&self, picture: &[u8]) -> Result<Vec<String>> {
        let picture = Picture::read(picture).ok_or("QEMU's picture cannot be read")?;
        let rows = (0..picture.height / self.height).map(|row| {
            let cells = (0..picture.width / self.width).map(|column| {
                let colours = picture.cell(self, row, column);
                let behind = colours.first();
                self.find(
                    colours
                        .iter()
                        .map(|colour| Some(colour) != behind)
                        .collect(),
                )
            });
            cells.collect::<String>().trim_end().to_owned()
        });
        Ok(rows.collect())
    }
}

/// A picture with three bytes for each pixel.
struct Picture<'a> {
    width: usize,
    height: usize,
    pixels: &'a [[u8; 3]],
}

impl<'a> Picture<'a> {
    /// Takes a file apart: `P6`, the width, the height and 255 as text, and then the pixels.
    fn read(file: &'a [u8]) -> Option<Self> {
        let mut rest = file;
        let mut word = || {
            let end = rest.iter().position(u8::is_ascii_whitespace)?;
            let word = str::from_utf8(rest.get(..end)?).ok()?;
            rest = rest.get(end + 1..)?;
            Some(word)
        };
        if word()? != "P6" {
            return None;
        }
        let [width, height] = [word()?.parse().ok()?, word()?.parse().ok()?];
        if word()? != "255" {
            return None;
        }
        let (pixels, _) = rest.as_chunks();
        (pixels.len() == usize::checked_mul(width, height)?).then_some(Self {
            width,
            height,
            pixels,
        })
    }

    /// Returns the pixels of one character.
    fn cell(&self, font: &Font, row: usize, column: usize) -> Vec<[u8; 3]> {
        let rows = self.pixels.chunks_exact(self.width);
        let rows = rows.skip(row * font.height).take(font.height);
        rows.flat_map(|pixels| &pixels[column * font.width..][..font.width])
            .copied()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The size of a character of the screen server.
    const WIDTH: usize = 12;
    const HEIGHT: usize = 24;

    #[test]
    fn only_white_on_black_is_accepted() {
        let font = Font::of_kernel().unwrap();
        // Two cells of 8 × 16, and an edge of 1 pixel at the right and below.
        let check = |(x, y): (usize, usize), colour| {
            let mut pixels = vec![[0_u8; 3]; 17 * 17];
            pixels[y * 17 + x] = colour;
            let mut file = b"P6\n17 17\n255\n".to_vec();
            file.extend(pixels.as_flattened());
            font.check_white_on_black(&file)
        };
        let white = [0xff; 3];
        check((3, 3), white).unwrap();
        for (place, colour) in [
            ((3, 3), [0xfe; 3]),
            ((3, 3), [0xff, 0, 0]),
            // The first dot of the second character, and both edges.
            ((8, 0), white),
            ((16, 3), white),
            ((3, 16), white),
        ] {
            assert!(check(place, colour).is_err(), "{place:?}, {colour:?}");
        }
    }

    /// The first dot tells which colour is behind a character.
    #[test]
    fn no_character_of_the_kernel_has_its_first_dot_set() {
        let font = Font::of_kernel().unwrap();
        for (shape, character) in &font.characters {
            assert!(!shape[0] || !(' '..='~').contains(character), "{character}");
        }
    }

    /// Draws text, with the colours exchanged at one place.
    fn draw(font: &Font, rows: &[&str], width: usize, cursor: (usize, usize)) -> Vec<u8> {
        let height = rows.len() * HEIGHT + 5;
        let mut pixels = vec![[0; 3]; width * height];
        for (row, text) in rows.iter().enumerate() {
            for (column, character) in text.chars().enumerate() {
                let is_it = |entry: &(&Shape, &char)| *entry.1 == character;
                let (shape, _) = font.characters.iter().find(is_it).unwrap();
                for (index, dot) in shape.iter().enumerate() {
                    let y = row * HEIGHT + index / WIDTH;
                    if *dot != ((row, column) == cursor) {
                        pixels[y * width + column * WIDTH + index % WIDTH] = [170, 170, 170];
                    }
                }
            }
        }
        let mut file = format!("P6\n{width} {height}\n255\n").into_bytes();
        file.extend(pixels.as_flattened());
        file
    }

    #[test]
    fn text_comes_back_from_a_picture() {
        let font = Font::new().unwrap();
        let rows = [
            "/home$ echo \"Aa Zz 019\"",
            "~!@#%^&*()_+|{}[]<>?;:',./\\`-=",
            "",
            "x",
        ];
        // The cursor is once on a letter, and once on a space.
        for cursor in [(0, 3), (0, 6)] {
            let picture = draw(&font, &rows, 40 * WIDTH + 7, cursor);
            assert_eq!(font.read_picture(&picture).unwrap(), rows);
        }
    }

    #[test]
    fn every_character_of_ascii_has_a_shape_of_its_own() {
        for font in [Font::new().unwrap(), Font::of_kernel().unwrap()] {
            for character in ' '..='~' {
                let count = font.characters.values().filter(|one| **one == character);
                assert_eq!(count.count(), 1, "{character}");
            }
        }
    }

    #[test]
    fn other_files_are_refused() {
        let font = Font::new().unwrap();
        for file in [
            "",
            "P6",
            "P5\n1 1\n255\nabc",
            "P6\n1 2\n255\nabc",
            "P6\n1 1\n9\nabc",
        ] {
            assert!(font.read_picture(file.as_bytes()).is_err(), "{file}");
        }
    }
}
