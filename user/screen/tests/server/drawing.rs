//! What is on the screen, read back from its pixels.

use super::*;

/// Reads text back that was drawn at the top left.
fn seen(tested: &Tested<'_, impl RootCalls>, count: u32) -> Vec<Seen> {
    (0..count)
        .map(|column| tested.paper.cell(0, column))
        .collect()
}

/// The example at the end of the page.
#[test]
fn the_example_of_the_page() {
    let root = StandIn::root();
    let tested = start(&root, EXAMPLE);
    let size = Answer::Size(protocol::terminal::Size {
        columns: 106,
        rows: 33,
    });
    let buffer = tested.client(2, 14);
    assert_eq!(tested.ask(14, Request::Size), Ok(size));
    let notification = tested.listen(14).unwrap();

    let drawn = tested.draw(14, &buffer, [0, 104], &cells("abc"));
    assert_eq!(drawn, Ok(Answer::Draw));
    // Terminal 1 is visible.
    assert_eq!(tested.paper.take_drawn(), 0);
    tested.press([alt('2')]);
    assert_eq!(tested.paper.take_drawn(), 3);
    assert_eq!(tested.paper.text(0).trim_start(), "ab");
    assert_eq!(tested.paper.cell(0, 105).character, 'b');
    assert_eq!(tested.paper.text(1), "c");
    tested.paper.check_borders();

    assert_eq!(tested.server.signals(notification), 1);
    tested.press([character('x')]);
    assert_eq!(tested.server.signals(notification), 2);
    assert_eq!(tested.next_keys(14), [character('x')]);
    let draw = Request::Draw {
        row: 0,
        column: 0,
        count: 1,
    };
    assert_eq!(tested.ask(15, draw), refused(Error::NotAllowed));
}

#[test]
fn everything_is_black_at_first() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    for (x, y) in (0..TINY.width).flat_map(|x| (0..TINY.height).map(move |y| (x, y))) {
        assert_eq!(tested.paper.pixel(x, y), 0);
    }
    tested.paper.check_borders();
}

/// All fonts and sizes of a pixel, and colours at strange places.
#[test]
fn every_character_looks_right_on_every_screen() {
    let colour = |shift, size| Colour { shift, size };
    let formats = [
        (32, colour(16, 8), colour(8, 8), colour(0, 8)),
        (32, colour(0, 8), colour(8, 8), colour(16, 8)),
        // Ten bits for each colour, and one with very different sizes.
        (32, colour(20, 10), colour(10, 10), colour(0, 10)),
        (32, colour(31, 1), colour(0, 12), colour(13, 3)),
        (24, colour(16, 8), colour(8, 8), colour(0, 8)),
        (24, colour(0, 8), colour(8, 8), colour(16, 8)),
        (16, colour(11, 5), colour(5, 6), colour(0, 5)),
        (16, colour(0, 4), colour(4, 4), colour(8, 4)),
    ];
    let text: Vec<_> = (' '..='~').map(Cell::new).collect();
    for (bits_per_pixel, red, green, blue) in formats {
        for size in FontSize::ALL {
            let width = size.width() * 100;
            // 800 pixels are too few for 100 columns of the next size.
            let screen = Screen {
                address: 0x8000_0ff8,
                width,
                height: size.height() + 3,
                row_size: width * bits_per_pixel / 8 + 5,
                bits_per_pixel,
                red,
                green,
                blue,
            };
            let root = StandIn::root();
            let tested = start(&root, screen);
            assert_eq!(tested.paper.size, size);
            let buffer = tested.client(1, 14);
            assert_eq!(tested.draw(14, &buffer, [0, 0], &text), Ok(Answer::Draw));
            let found = seen(&tested, 95);
            let wanted: Vec<_> = text
                .iter()
                .map(|cell| tested.paper.expected(*cell))
                .collect();
            assert_eq!(found, wanted);
            tested.paper.check_borders();
        }
    }
}

/// With `colours=light`, 0 and 7 change places, and so do 8 and 15.
#[test]
fn text_can_be_dark() {
    let root = StandIn::root();
    let tested = start_with(&root, EXAMPLE, Colours::Light);
    let (white, grey) = (pixel(&EXAMPLE, 7), pixel(&EXAMPLE, 8));
    // Empty cells are white from the start, and what is left at the edges stays black.
    let last = (33 * 24 - 1, 106 * 12 - 1);
    for (y, x) in [(0, 0), (400, 600), last] {
        assert_eq!(tested.paper.pixel(x, y), white);
    }
    tested.paper.check_borders();

    let buffer = tested.client(1, 14);
    let bold = Cell {
        bold: true,
        ..Cell::new('b')
    };
    let exchanged = Cell {
        exchanged: true,
        ..Cell::new('c')
    };
    let text = [Cell::new('a'), bold, exchanged];
    assert_eq!(tested.draw(14, &buffer, [0, 0], &text), Ok(Answer::Draw));
    let found = seen(&tested, 3).into_iter();
    let found: Vec<_> = found.map(|seen| (seen.colour, seen.behind)).collect();
    let expected = [(Some(0), white), (Some(grey), white), (Some(white), 0)];
    assert_eq!(found, expected);

    // All colours, in front and behind.
    let all: Vec<_> = (0..=255)
        .map(|colour| Cell {
            colour,
            behind: 255 - colour,
            ..Cell::new('#')
        })
        .collect();
    assert_eq!(tested.draw(14, &buffer, [0, 0], &all), Ok(Answer::Draw));
    for (index, cell) in (0..).zip(all) {
        let found = tested.paper.cell(index / 106, index % 106);
        assert_eq!(found, tested.paper.expected(cell), "{index}");
    }
    // Another terminal is empty, so white again.
    tested.press([alt('2')]);
    assert_eq!(tested.paper.pixel(0, 0), white);
    assert_eq!(tested.paper.text(0), "");
    tested.paper.check_borders();
}

#[test]
fn it_has_the_256_colours() {
    // Some that everybody knows.
    assert_eq!(pixel(&EXAMPLE, 16), 0x00_0000);
    assert_eq!(pixel(&EXAMPLE, 21), 0x00_00ff);
    assert_eq!(pixel(&EXAMPLE, 196), 0xff_0000);
    assert_eq!(pixel(&EXAMPLE, 208), 0xff_8700);
    assert_eq!(pixel(&EXAMPLE, 231), 0xff_ffff);
    assert_eq!(pixel(&EXAMPLE, 232), 0x08_0808);
    assert_eq!(pixel(&EXAMPLE, 255), 0xee_eeee);

    let root = StandIn::root();
    let tested = start(&root, EXAMPLE);
    let buffer = tested.client(1, 14);
    let all: Vec<_> = (0..=255)
        .map(|colour| Cell {
            colour,
            behind: 255 - colour,
            ..Cell::new('#')
        })
        .collect();
    assert_eq!(tested.draw(14, &buffer, [0, 0], &all), Ok(Answer::Draw));
    for (index, cell) in (0..).zip(all) {
        let found = tested.paper.cell(index / 106, index % 106);
        assert_eq!(found, tested.paper.expected(cell), "{index}");
    }
}

#[test]
fn bold_underlined_and_exchanged() {
    let root = StandIn::root();
    let tested = start(&root, EXAMPLE);
    let buffer = tested.client(1, 14);
    let mut all = Vec::new();
    for look in 0..8 {
        for colour in [1, 7, 8, 200] {
            for character in ['g', ' '] {
                all.push(Cell {
                    colour,
                    behind: 4,
                    bold: look & 1 != 0,
                    underlined: look & 2 != 0,
                    exchanged: look & 4 != 0,
                    ..Cell::new(character)
                });
            }
        }
    }
    assert_eq!(tested.draw(14, &buffer, [0, 0], &all), Ok(Answer::Draw));
    let wanted: Vec<_> = all
        .iter()
        .map(|cell| tested.paper.expected(*cell))
        .collect();
    assert_eq!(seen(&tested, 64), wanted);
    // Bold red is the bright red, and a bright colour stays as it is.
    assert_eq!(tested.paper.cell(0, 8).colour, Some(0xff_0000));
    assert_eq!(tested.paper.cell(0, 12).colour, Some(0x7f_7f7f));
}

#[test]
fn control_characters_look_like_spaces() {
    let root = StandIn::root();
    let tested = start(&root, EXAMPLE);
    let buffer = tested.client(1, 14);
    let controls = ('\0'..=' ').chain('\u{7f}'..='\u{9f}');
    let all: Vec<_> = controls.map(Cell::new).collect();
    assert_eq!(tested.draw(14, &buffer, [0, 0], &all), Ok(Answer::Draw));
    for found in seen(&tested, 66) {
        assert_eq!(found, tested.paper.expected(Cell::new(' ')));
    }
}

/// Such as an emoji, or a character from a part of Unicode that has none.
#[test]
fn an_unknown_character_is_an_empty_box() {
    for size in FontSize::ALL {
        let screen = Screen {
            width: size.width() * 100,
            height: size.height(),
            ..EXAMPLE
        };
        let screen = Screen {
            row_size: screen.width * 4,
            ..screen
        };
        let root = StandIn::root();
        let tested = start(&root, screen);
        let buffer = tested.client(1, 14);
        let text = cells("😀\u{378}\u{10ffff}");
        assert_eq!(tested.draw(14, &buffer, [0, 0], &text), Ok(Answer::Draw));
        let (width, height) = (size.width(), size.height());
        let margin = height / 8;
        for column in 0..3 {
            let (rows, colour, behind) = tested.paper.shape(0, column);
            assert_eq!((colour, behind), (Some(0xe5_e5e5), 0));
            for (y, row) in (0..).zip(rows) {
                for x in 0..width {
                    let is_inside =
                        (1..width - 1).contains(&x) && (margin..height - margin).contains(&y);
                    let is_edge =
                        x == 1 || x == width - 2 || y == margin || y == height - margin - 1;
                    let is_set = row & (1 << 15 >> x) != 0;
                    assert_eq!(is_set, is_inside && is_edge, "{size:?} {x} {y}");
                }
            }
        }
    }
}

#[test]
fn it_draws_only_what_has_changed() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    let buffer = tested.client(1, 14);
    let draw = |text| {
        let drawn = tested.draw(14, &buffer, [0, 0], &cells(text));
        assert_eq!(drawn, Ok(Answer::Draw));
        tested.paper.take_drawn()
    };
    assert_eq!(draw("hello"), 5);
    assert_eq!(draw("hello"), 0);
    assert_eq!(draw("hallo"), 1);
    assert_eq!(draw("     "), 5);
    // Another look is a change too.
    let red = Cell {
        colour: 1,
        ..Cell::new('h')
    };
    for count in [1, 0] {
        assert_eq!(tested.draw(14, &buffer, [0, 0], &[red]), Ok(Answer::Draw));
        assert_eq!(tested.paper.take_drawn(), count);
    }
}

#[test]
fn it_fills_the_whole_grid_at_once() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    let buffer = tested.client(1, 14);
    let text = "0123456789".repeat(4);
    assert_eq!(
        tested.draw(14, &buffer, [0, 0], &cells(&text)),
        Ok(Answer::Draw)
    );
    for row in 0..4 {
        assert_eq!(tested.paper.text(row), "0123456789");
    }
    // Up to the last place.
    assert_eq!(
        tested.draw(14, &buffer, [3, 8], &cells("ab")),
        Ok(Answer::Draw)
    );
    assert_eq!(tested.paper.text(3), "01234567ab");
    tested.paper.check_borders();
}

#[test]
fn the_cursor_exchanges_both_colours() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    let buffer = tested.client(1, 14);
    let mut text = cells("abc");
    text[2].exchanged = true;
    assert_eq!(tested.draw(14, &buffer, [0, 0], &text), Ok(Answer::Draw));
    let is_exchanged = |column| tested.paper.cell(0, column).behind != 0;
    let exchanged = || [0, 1, 2].map(is_exchanged);
    tested.paper.take_drawn();
    // It is hidden at first, and can be placed without being shown.
    tested.cursor(14, 0, 0, false);
    assert_eq!(
        (exchanged(), tested.paper.take_drawn()),
        ([false, false, true], 0)
    );
    tested.cursor(14, 0, 0, true);
    assert_eq!(
        (exchanged(), tested.paper.take_drawn()),
        ([true, false, true], 1)
    );
    tested.cursor(14, 0, 1, true);
    assert_eq!(
        (exchanged(), tested.paper.take_drawn()),
        ([false, true, true], 2)
    );
    // It is visible also on a cell that is exchanged already.
    tested.cursor(14, 0, 2, true);
    assert_eq!(
        (exchanged(), tested.paper.take_drawn()),
        ([false, false, false], 2)
    );
    tested.cursor(14, 0, 2, true);
    assert_eq!(tested.paper.take_drawn(), 0);
    // It stays where it is when the character below it changes.
    assert_eq!(
        tested.draw(14, &buffer, [0, 2], &cells("d")),
        Ok(Answer::Draw)
    );
    assert_eq!(exchanged(), [false, false, true]);
    assert_eq!(tested.paper.cell(0, 2).character, 'd');
    tested.cursor(14, 0, 2, false);
    assert_eq!(exchanged(), [false; 3]);
}

/// Each terminal has its own characters and its own cursor.
#[test]
fn each_terminal_is_on_the_screen_when_it_is_chosen() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    for terminal in 1..=4 {
        let client = 10 + terminal;
        let buffer = tested.client(terminal, client);
        let text = cells(&terminal.to_string().repeat(3));
        assert_eq!(
            tested.draw(client, &buffer, [0, 0], &text),
            Ok(Answer::Draw)
        );
        tested.cursor(client, 1, terminal, true);
    }
    for (key, terminal) in [('3', 3), ('1', 1), ('1', 1), ('4', 4), ('2', 2)] {
        tested.press([alt(key)]);
        assert_eq!(tested.paper.text(0), key.to_string().repeat(3));
        for column in 0..10 {
            let is_cursor = tested.paper.cell(1, column).behind != 0;
            assert_eq!(is_cursor, column == terminal);
        }
    }
}

#[test]
fn a_terminal_is_cleared_when_somebody_else_gets_it() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    let buffer = tested.client(1, 14);
    assert_eq!(
        tested.draw(14, &buffer, [2, 3], &cells("old")),
        Ok(Answer::Draw)
    );
    tested.cursor(14, 3, 3, true);
    tested.paper.take_drawn();
    tested.give(1, 15);
    assert_eq!(tested.paper.take_drawn(), 4);
    for row in 0..4 {
        assert_eq!(tested.paper.text(row), "");
        assert_eq!(tested.paper.cell(row, 3).behind, 0);
    }
    // Also if it is the same program again.
    let buffer = tested.buffer(15).unwrap();
    assert_eq!(
        tested.draw(15, &buffer, [0, 0], &cells("new")),
        Ok(Answer::Draw)
    );
    tested.give(1, 15);
    assert_eq!(tested.paper.text(0), "");
}

/// So that somebody can read why it has ended.
#[test]
fn the_text_of_a_program_that_has_ended_stays() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    let buffer = tested.client(1, 14);
    assert_eq!(
        tested.draw(14, &buffer, [0, 0], &cells("oops")),
        Ok(Answer::Draw)
    );
    tested.end(14);
    assert_eq!(tested.paper.text(0), "oops");
}
