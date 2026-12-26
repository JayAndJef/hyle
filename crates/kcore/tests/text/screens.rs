//! "Which screens work", where the characters are on them, and how they look.

use abi::Screen;
use kcore::text::{Grid, glyph};
use proptest::prelude::*;
use proptest::sample::select;

use super::{config, every, shown};

/// Where the addresses of a processor with 48 bits end.
const END: u64 = 1 << 48;

/// 256 MiB.
const LARGEST: u64 = 256 << 20;

/// The screen of the page: "1,920 × 1,200 pixels have 240 columns and 75 rows".
const USUAL: Screen = Screen {
    address: 0xc000_0000,
    width: 1920,
    height: 1200,
    row_size: 7680,
    bits_per_pixel: 32,
    red_shift: 16,
    red_size: 8,
    green_shift: 8,
    green_size: 8,
    blue_shift: 0,
    blue_size: 8,
};

/// The smallest one: "320 to 16,384 pixels in a row, and 200 to 16,384 rows".
const SMALLEST: Screen = Screen {
    width: 320,
    height: 200,
    row_size: 1280,
    ..USUAL
};

fn grid(screen: &Screen) -> Grid {
    match Grid::new(screen, END) {
        Ok(grid) => grid,
        Err(reason) => panic!("{reason}: {screen:?}"),
    }
}

/// Checks that a screen is refused, with a reason for the serial port.
fn refused(screen: &Screen, end: u64) {
    let Err(reason) = Grid::new(screen, end) else {
        panic!("{screen:?} works with addresses up to {end:#x}");
    };
    assert!(!reason.is_empty() && reason.is_ascii());
}

#[test]
fn the_screen_of_the_page_has_240_columns_and_75_rows() {
    let grid = grid(&USUAL);
    assert_eq!((grid.columns(), grid.rows()), (240, 75));
    assert_eq!(grid.range(), (0xc000_0000, 7680 * 1200));
}

/// "What is left at the right and at the bottom is black": only whole characters count.
#[test]
fn only_whole_characters_fit() {
    for (width, height, columns, rows) in [
        (320, 200, 40, 12),
        (327, 207, 40, 12),
        (328, 208, 41, 13),
        (1366, 768, 170, 48),
        (1024, 600, 128, 37),
        (3840, 2160, 480, 135),
        (4096, 16384, 512, 1024),
        (16384, 4096, 2048, 256),
    ] {
        let screen = Screen {
            width,
            height,
            row_size: width * 4,
            ..USUAL
        };
        let grid = grid(&screen);
        assert_eq!((grid.columns(), grid.rows()), (columns, rows));
    }
}

/// Rule 1: "The bootloader names a screen". Otherwise all fields are 0.
#[test]
fn there_must_be_a_screen() {
    refused(&Screen::default(), END);
    refused(&Screen::default(), u64::MAX);
}

/// Rule 2: "A pixel has 32 bits".
#[test]
fn a_pixel_must_have_32_bits() {
    for bits_per_pixel in (0..=64).chain([128, 1 << 32 | 32, u64::MAX]) {
        let screen = Screen {
            bits_per_pixel,
            ..USUAL
        };
        if bits_per_pixel == 32 {
            grid(&screen);
        } else {
            refused(&screen, END);
        }
    }
}

/// Rule 2: "each colour has 8 of them", of each of the three colours.
#[test]
fn a_colour_must_have_8_bits() {
    for size in [0, 1, 5, 6, 7, 9, 10, 16, 1 << 32 | 8, u64::MAX] {
        for screen in [
            Screen {
                red_size: size,
                ..USUAL
            },
            Screen {
                green_size: size,
                ..USUAL
            },
            Screen {
                blue_size: size,
                ..USUAL
            },
        ] {
            refused(&screen, END);
        }
    }
}

fn with_shifts([red_shift, green_shift, blue_shift]: [u64; 3]) -> Screen {
    Screen {
        red_shift,
        green_shift,
        blue_shift,
        ..USUAL
    }
}

/// Rule 2: "which do not overlap". They also lie in the 32 bits of the pixel, in any order.
#[test]
fn colours_must_not_overlap() {
    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let any_order =
        |shifts: [u64; 3]| orders.map(|order| with_shifts(order.map(|index: usize| shifts[index])));
    // The last ones are not at whole bytes.
    for right in [
        [0, 8, 16],
        [8, 16, 24],
        [0, 8, 24],
        [0, 16, 24],
        [1, 9, 17],
        [3, 12, 23],
    ] {
        for screen in any_order(right) {
            grid(&screen);
        }
    }
    for wrong in [
        [0, 0, 16],
        [8, 8, 8],
        [0, 7, 16],
        [0, 8, 15],
        [0, 1, 24],
        [9, 16, 24],
        // The last colour does not lie in the pixel.
        [0, 8, 25],
        [0, 8, 31],
        [0, 8, 32],
        [0, 8, 64],
        [0, 8, 1 << 32 | 16],
        [0, 8, u64::MAX],
        [0, 8, u64::MAX - 7],
        [u64::MAX, u64::MAX - 8, u64::MAX - 16],
    ] {
        for screen in any_order(wrong) {
            refused(&screen, END);
        }
    }
}

/// Rule 3: "There are 320 to 16,384 pixels in a row, and 200 to 16,384 rows."
#[test]
fn a_screen_is_neither_too_small_nor_too_large() {
    let wide = |width: u64| Screen {
        width,
        row_size: width.saturating_mul(4),
        ..SMALLEST
    };
    let high = |height| Screen { height, ..SMALLEST };
    for screen in [wide(320), wide(321), wide(16_383), wide(16_384)] {
        grid(&screen);
    }
    for screen in [high(200), high(201), high(16_383), high(16_384)] {
        grid(&screen);
    }
    for width in [0, 1, 319, 16_385, 1 << 32 | 1920, 1 << 62, u64::MAX] {
        refused(&wide(width), END);
        // Also if the rows are long enough, or 0 bytes long.
        let row_size = 65_536;
        refused(
            &Screen {
                row_size,
                ..wide(width)
            },
            END,
        );
    }
    for height in [0, 1, 199, 16_385, 1 << 32 | 1200, 1 << 62, u64::MAX] {
        refused(&high(height), END);
    }
}

/// Rule 4: "A row has at least 4 bytes for each pixel, and a multiple of 4."
#[test]
fn a_row_has_room_for_its_pixels() {
    for (width, row_size, works) in [
        (1920, 7680, true),
        (1920, 7684, true),
        (1920, 8192, true),
        (1920, 7676, false),
        (1920, 7679, false),
        (1920, 7681, false),
        (1920, 7682, false),
        (1920, 7683, false),
        (1920, 0, false),
        (1921, 7680, false),
        (1921, 7684, true),
        (320, 1276, false),
        (320, 1280, true),
        // Rows can be much longer than needed.
        (320, 1 << 20, true),
        (320, u64::MAX, false),
        (320, u64::MAX - 3, false),
        (320, 1 << 63, false),
        (320, 1 << 32 | 1280, false),
    ] {
        let screen = Screen {
            width,
            height: 200,
            row_size,
            ..USUAL
        };
        if works {
            grid(&screen);
        } else {
            refused(&screen, END);
        }
    }
}

/// Rule 4: "The first pixel is at a multiple of 4 too." It need not be at the start of a Page.
#[test]
fn the_first_pixel_is_at_a_multiple_of_4() {
    for offset in 0..16 {
        let address = 0xc000_0000 + offset;
        let screen = Screen { address, ..USUAL };
        if offset % 4 == 0 {
            assert_eq!(grid(&screen).range().0, address);
        } else {
            refused(&screen, END);
        }
    }
}

/// Rule 5: "All rows together take at most 256 MiB".
#[test]
fn a_screen_has_at_most_256_mib() {
    for width in [320, 4096] {
        let screen = Screen {
            width,
            height: 16_384,
            row_size: 16_384,
            ..USUAL
        };
        assert_eq!(grid(&screen).range().0, USUAL.address);
        // Now it is too much with and without the unused end of the last row.
        let row_size = 16_388;
        refused(&Screen { row_size, ..screen }, END);
    }
    // The largest one that is allowed, without a gap between the rows.
    let largest = Screen {
        width: 16_384,
        height: 4096,
        row_size: 65_536,
        ..USUAL
    };
    assert_eq!(grid(&largest).range(), (USUAL.address, LARGEST));
    let height = 4097;
    refused(&Screen { height, ..largest }, END);
    let height = 16_384;
    refused(&Screen { height, ..largest }, END);
}

/// Rule 5: "and end below what the processor can address".
///
/// The page leaves open whether the last byte of the screen can be the last one of all, so
/// that is not tried.
#[test]
fn a_screen_ends_below_the_end_of_the_addresses() {
    let size = USUAL.row_size * USUAL.height;
    for end in [1 << 32, 1 << 36, END, 1 << 52, u64::MAX - 3] {
        let last = end - size;
        let at = |address| Screen { address, ..USUAL };
        for address in [last - 4, last - 4096] {
            let found = Grid::new(&at(address), end);
            assert_eq!(found.unwrap().range(), (address, size));
        }
        for address in [last + 4, last + 4096, end - 4, end & !3, u64::MAX - 3] {
            refused(&at(address), end);
        }
    }
    // The end of the screen does not fit into 64 bits, and wraps around to a low address.
    let address = u64::MAX - size + 1 + 4096;
    refused(&Screen { address, ..USUAL }, u64::MAX);
}

/// Where a pixel is, from the page "The screen": the rows follow each other after `row_size`
/// bytes, and a pixel has 4.
fn pixel(screen: &Screen, x: u64, y: u64) -> usize {
    usize::try_from(y * screen.row_size + x * 4).unwrap()
}

/// "Characters are 8 × 16 pixels, without space between them".
#[test]
fn characters_are_8_by_16_pixels() {
    let padded = Screen {
        width: 1366,
        height: 768,
        row_size: 5632,
        ..USUAL
    };
    for screen in [USUAL, SMALLEST, padded] {
        let grid = grid(&screen);
        assert_eq!(grid.glyph_offset(0, 0, 0), Some(0));
        for (row, y) in (0..grid.rows()).zip((0..).step_by(16)).step_by(every(11)) {
            for (column, x) in (0..grid.columns()).zip((0..).step_by(8)).step_by(every(11)) {
                for line in 0..16 {
                    let found = grid.glyph_offset(column, row, line);
                    let expected = pixel(&screen, x, y + u64::try_from(line).unwrap());
                    assert_eq!(found, Some(expected), "{column}, {row}, {line}");
                }
            }
        }
    }
}

/// Nothing outside the screen has a place, also where a multiplication does not fit.
#[test]
fn there_is_no_character_outside_the_screen() {
    for screen in [USUAL, SMALLEST] {
        let grid = grid(&screen);
        let (columns, rows) = (grid.columns(), grid.rows());
        assert!(grid.glyph_offset(columns - 1, rows - 1, 15).is_some());
        for far in [0, 1, 1000, usize::MAX / 128, usize::MAX / 2] {
            assert_eq!(grid.glyph_offset(columns + far, 0, 0), None);
            assert_eq!(grid.glyph_offset(0, rows + far, 0), None);
            assert_eq!(grid.glyph_offset(0, 0, 16 + far), None);
            assert_eq!(grid.glyph_offset(columns + far, rows + far, 16 + far), None);
        }
        assert_eq!(grid.glyph_offset(usize::MAX, usize::MAX, usize::MAX), None);
    }
}

/// What the page says about rules 1 to 5, or `None` where it leaves something open.
///
/// All numbers have 128 bits, so nothing here can overflow.
fn works(screen: &Screen, end: u64) -> Option<bool> {
    let wide = u128::from;
    let shifts = [screen.red_shift, screen.green_shift, screen.blue_shift].map(wide);
    let sizes = [screen.red_size, screen.green_size, screen.blue_size];
    // Every bit of the pixel belongs to at most one colour.
    let users = |bit: u128| {
        shifts
            .iter()
            .filter(move |shift| (**shift..**shift + 8).contains(&bit))
    };
    let colours = (0..32).map(|bit| users(bit).count());
    let has_colours = screen.bits_per_pixel == 32
        && sizes == [8; 3]
        && colours.clone().max() == Some(1)
        && colours.sum::<usize>() == 24;
    let has_size =
        (320..=16_384).contains(&screen.width) && (200..=16_384).contains(&screen.height);
    let [row_size, width, height] = [screen.row_size, screen.width, screen.height].map(wide);
    let has_rows =
        row_size >= width * 4 && row_size.is_multiple_of(4) && screen.address.is_multiple_of(4);
    if !(has_colours && has_size && has_rows) {
        return Some(false);
    }
    // With the unused end of the last row, and without it.
    let ends = [row_size * height, row_size * (height - 1) + width * 4];
    let fits = ends.map(|size| {
        let last = wide(screen.address) + size;
        (last != wide(end)).then_some(size <= wide(LARGEST) && last < wide(end))
    });
    if fits[0] == fits[1] { fits[0] } else { None }
}

/// A screen that works, in which up to 3 fields are then replaced.
fn any_screen() -> impl Strategy<Value = Screen> {
    let right = (
        320..=16_384_u64,
        200..=16_384_u64,
        select(vec![0, 0, 4, 64, 4096]),
        0..1_u64 << 40,
        select(vec![[16, 8, 0], [0, 8, 16], [24, 16, 8], [1, 23, 12]]),
    )
        .prop_map(|(width, height, gap, address, shifts)| Screen {
            address: address * 4,
            width,
            height,
            row_size: width * 4 + gap,
            ..with_shifts(shifts)
        });
    let special = vec![
        0,
        1,
        2,
        3,
        4,
        7,
        8,
        9,
        16,
        24,
        25,
        31,
        32,
        33,
        199,
        200,
        201,
        319,
        320,
        321,
        1279,
        1280,
        1284,
        16_383,
        16_384,
        16_385,
        65_536,
        1 << 20,
        1 << 32,
        1 << 47,
        END - 4,
        END,
        1 << 63,
        u64::MAX - 3,
        u64::MAX,
    ];
    let value = prop_oneof![4 => select(special), 1 => any::<u64>(), 1 => 0..20_000_u64];
    let changes = prop::collection::vec((0..11, value), 0..3);
    (right, changes).prop_map(|(mut screen, changes)| {
        for (field, value) in changes {
            let place = match field {
                0 => &mut screen.address,
                1 => &mut screen.width,
                2 => &mut screen.height,
                3 => &mut screen.row_size,
                4 => &mut screen.bits_per_pixel,
                5 => &mut screen.red_shift,
                6 => &mut screen.red_size,
                7 => &mut screen.green_shift,
                8 => &mut screen.green_size,
                9 => &mut screen.blue_shift,
                _ => &mut screen.blue_size,
            };
            *place = value;
        }
        screen
    })
}

proptest! {
    #![proptest_config(config(20_000))]

    #[test]
    fn random_screens_work_as_the_page_says(
        screen in any_screen(),
        end in select(vec![1 << 36, END, 1 << 52, u64::MAX]),
        place in any::<[usize; 3]>(),
    ) {
        let found = Grid::new(&screen, end);
        if let Some(expected) = works(&screen, end) {
            prop_assert_eq!(found.is_ok(), expected, "{:?}", found.err());
        }
        let Ok(grid) = found else { return Ok(()) };
        let [columns, rows] = [screen.width / 8, screen.height / 16];
        prop_assert_eq!(u64::try_from(grid.columns()).unwrap(), columns);
        prop_assert_eq!(u64::try_from(grid.rows()).unwrap(), rows);
        // All that the kernel draws lies in the range that it checks for rule 6.
        let (address, size) = grid.range();
        prop_assert_eq!(address, screen.address);
        prop_assert!(size <= screen.row_size * screen.height);
        prop_assert!(size >= screen.row_size * (screen.height - 1) + screen.width * 4);
        let [column, row, line] = place;
        let (column, row) = (column % grid.columns(), row % grid.rows());
        let offset = grid.glyph_offset(column, row, line % 16).unwrap();
        prop_assert!(u64::try_from(offset + 8 * 4).unwrap() <= size);
        prop_assert_eq!(offset % 4, 0);
    }
}

// The font.

/// The pixels of a character that are set, as columns and lines. "The highest bit at the
/// left."
fn ink(character: u8) -> Vec<(u32, usize)> {
    let lines = glyph(character).iter().enumerate();
    let pixels = lines.flat_map(|(y, bits)| {
        let set = (0..8).filter(move |x| bits << x & 0x80 != 0);
        set.map(move |x| (x, y))
    });
    pixels.collect()
}

/// "The kernel can draw the characters from space to `~`."
#[test]
fn each_of_the_95_characters_looks_different() {
    let drawn: Vec<u8> = (b' '..=b'~').collect();
    assert_eq!(drawn.len(), 95);
    for one in &drawn {
        for other in &drawn {
            let is_same = glyph(*one) == glyph(*other);
            assert_eq!(is_same, one == other, "{one:#x} and {other:#x}");
        }
        assert_eq!(ink(*one).is_empty(), *one == b' ', "{one:#x}");
    }
}

/// "Any other one appears as `?`".
#[test]
fn other_characters_appear_as_a_question_mark() {
    for character in 0..=255 {
        let expected = glyph(shown(character));
        assert_eq!(glyph(character), expected, "{character:#x}");
    }
}

/// A few characters that look the same in every font, so that none is turned around or
/// belongs to another code.
#[test]
fn characters_are_not_turned_around() {
    let average = |values: Vec<f64>| {
        let count = f64::from(u32::try_from(values.len()).unwrap());
        values.iter().sum::<f64>() / count
    };
    let x = |character, lines: std::ops::Range<usize>| {
        let pixels = ink(character).into_iter();
        let pixels = pixels.filter(|(_, y)| lines.contains(y));
        average(pixels.map(|(x, _)| f64::from(x)).collect())
    };
    let y = |character| {
        let pixels = ink(character).into_iter();
        average(
            pixels
                .map(|(_, y)| f64::from(u32::try_from(y).unwrap()))
                .collect(),
        )
    };
    // The stroke of `L` is at the left, and `/` leans to the right.
    assert!(x(b'L', 0..8) < 3.5);
    assert!(x(b'/', 0..8) > x(b'/', 8..16));
    assert!(x(b'\\', 0..8) < x(b'\\', 8..16));
    // `_` is at the bottom, and `'` and `^` at the top.
    assert!(y(b'_') > 10.0);
    assert!(y(b'\'') < 7.0 && y(b'^') < 7.0);
    // `-` has one stroke, `=` has two, and `|` is one from the top to the bottom.
    let lines = |character| {
        let mut lines: Vec<usize> = ink(character).into_iter().map(|(_, y)| y).collect();
        lines.dedup();
        lines.len()
    };
    assert!(lines(b'-') < lines(b'=') && lines(b'=') < lines(b'|'));
}
