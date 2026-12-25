//! Long random sequences of keys. After each one, the text, the cursor and the screen must be
//! those of the simple editor in `model.rs`, and a complete new drawing must give the same
//! screen as all the small changes before.

use edit::session::{Order, Saved, Session};
use edit::shape::{Cell, Width, add_cells, width};
use edit::text::{PIECE, Text};
use edit::view::View;
use proptest::prelude::*;
use protocol::keyboard::{Key, Special};
use protocol::screen;
use protocol::terminal::Size;

use crate::model::Model;
use crate::world::{Printer, VERSION, ctrl, key, keys, special};

/// What somebody does.
#[derive(Clone, Debug)]
enum Step {
    Key(Key),
    /// Ctrl+F, a text, so many times Enter, and Escape.
    Search(String, usize),
    /// Ctrl+S, and it works.
    Save,
}

fn any_key() -> impl Strategy<Value = Key> {
    let character = prop::sample::select(vec!['a', 'b', ' ', '\t', '\n', 'é', '漢', '\u{301}']);
    let moves = prop::sample::select(vec![
        Special::Up,
        Special::Down,
        Special::Left,
        Special::Right,
        Special::Home,
        Special::End,
        Special::PageUp,
        Special::PageDown,
    ]);
    let letter = prop::sample::select(vec!['z', 'z', 'y', 'y', 'k', 'k', 'u', 'U', 'c', 'x']);
    let with_ctrl = prop::sample::select(vec![
        Special::Home,
        Special::End,
        Special::Left,
        Special::Delete,
    ]);
    let others = vec![
        key('\x1b'),
        special(Special::F1),
        special(Special::Insert),
        Key {
            alt: true,
            ..key('a')
        },
    ];
    prop_oneof![
        10 => character.prop_map(key),
        10 => moves.prop_map(special),
        3 => Just(key('\x08')),
        3 => Just(special(Special::Delete)),
        6 => letter.prop_map(ctrl),
        1 => with_ctrl.prop_map(|code| Key { ctrl: true, ..special(code) }),
        1 => prop::sample::select(others),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        8 => any_key().prop_map(Step::Key),
        1 => ("[ab\t]{1,2}", 1_usize..4).prop_map(|(text, count)| Step::Search(text, count)),
        1 => Just(Step::Save),
    ]
}

/// Turns a cell of the terminal into one of the editor.
fn cell(cell: &screen::Cell) -> Cell {
    let look = screen::Cell {
        character: ' ',
        exchanged: false,
        ..*cell
    };
    assert_eq!(look, screen::Cell::default(), "nobody has chosen this look");
    Cell {
        character: cell.character,
        is_marked: cell.exchanged,
    }
}

/// Returns all of a text.
fn all_of(text: &Text) -> String {
    text.parts(0..text.size()).collect()
}

/// Columns and rows of the screens.
const SIZES: [(u64, u64); 10] = [
    (1, 1),
    (1, 4),
    (2, 3),
    (4, 5),
    (6, 7),
    (10, 1),
    (10, 6),
    (11, 4),
    (17, 3),
    (40, 7),
];

thread_local! {
    /// Two terminals of each size. One gets only the changes, and the other one everything each
    /// time. The next text begins on them as the last one has left them.
    static PRINTERS: [[Printer; 2]; 10] = SIZES.map(|(columns, rows)| {
        [(); 2].map(|()| Printer::new(Size { columns, rows }))
    });
}

/// Lets two editors do the same steps, and compares them after each one.
fn compare(
    text: &str,
    size: Size,
    steps: impl Iterator<Item = Step>,
    [part, whole]: &[Printer; 2],
) -> Result<(), TestCaseError> {
    let [columns, rows] = [size.columns, size.rows].map(|count| usize::try_from(count).unwrap());
    let mut session = Session::new(
        Text::new(text).unwrap(),
        Some("a".into()),
        Some(VERSION),
        size,
    );
    let mut model = Model::new(text, columns, rows);
    let mut out = String::new();
    let mut view = View::begin(size, &mut out);
    for step in steps {
        match &step {
            Step::Key(key) => {
                prop_assert_eq!(session.key(*key), None);
                model.key(*key);
            }
            Step::Search(text, count) => {
                prop_assert_eq!(session.key(ctrl('f')), None);
                model.rest();
                for character in text.chars() {
                    prop_assert_eq!(session.key(key(character)), None);
                }
                for _ in 0..*count {
                    prop_assert_eq!(session.key(key('\n')), None);
                    model.search(text);
                    // While the search goes on, the place is marked.
                    let picture = session.picture();
                    let (cells, _) = model.picture();
                    if rows > 1 {
                        prop_assert_eq!(&picture.cells[..cells.len()], &cells[..], "{:?}", step);
                    }
                }
                prop_assert_eq!(session.key(key('\x1b')), None);
                model.found = None;
            }
            Step::Save => {
                let order = session.key(ctrl('S'));
                prop_assert!(matches!(order, Some(Order::Save(_))));
                prop_assert_eq!(session.saved(Saved::Done(VERSION)), None);
                model.save();
            }
        }
        let editor = session.editor();
        prop_assert_eq!(&all_of(editor.text()), model.text(), "{:?}", step);
        prop_assert_eq!(editor.cursor(), model.cursor, "{:?}", step);
        prop_assert_eq!(editor.is_changed(), model.is_changed(), "{:?}", step);

        let picture = session.picture();
        let (cells, cursor) = model.picture();
        // With one row, a message can cover the text.
        if rows > 1 {
            prop_assert_eq!(&picture.cells[..cells.len()], &cells[..], "{:?}", step);
        }
        prop_assert_eq!(picture.cursor, cursor, "{:?}", step);

        view.show(&picture, &mut out);
        part.print(&out);
        out.clear();
        View::end(&mut out);
        View::begin(size, &mut out).show(&picture, &mut out);
        whole.print(&out);
        out.clear();
        for screen in [&part.screen, &whole.screen] {
            let shown: Vec<Cell> = screen.cells().iter().map(cell).collect();
            prop_assert_eq!(&shown, &picture.cells, "{:?}", step);
            prop_assert_eq!(screen.cursor(), picture.cursor, "{:?}", step);
        }
        // Nothing has changed, so nothing is printed.
        view.show(&session.picture(), &mut out);
        prop_assert_eq!(&out, "");
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn the_editor_does_the_same_as_the_model(
        text in "([ab]{0,3}|[\t\n\n\r\u{1}\u{7f}\u{85}é漢]|[ab ]{20,40}){0,12}",
        size in 0..SIZES.len(),
        // The same key often comes several times.
        steps in prop::collection::vec((step(), 1_usize..4), 1..80),
    ) {
        let steps = steps.into_iter().flat_map(|(step, count)| vec![step; count]);
        let (columns, rows) = SIZES[size];
        PRINTERS.with(|printers| {
            compare(&text, Size { columns, rows }, steps, &printers[size])
        })?;
    }

    /// The text alone, with parts that are larger than a piece.
    #[test]
    fn the_pieces_are_like_one_string(
        steps in prop::collection::vec(
            (
                any::<prop::sample::Index>(),
                0_usize..12_000,
                "[ab\t]{0,3}|\n|é漢|\u{1}x",
                0_usize..6_000,
            ),
            1..25,
        ),
        places in prop::collection::vec(any::<prop::sample::Index>(), 3),
        wanted in "[ab]{1,4}|漢é|\n[ab]|\u{1}x\u{1}",
    ) {
        let mut text = Text::default();
        let mut model = String::new();
        for (at, removed, new, count) in steps {
            let start = model.floor_char_boundary(at.index(model.len() + 1));
            let end = model.floor_char_boundary((start + removed).min(model.len()));
            let new = new.repeat(count);
            let mut other = Text::new(&new).unwrap();
            text.exchange(start..end, &mut other).unwrap();
            prop_assert_eq!(&all_of(&other), &model[start..end]);
            prop_assert_eq!(other.size(), end - start);
            model.replace_range(start..end, &new);

            prop_assert_eq!(&all_of(&text), &model);
            prop_assert_eq!(text.size(), model.len());
            let mut pieces = text.parts(0..text.size());
            prop_assert!(pieces.all(|piece| (1..=PIECE).contains(&piece.len())));
        }
        for at in places {
            let at = model.floor_char_boundary(at.index(model.len() + 1));
            look_around(&text, &model, at)?;
            let found = model[at..].find(&wanted).map(|found| at + found);
            prop_assert_eq!(text.find(&wanted, at), found);
            let mut short = Text::new(&model).unwrap();
            short.truncate(at);
            short.push("end").unwrap();
            prop_assert_eq!(all_of(&short), model[..at].to_owned() + "end");
        }
    }

    /// Two numbers are enough to know the width of a piece in every column.
    #[test]
    fn the_width_of_a_piece_fits_every_column(
        piece in "[a\t\u{1}\u{85}漢]{0,12}",
        column in 0_usize..30,
    ) {
        let end = piece.chars().fold(column, |column, one| column + width(one, column));
        prop_assert_eq!(Width::of(&piece).end(column), end);
    }
}

/// Asks everything about one place, and compares it with what a `String` says.
fn look_around(text: &Text, model: &str, at: usize) -> Result<(), TestCaseError> {
    let place = text.place(at);
    prop_assert_eq!(place.at(), at);
    let next = model[at..].chars().next();
    let next = next.map(|one| (one, text.place(at + one.len_utf8())));
    prop_assert_eq!(text.next(place), next);
    let previous = model[..at].chars().next_back();
    let previous = previous.map(|one| (one, text.place(at - one.len_utf8())));
    prop_assert_eq!(text.previous(place), previous);

    let start = model[..at].rfind('\n').map_or(0, |end| end + 1);
    let end = model[at..].find('\n').map_or(model.len(), |end| at + end);
    let first = text.place(start);
    prop_assert_eq!(text.line_start(place), first);
    prop_assert_eq!(text.line_end(place), text.place(end));
    let next = (end < model.len()).then(|| text.place(end + 1));
    prop_assert_eq!(text.next_line(place), next);
    let number = model[..at].matches('\n').count();
    prop_assert_eq!(text.line_number(place), number);
    prop_assert_eq!(text.line(number), first);

    let mut column = 0;
    let mut starts = Vec::new();
    for (offset, character) in model[start..end].char_indices() {
        starts.push((start + offset, column));
        column += width(character, column);
    }
    starts.push((end, column));
    let (_, own) = *starts.iter().find(|(start, _)| *start == at).unwrap();
    prop_assert_eq!(text.column(first, place), own);
    // The last character that does not start behind the column.
    for wanted in [own, own + 5, own / 2] {
        let covers = starts.iter().rev().find(|(_, column)| *column <= wanted);
        let (at, column) = *covers.unwrap();
        prop_assert_eq!(text.at_column(first, wanted), (text.place(at), column));
    }
    Ok(())
}

/// Every character takes as many columns as it says, in every column.
#[test]
fn every_character_is_as_wide_as_it_says() {
    for character in '\0'..='\u{2ff}' {
        for column in 0..17 {
            let mut cells = Vec::new();
            add_cells(character, column, false, &mut cells);
            assert_eq!(cells.len(), width(character, column), "{character:?}");
        }
    }
}

/// A file never controls the terminal, whatever is in it or in its name.
#[test]
fn no_character_reaches_the_terminal_that_it_would_not_show() {
    // Short lines, so that all of them are on the screen.
    let all: Vec<char> = ('\0'..='\u{2ff}').collect();
    let lines = all.chunks(16).map(String::from_iter);
    let all = lines.collect::<Vec<_>>().join("\n");
    let size = Size {
        columns: 80,
        rows: 200,
    };
    let mut session = Session::new(Text::new(&all).unwrap(), Some(all), Some(VERSION), size);
    let mut out = String::new();
    let mut view = View::begin(size, &mut out);
    for pressed in keys("<right>^f\t\u{85}\u{9b}\n\n\u{7f}<esc>^q<esc>^s") {
        session.key(pressed);
        view.show(&session.picture(), &mut out);
    }
    for saved in [
        Saved::Exists,
        Saved::Changed,
        Saved::NewExists,
        Saved::Done(VERSION),
    ] {
        session.saved(saved);
        view.show(&session.picture(), &mut out);
    }
    // What is left after taking out the codes of the editor itself.
    let mut rest = out.as_str();
    while let Some(at) = rest.find(char::is_control) {
        let code = &rest[at..];
        assert!(code.starts_with("\x1b["), "{:?}", code.chars().next());
        let end = code[2..].find(|one: char| one.is_ascii_alphabetic());
        let end = end.unwrap() + 2;
        assert!("HKJmh".contains(&code[end..=end]), "{:?}", &code[..=end]);
        rest = &code[end + 1..];
    }
}
