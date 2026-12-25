//! Turns a picture of locOS's screen back into text.
//!
//! The font is the one of the screen server, `docs/spec/screen.md`, but it is read here once
//! more on purpose: if both used the same code, a mistake in it would never show.

use std::collections::HashMap;

use spleen_font::FONT_12X24;

use crate::Result;

/// The size of a character in pixels on the screens that we test. They have from 1,200 to
/// 1,599 columns of pixels, and then the server takes this one.
const WIDTH: usize = 12;
const HEIGHT: usize = 24;

/// How the font file starts, in the format PSF 2.
const START: [u8; 4] = [0x72, 0xb5, 0x4a, 0x86];

/// The dots of one character, row by row.
type Shape = Vec<bool>;

/// All shapes, with the character for each.
pub struct Font {
    /// If characters share a shape, such as `A` in Latin and in Greek, it is the first one.
    characters: HashMap<Shape, char>,
}

impl Font {
    /// Reads the file.
    ///
    /// # Errors
    /// Fails if it is not as expected.
    pub fn new() -> Result<Self> {
        Self::read(FONT_12X24).ok_or_else(|| "cannot read the font".to_owned())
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
        if (width, height) != (WIDTH, HEIGHT) {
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
                .chunks_exact(size / HEIGHT)
                .flat_map(|row| (0..WIDTH).map(|x| row[x / 8] & (0x80 >> (x % 8)) != 0))
                .collect();
            // Behind 0xfe come characters that consist of several.
            let names = names.split(|byte| *byte == 0xfe).next()?;
            for name in str::from_utf8(names).ok()?.chars() {
                let known = characters.entry(shape.clone()).or_insert(name);
                *known = name.min(*known);
            }
        }
        Some(Self { characters })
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

    /// Returns the rows of text in a picture, without the spaces at their ends. `picture` is a
    /// file in the format PPM, as QEMU writes it.
    ///
    /// # Errors
    /// Fails if it is no such file.
    pub fn read_picture(&self, picture: &[u8]) -> Result<Vec<String>> {
        let picture = Picture::read(picture).ok_or("QEMU's picture cannot be read")?;
        let rows = (0..picture.height / HEIGHT).map(|row| {
            let cells = (0..picture.width / WIDTH).map(|column| {
                let colours = picture.cell(row, column);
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
    fn cell(&self, row: usize, column: usize) -> Vec<[u8; 3]> {
        let rows = self.pixels.chunks_exact(self.width);
        let rows = rows.skip(row * HEIGHT).take(HEIGHT);
        rows.flat_map(|pixels| &pixels[column * WIDTH..][..WIDTH])
            .copied()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let font = Font::new().unwrap();
        for character in ' '..='~' {
            let count = font.characters.values().filter(|one| **one == character);
            assert_eq!(count.count(), 1, "{character}");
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
