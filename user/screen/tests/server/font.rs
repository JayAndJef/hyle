//! The shapes of the characters.

use spleen_font::PSF2Font;

use super::*;

/// Every character of the three files, with its shape.
#[test]
fn it_reads_all_three_files() {
    // What the files have, counted with another program.
    for (size, count) in [
        (FontSize::Small, 705),
        (FontSize::Middle, 662),
        (FontSize::Large, 705),
    ] {
        let font = Font::new(size).unwrap();
        assert_eq!(font.size(), size);
        let unknown = shape(&font, '\u{378}');
        let known =
            |character: &char| !character.is_control() && shape(&font, *character) != unknown;
        assert_eq!(('\0'..=char::MAX).filter(known).count(), count, "{size:?}");
    }
}

/// Returns all rows of a character.
fn shape(font: &Font, character: char) -> Vec<u16> {
    let shape = font.shape(character);
    (0..font.size().height())
        .map(|row| shape.row(row))
        .collect()
}

#[test]
fn ascii_is_as_in_the_files() {
    for size in FontSize::ALL {
        let font = Font::new(size).unwrap();
        for character in ' '..='~' {
            assert_eq!(shape(&font, character), ascii_shape(size, character));
        }
    }
}

/// These shapes can be checked by eye, so nothing has moved or is upside down.
#[test]
fn a_letter_and_a_line() {
    let font = Font::new(FontSize::Small).unwrap();
    let draw = |character| {
        let rows = shape(&font, character).into_iter();
        let row = |row: u16| {
            let bits = (0..8).map(|x| if row & (1 << 15 >> x) != 0 { '#' } else { '.' });
            bits.collect::<String>()
        };
        rows.map(row).collect::<Vec<_>>()
    };
    let letter = draw('L');
    println!("{letter:#?}");
    let used: Vec<_> = letter.iter().filter(|row| row.contains('#')).collect();
    // A long line at the left, and one at the bottom.
    let (last, others) = used.split_last().unwrap();
    assert!(
        others.len() > 6
            && others
                .iter()
                .all(|row| row.starts_with("##") || row.starts_with(".##"))
    );
    assert!(last.matches('#').count() > 5);
    // `│` goes from the top to the bottom, and `─` from the left to the right.
    let vertical = draw('│');
    assert!(
        vertical
            .iter()
            .all(|row| *row == vertical[0] && row.contains('#'))
    );
    let horizontal = draw('─');
    assert!(horizontal.contains(&"########".to_owned()));
}

/// The programs for the terminal need them, and many share their shape with others.
#[test]
fn it_has_lines_and_letters_with_accents() {
    for size in FontSize::ALL {
        let font = Font::new(size).unwrap();
        let unknown = shape(&font, '\u{378}');
        for character in "─│┌┐└┘├┤┬┴┼═║╔╗╚╝█▀▄äöüßéèçñÅΑЖя•–€".chars()
        {
            assert_ne!(shape(&font, character), unknown, "{size:?} {character}");
        }
        // The same shape for three characters.
        assert_eq!(shape(&font, 'A'), shape(&font, 'Α'));
        assert_eq!(shape(&font, 'A'), shape(&font, 'А'));
    }
}

/// This is why the server reads the files itself. If a new version of the crate makes this test
/// fail, the crate may be able to do it.
#[test]
fn the_crate_cannot_read_them() {
    let font = PSF2Font::new(FONT_8X16).unwrap();
    assert_ne!(font.height, 16);
    for file in [FONT_12X24, FONT_16X32] {
        let mut font = PSF2Font::new(file).unwrap();
        assert!(font.glyph_for_utf8("é".as_bytes()).is_some());
        assert!(font.glyph_for_utf8("─".as_bytes()).is_none());
    }
}
