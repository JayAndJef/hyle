//! Compares the server with four plain arrays, for random requests.

use proptest::prelude::*;

use super::*;

/// The size of the grid on [`TINY`].
const COLUMNS: usize = 10;
const CELLS: usize = 4 * COLUMNS;

/// What somebody does.
#[derive(Clone, Debug)]
enum Step {
    /// The program of a terminal draws. The place can be too far at the end.
    Draw(usize, usize, Vec<Cell>),
    /// The program of a terminal places its cursor.
    Cursor(usize, usize, bool),
    /// `init` gives a terminal to a new program. The old one ends before or after that.
    Give(usize, bool),
    /// Somebody chooses a terminal.
    Choose(usize),
}

/// One terminal in the model.
#[derive(Clone)]
struct Model {
    /// Its cells.
    cells: Vec<Cell>,
    /// Its cursor.
    cursor: Option<usize>,
}

impl Model {
    /// A terminal right after `give`.
    fn new() -> Self {
        Self {
            cells: vec![Cell::default(); CELLS],
            cursor: None,
        }
    }

    /// Returns its cells, with the cursor.
    fn look(&self) -> Vec<Cell> {
        let mut cells = self.cells.clone();
        if let Some(cursor) = self.cursor {
            cells[cursor].exchanged ^= true;
        }
        cells
    }
}

fn cell() -> impl Strategy<Value = Cell> {
    // Few characters and colours, so that often nothing changes.
    let characters = prop_oneof![Just(' '), Just('a'), prop::char::range(' ', '~')];
    let colours = || prop_oneof![Just(7), Just(0), any::<u8>()];
    (characters, colours(), colours(), 0..8_u8).prop_map(|(character, colour, behind, look)| Cell {
        character,
        colour,
        behind,
        bold: look & 1 != 0,
        underlined: look & 2 != 0,
        exchanged: look & 4 != 0,
    })
}

fn step() -> impl Strategy<Value = Step> {
    let cells = prop::collection::vec(cell(), 1..=CELLS);
    prop_oneof![
        5 => (0..4_usize, 0..CELLS, cells).prop_map(|(at, place, cells)| Step::Draw(at, place, cells)),
        3 => (0..4_usize, 0..CELLS, any::<bool>()).prop_map(|(at, place, show)| Step::Cursor(at, place, show)),
        1 => (0..4_usize, any::<bool>()).prop_map(|(at, before)| Step::Give(at, before)),
        2 => (0..4_usize).prop_map(Step::Choose),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 120, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn it_follows_four_plain_arrays(
        steps in prop::collection::vec(step(), 1..40),
        colours in prop::sample::select(&Colours::ALL[..]),
    ) {
        let root = StandIn::root();
        let tested = start_with(&root, TINY, colours);
        let mut model = [(); 4].map(|()| Model::new());
        let mut clients: Vec<_> = (1..=4).map(|terminal| {
            let client = 10 + terminal;
            (client, tested.client(terminal, client))
        }).collect();
        let (mut next, mut visible) = (15, 0);
        let mut shown = Model::new().look();
        for step in steps {
            match step {
                Step::Draw(at, place, cells) => {
                    let (client, buffer) = &clients[at];
                    let position = [place / COLUMNS, place % COLUMNS].map(|number| number as u64);
                    let answer = tested.draw(*client, buffer, position, &cells);
                    if let Some(places) = model[at].cells.get_mut(place..place + cells.len()) {
                        places.copy_from_slice(&cells);
                        prop_assert_eq!(answer, Ok(Answer::Draw));
                    } else {
                        let error = Error::InvalidArgument(protocol::Argument::Word3);
                        prop_assert_eq!(answer, refused(error));
                    }
                }
                Step::Cursor(at, place, is_visible) => {
                    let [row, column] = [place / COLUMNS, place % COLUMNS].map(|number| number as u64);
                    tested.cursor(clients[at].0, row, column, is_visible);
                    model[at].cursor = is_visible.then_some(place);
                }
                Step::Give(at, ends_before) => {
                    let (old, _) = clients[at];
                    if ends_before {
                        tested.end(old);
                    }
                    let buffer = tested.client(at as u64 + 1, next);
                    clients[at] = (next, buffer);
                    if !ends_before {
                        tested.end(old);
                    }
                    next += 1;
                    model[at] = Model::new();
                }
                Step::Choose(at) => {
                    visible = at;
                    tested.press([alt(['1', '2', '3', '4'][at])]);
                }
            }
            let wanted = model[visible].look();
            let changed = wanted.iter().zip(&shown).filter(|(new, old)| new != old).count();
            prop_assert_eq!(tested.paper.take_drawn(), changed);
            for (place, cell) in wanted.iter().enumerate() {
                let found = tested.paper.cell((place / COLUMNS) as u32, (place % COLUMNS) as u32);
                prop_assert_eq!(found, tested.paper.expected(*cell), "{}", place);
            }
            shown = wanted;
        }
        tested.paper.check_borders();
    }
}
