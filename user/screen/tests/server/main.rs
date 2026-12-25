//! Tests of the screen server on any system. The stand-ins take the place of the kernel and of
//! the root program. [`Paper`] is a screen, and [`Paper::cell`] reads characters back from its
//! pixels.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

mod drawing;
mod font;
mod keys;
mod layout;
mod random;
mod requests;

use std::cell::{RefCell, RefMut};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use abi::SlotName;
use protocol::keyboard::{Key, KeyCode};
use protocol::programs::{Colour, LAST_SLOT, Screen};
use protocol::screen::{Answer, Cell, NUMBER, Request};
use protocol::terminal::TerminalNumber;
use protocol::{Error, Failure, ProgramNumber};
use runtime::client::Connection;
use runtime::clients::Clients;
use runtime::root::{Mapping, Root, RootCalls};
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;
use screen::{CLIENTS, Colours, Font, FontSize, Keyboard, Layout, Pixels, ScreenServer};
use spleen_font::{FONT_8X16, FONT_12X24, FONT_16X32};

/// The number of the server as a program.
const SERVER: u64 = 7;

/// The number of `init`.
const INIT: u64 = 1;

/// What a byte of the memory holds that nobody has written.
const UNTOUCHED: u8 = 0xee;

/// The screen of the page, with 1,280 × 800 pixels of 32 bits.
const EXAMPLE: Screen = Screen {
    address: 0x8000_0000,
    width: 1_280,
    height: 800,
    row_size: 5_120,
    bits_per_pixel: 32,
    red: Colour { shift: 16, size: 8 },
    green: Colour { shift: 8, size: 8 },
    blue: Colour { shift: 0, size: 8 },
};

/// A screen with 10 × 4 characters, and some pixels left. Its rows are longer than what is
/// visible, and it does not start at a Page.
const TINY: Screen = Screen {
    address: 0x8000_0010,
    width: 85,
    height: 70,
    row_size: 400,
    ..EXAMPLE
};

/// Returns red, green and blue of a colour, as `xterm` has them. This is written in another way
/// than in the server.
fn mixture(colour: u8) -> [u64; 3] {
    let number = u64::from(colour);
    let packed = match number {
        0..16 => [
            0x00_0000, 0xcd_0000, 0x00_cd00, 0xcd_cd00, 0x00_00ee, 0xcd_00cd, 0x00_cdcd, 0xe5_e5e5,
            0x7f_7f7f, 0xff_0000, 0x00_ff00, 0xff_ff00, 0x5c_5cff, 0xff_00ff, 0x00_ffff, 0xff_ffff,
        ][usize::from(colour)],
        16..232 => {
            let step = |step: u64| if step == 0 { 0 } else { 55 + 40 * step };
            let number = number - 16;
            step(number / 36) << 16 | step(number / 6 % 6) << 8 | step(number % 6)
        }
        _ => (8 + 10 * (number - 232)) * 0x01_0101,
    };
    [packed >> 16, packed >> 8 & 0xff, packed & 0xff]
}

/// Returns a colour as a pixel of this screen.
fn pixel(screen: &Screen, colour: u8) -> u32 {
    let places = [screen.red, screen.green, screen.blue];
    let mut pixel = 0;
    for (value, Colour { shift, size }) in mixture(colour).into_iter().zip(places) {
        let highest = 2_f64.powi(i32::from(size)) - 1.0;
        pixel |= ((value as f64 * highest / 255.0).round() as u64) << shift;
    }
    u32::try_from(pixel).unwrap()
}

/// Returns the rows of an ASCII character, taken directly from the file of the font. Its first
/// shapes have the order of ASCII.
fn ascii_shape(size: FontSize, character: char) -> Vec<u16> {
    let (file, start) = match size {
        FontSize::Small => (FONT_8X16, 4),
        FontSize::Middle => (FONT_12X24, 32),
        FontSize::Large => (FONT_16X32, 32),
    };
    let row_size = size.width().div_ceil(8) as usize;
    let shape_size = row_size * size.height() as usize;
    let shape = &file[start + character as usize * shape_size..][..shape_size];
    let row = |row: &[u8]| u16::from(row[0]) << 8 | row.get(1).map_or(0, |byte| u16::from(*byte));
    shape.chunks(row_size).map(row).collect()
}

/// Returns the same with a line below it, if there should be one.
fn drawn_shape(size: FontSize, character: char, underlined: bool) -> Vec<u16> {
    let mut shape = ascii_shape(size, character);
    if underlined {
        let line = size.height() as usize / 16;
        let height = shape.len();
        shape[height - 2 * line..height - line].fill(u16::MAX << (16 - size.width()));
    }
    shape
}

/// What somebody sees in a cell. A character whose colour is also behind it is a space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen {
    /// The character.
    character: char,
    /// Whether there is a line below it.
    underlined: bool,
    /// The pixel of the character, if there is anything but the colour behind.
    colour: Option<u32>,
    /// The pixel of the colour behind it.
    behind: u32,
}

/// The memory of a screen.
#[derive(Debug)]
struct Memory {
    /// Its bytes, from the start of its first Page on.
    bytes: Vec<u8>,
    /// How often the server has written since [`Paper::take_writes`].
    writes: usize,
    /// Whether everything has been sent since the last write.
    is_finished: bool,
}

/// A screen that a test can look at.
#[derive(Clone)]
struct Paper {
    /// What it looks like.
    screen: Screen,
    /// The size of the characters.
    size: FontSize,
    /// Whether text is light or dark.
    colours: Colours,
    /// The shapes of all visible characters in ASCII, also with a line below.
    shapes: Rc<HashMap<Vec<u16>, (char, bool)>>,
    /// Its memory, which the server uses too.
    memory: Rc<RefCell<Memory>>,
}

impl Pixels for Paper {
    fn write(&mut self, place: u64, bytes: &[u8]) {
        let mut memory = self.memory.borrow_mut();
        let place = usize::try_from(place).unwrap();
        memory.bytes[place..place + bytes.len()].copy_from_slice(bytes);
        memory.writes += 1;
        memory.is_finished = false;
    }

    fn finish(&mut self) {
        self.memory.borrow_mut().is_finished = true;
    }
}

impl Paper {
    /// Makes a screen for this layout.
    fn new(screen: Screen, layout: &Layout) -> Self {
        let size = layout.font();
        let mut shapes = HashMap::new();
        for character in ' '..='~' {
            for underlined in [false, true] {
                let shape = drawn_shape(size, character, underlined);
                assert_eq!(shape[0] >> 15, 0, "{character}");
                let first = *shapes.entry(shape).or_insert((character, underlined));
                // Only `_` can look like a line below a space.
                assert!(first == (character, underlined) || character == '_');
            }
        }
        let bytes = usize::try_from(layout.range().pages() * 4096).unwrap();
        let memory = Memory {
            bytes: vec![UNTOUCHED; bytes],
            writes: 0,
            is_finished: false,
        };
        Self {
            screen,
            size,
            colours: Colours::Dark,
            shapes: Rc::new(shapes),
            memory: Rc::new(RefCell::new(memory)),
        }
    }

    /// Returns what a cell of ASCII should look like, as the page says.
    fn expected(&self, cell: Cell) -> Seen {
        let bright = if cell.bold && cell.colour < 8 { 8 } else { 0 };
        let (mut colour, mut behind) = (cell.colour + bright, cell.behind);
        if cell.exchanged {
            (colour, behind) = (behind, colour);
        }
        if self.colours == Colours::Light {
            let places = [(0, 7), (7, 0), (8, 15), (15, 8)];
            for colour in [&mut colour, &mut behind] {
                let place = places.iter().find(|(from, _)| from == colour);
                *colour = place.map_or(*colour, |(_, to)| *to);
            }
        }
        let [colour, behind] = [colour, behind].map(|colour| pixel(&self.screen, colour));
        let shape = drawn_shape(self.size, cell.character, cell.underlined);
        let (character, underlined) = self.shapes[&shape];
        let is_blank = (character, underlined) == (' ', false) || colour == behind;
        Seen {
            character: if is_blank { ' ' } else { character },
            underlined: underlined && !is_blank,
            colour: (!is_blank).then_some(colour),
            behind,
        }
    }

    /// Returns a pixel.
    fn pixel(&self, x: u32, y: u32) -> u32 {
        let memory = self.memory.borrow();
        assert!(
            memory.is_finished,
            "the processor still keeps something back"
        );
        let size = self.screen.bits_per_pixel / 8;
        let start = self.screen.address % 4096;
        let place = start as usize + (y * self.screen.row_size + x * size) as usize;
        let mut bytes = [0; 4];
        bytes[..size as usize].copy_from_slice(&memory.bytes[place..place + size as usize]);
        u32::from_le_bytes(bytes)
    }

    /// Returns the pixels of a cell row by row, with 1 for each that differs from the first one,
    /// and the two pixels that there are.
    fn shape(&self, row: u32, column: u32) -> (Vec<u16>, Option<u32>, u32) {
        let (left, top) = (column * self.size.width(), row * self.size.height());
        let behind = self.pixel(left, top);
        let mut colour = None;
        let mut rows = Vec::new();
        for y in top..top + self.size.height() {
            let mut bits = 0;
            for x in 0..self.size.width() {
                let pixel = self.pixel(left + x, y);
                if pixel != behind {
                    assert_eq!(*colour.get_or_insert(pixel), pixel, "a third colour");
                    bits |= 1 << 15 >> x;
                }
            }
            rows.push(bits);
        }
        (rows, colour, behind)
    }

    /// Reads a cell back from the pixels.
    fn cell(&self, row: u32, column: u32) -> Seen {
        let (shape, colour, behind) = self.shape(row, column);
        let Some(&(character, underlined)) = self.shapes.get(&shape) else {
            panic!("no character looks like this: {shape:x?}");
        };
        Seen {
            character,
            underlined,
            colour,
            behind,
        }
    }

    /// Returns the characters of a row, without spaces at the end.
    fn text(&self, row: u32) -> String {
        let columns = self.screen.width / self.size.width();
        let row = (0..columns).map(|column| self.cell(row, column).character);
        row.collect::<String>().trim_end().to_owned()
    }

    /// Returns how many cells the server has drawn since the last time.
    fn take_drawn(&self) -> usize {
        let writes = std::mem::take(&mut self.memory.borrow_mut().writes);
        let height = self.size.height() as usize;
        assert_eq!(writes % height, 0, "each row of a cell is one write");
        writes / height
    }

    /// Makes sure that nothing outside of the pixels has changed, and that what is left at the
    /// right and at the bottom is black.
    fn check_borders(&self) {
        let Screen { width, height, .. } = self.screen;
        let cells = [width, height];
        let size = [self.size.width(), self.size.height()];
        let used = [0, 1].map(|index| cells[index] / size[index] * size[index]);
        for y in 0..height {
            let start = if y < used[1] { used[0] } else { 0 };
            for x in start..width {
                assert_eq!(self.pixel(x, y), 0, "{x} {y}");
            }
        }
        let memory = self.memory.borrow();
        let start = (self.screen.address % 4096) as usize;
        let visible = (width * self.screen.bits_per_pixel / 8) as usize;
        let row_size = self.screen.row_size as usize;
        for (place, byte) in memory.bytes.iter().enumerate() {
            let is_pixel = place.checked_sub(start).is_some_and(|place| {
                place % row_size < visible && place / row_size < height as usize
            });
            assert!(is_pixel || *byte == UNTOUCHED, "{place}");
        }
    }
}

/// A keyboard that has a list of keys.
#[derive(Clone, Debug, Default)]
struct Keys(Rc<RefCell<VecDeque<Key>>>);

impl Keyboard for Keys {
    fn next_key(&mut self) -> Option<Key> {
        self.0.borrow_mut().pop_front()
    }
}

impl Keys {
    /// Returns the list.
    fn list(&self) -> RefMut<'_, VecDeque<Key>> {
        self.0.borrow_mut()
    }
}

/// The server, with everything around it.
struct Tested<'a, C> {
    /// The root program.
    root: &'a StandIn<RootStandIn>,
    /// The server.
    server: StandIn<ScreenServer<Paper, Keys, C>>,
    /// The screen.
    paper: Paper,
    /// The keyboard.
    keys: Keys,
}

/// Returns empty slots of the server.
fn slots() -> [SlotName; CLIENTS] {
    let mut slots = (20..).map(SlotName::own);
    [(); CLIENTS].map(|()| slots.next().unwrap())
}

/// Starts the server with this screen.
fn start(root: &StandIn<RootStandIn>, screen: Screen) -> Tested<'_, impl RootCalls + '_> {
    start_with(root, screen, Colours::default())
}

/// Does the same with a choice of colours.
fn start_with(
    root: &StandIn<RootStandIn>,
    screen: Screen,
    colours: Colours,
) -> Tested<'_, impl RootCalls + '_> {
    let layout = Layout::new(screen, None).unwrap();
    let mut paper = Paper::new(screen, &layout);
    paper.colours = colours;
    let keys = Keys::default();
    let calls = Root::with_calls(root.client(SERVER));
    let clients = Clients::new(calls, root.notification()).unwrap();
    let font = Font::new(layout.font()).unwrap();
    let server = ScreenServer::new(
        clients,
        slots(),
        layout,
        font,
        colours,
        paper.clone(),
        keys.clone(),
    );
    let server = StandIn::new(server.unwrap());
    paper.memory.borrow_mut().writes = 0;
    Tested {
        root,
        server,
        paper,
        keys,
    }
}

const fn refused<A>(error: Error) -> Result<A, Failure> {
    Err(Failure::Error(error))
}

fn program(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

/// A key with a character.
fn character(character: char) -> Key {
    Key::new(KeyCode::Character(character))
}

/// The same with Alt.
fn alt(key: char) -> Key {
    Key {
        alt: true,
        ..character(key)
    }
}

/// Turns text into cells with the usual look.
fn cells(text: &str) -> Vec<Cell> {
    text.chars().map(Cell::new).collect()
}

impl<C: RootCalls> Tested<'_, C> {
    /// Sends a request.
    fn ask(&self, client: u64, request: Request) -> Result<Answer, Failure> {
        self.server.client(client).ask(request)
    }

    /// Asks for a terminal for a program, as this caller.
    fn give_as(&self, caller: u64, terminal: u64, number: u64) -> Result<Answer, Failure> {
        let request = Request::Give {
            terminal: TerminalNumber::new(terminal).unwrap(),
            program: program(number),
        };
        self.ask(caller, request)
    }

    /// Gives a terminal to a program.
    fn give(&self, terminal: u64, program: u64) {
        assert_eq!(self.give_as(INIT, terminal, program), Ok(Answer::Give));
    }

    /// Opens the buffer of a client.
    fn buffer(&self, client: u64) -> Result<Mapping, Failure> {
        let connection = Connection::with_calls(self.server.client(client), LAST_SLOT, None);
        connection.open_buffer(&Root::with_calls(self.root.client(client)), NUMBER)
    }

    /// Gives a terminal to a new client, and returns its buffer.
    fn client(&self, terminal: u64, client: u64) -> Mapping {
        self.give(terminal, client);
        self.buffer(client).unwrap()
    }

    /// Puts cells into the buffer and draws them.
    fn draw(
        &self,
        client: u64,
        buffer: &Mapping,
        [row, column]: [u64; 2],
        cells: &[Cell],
    ) -> Result<Answer, Failure> {
        let bytes: Vec<_> = cells.iter().flat_map(|cell| cell.to_bytes()).collect();
        assert_eq!(buffer.write(0, &bytes), Ok(()));
        let count = cells.len() as u64;
        self.ask(client, Request::Draw { row, column, count })
    }

    /// Places the cursor.
    fn cursor(&self, client: u64, row: u64, column: u64, is_visible: bool) {
        let request = Request::Cursor {
            row,
            column,
            is_visible,
        };
        assert_eq!(self.ask(client, request), Ok(Answer::Cursor));
    }

    /// Lets the server hear of signals of a client.
    fn listen(&self, client: u64) -> Result<SlotName, Failure> {
        let notification = self.server.notification();
        self.ask(client, Request::Listen { notification })?;
        Ok(notification)
    }

    /// Somebody presses keys.
    fn press(&self, keys: impl IntoIterator<Item = Key>) {
        self.keys.list().extend(keys);
        self.server.signal(1);
    }

    /// Asks for keys until there is none.
    fn next_keys(&self, client: u64) -> Vec<Key> {
        std::iter::from_fn(|| match self.ask(client, Request::NextKey) {
            Ok(Answer::NextKey { key }) => key,
            other => panic!("a wrong answer: {other:?}"),
        })
        .collect()
    }

    /// Ends a program, and lets the server hear of it.
    fn end(&self, client: u64) {
        self.server.client(client).end();
        self.root.end(client);
        self.server.signal(1);
    }

    /// Returns the programs that the server watches.
    fn watched(&self) -> Vec<u64> {
        let watched = self.root.server().watched(program(SERVER));
        watched.into_iter().map(ProgramNumber::get).collect()
    }
}
