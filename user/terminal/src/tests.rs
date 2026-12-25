//! How the parts work together, with a server on paper. `tests/` has the tests for the page.

use std::string::String;
use std::vec::Vec;

use protocol::screen::Cell;
use runtime::links::{Link, Links};
use runtime::root::Mapping;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Network, Node, StandIn};

use super::*;

/// The number of the server as a program.
const SERVER: u64 = 7;
/// The controller.
const SHELL: u64 = 20;
/// Two programs that it starts.
const CAT: u64 = 31;
/// The second one.
const EDITOR: u64 = 32;

/// A screen with 20 columns and 4 rows.
#[derive(Debug, Default)]
struct Paper {
    /// Each `draw`, with its place.
    draws: Vec<(u64, u64, String)>,
    /// The cursor.
    cursor: (u64, u64, bool),
    /// Keys that the terminal can fetch.
    keys: VecDeque<Key>,
}

impl Display for Paper {
    fn size(&self) -> Size {
        Size {
            columns: 20,
            rows: 4,
        }
    }

    fn draw(&mut self, row: u64, column: u64, cells: &[Cell]) {
        let text = cells.iter().map(|cell| cell.character).collect();
        self.draws.push((row, column, text));
    }

    fn cursor(&mut self, row: u64, column: u64, is_visible: bool) {
        self.cursor = (row, column, is_visible);
    }

    fn next_key(&mut self) -> Option<Key> {
        self.keys.pop_front()
    }
}

/// The server on paper.
type Terminal<'a> = StandIn<TerminalServer<Paper, runtime::stand_in::Client<'a, RootStandIn>>, 9>;

/// Starts it. The shell controls it and has let two programs in.
fn start(root: &StandIn<RootStandIn>) -> Terminal<'_> {
    let calls = Root::with_calls(root.client(SERVER));
    let server = TerminalServer::new(calls, root.notification(), Paper::default());
    let server = StandIn::with_replies(server.unwrap());
    let program = |number| ProgramNumber::new(number).unwrap();
    let control = terminal::Request::Control {
        program: program(SHELL),
    };
    server.client(1).ask(control).unwrap();
    for other in [CAT, EDITOR] {
        root.server().set_creator(program(other), program(SHELL));
        for stream in [INPUT, OUTPUT] {
            let request = streams::Request::Admit {
                stream,
                program: program(other),
            };
            server.client(SHELL).ask(request).unwrap();
        }
    }
    server
}

/// Types text. `^` stands for Ctrl with the next character.
fn type_text(server: &Terminal<'_>, text: &str) {
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        let is_ctrl = character == '^';
        let character = if is_ctrl {
            characters.next().unwrap()
        } else {
            character
        };
        server.server().display.keys.push_back(Key {
            ctrl: is_ctrl,
            ..Key::new(KeyCode::Character(character))
        });
    }
    server.signal(1);
}

/// Returns what has been drawn since the last time.
fn draws(server: &Terminal<'_>) -> Vec<(u64, u64, String)> {
    core::mem::take(&mut server.server().display.draws)
}

/// Returns the way of a program to the server, with its buffer.
fn connect<'n, 'a>(links: &'n Links<Node<'n, 'a>>) -> (&'n Link<Node<'n, 'a>>, &'n Mapping) {
    let link = links.get(service()).unwrap();
    (link, link.buffer(terminal::NUMBER).unwrap())
}

/// Returns the name of the service.
fn service() -> protocol::Name {
    protocol::Name::new("terminal/1").unwrap()
}

/// Lets programs find the server.
fn join<'a>(root: &'a StandIn<RootStandIn>, server: &'a Terminal<'a>) -> Network<'a> {
    let network = Network::new(root);
    network.add(SERVER, service(), server).unwrap();
    network
}

/// Prints.
fn print(link: &Link<Node<'_, '_>>, buffer: &Mapping, bytes: &[u8]) {
    buffer.write(0, bytes).unwrap();
    let count = u64::try_from(bytes.len()).unwrap();
    let request = streams::Request::Write {
        stream: OUTPUT,
        count,
    };
    assert_eq!(link.ask(&request), Ok(streams::Answer::Write { count }));
}

#[test]
fn a_line_goes_to_the_next_one_if_the_first_has_ended() {
    let root = StandIn::root();
    let server = start(&root);
    let network = join(&root, &server);
    let (cat, editor) = (
        Links::new(network.root(CAT)),
        Links::new(network.root(EDITOR)),
    );
    let (_, (_, buffer)) = (connect(&cat), connect(&editor));
    let read = streams::Request::Read {
        stream: INPUT,
        most: 100,
    };
    let first = server.client(CAT).begin(read);
    let second = server.client(EDITOR).begin(read);
    // The server has not heard of the end.
    server.client(CAT).end();
    type_text(&server, "hallo\u{8}\u{8}\u{8}llo\n");
    assert_eq!(first.result(), None);
    assert_eq!(
        second.result(),
        Some(Ok(streams::Answer::Read { count: 6 }))
    );
    let mut bytes = [0; 6];
    buffer.read(0, &mut bytes).unwrap();
    assert_eq!(&bytes, b"hallo\n");
    assert_eq!(draws(&server), [(0, 0, "hallo".into())]);
    assert_eq!(server.server().display.cursor, (1, 0, true));
}

#[test]
fn half_a_character_belongs_to_one_program() {
    let root = StandIn::root();
    let server = start(&root);
    let network = join(&root, &server);
    let (cat, editor) = (
        Links::new(network.root(CAT)),
        Links::new(network.root(EDITOR)),
    );
    let ((cat, cat_buffer), (editor, editor_buffer)) = (connect(&cat), connect(&editor));
    print(cat, cat_buffer, b"\xc3");
    // Typed text does not disturb it.
    type_text(&server, "x");
    print(cat, cat_buffer, b"\xa9a\xe2\x82");
    print(editor, editor_buffer, b"\xacb");
    // An escape code can be finished by somebody else, but not after the program has ended.
    print(editor, editor_buffer, b"\x1b[");
    print(cat, cat_buffer, b"Kc\x1b[3");
    network.end(CAT);
    print(editor, editor_buffer, b"1md");
    let text: String = draws(&server)
        .into_iter()
        .map(|(_, _, text)| text)
        .collect();
    assert_eq!(text, "xéa\u{fffd}\u{fffd}bc1md");
}

#[test]
fn an_editor_that_ends_leaves_a_tidy_terminal() {
    let root = StandIn::root();
    let server = start(&root);
    let network = join(&root, &server);
    let editor = Links::new(network.root(EDITOR));
    let (editor, buffer) = connect(&editor);
    print(editor, buffer, b"$ \x1b[?1049h\x1b[?25l\x1b[31;1mtext");
    let set_keys = terminal::Request::SetKeys { way: Way::Keys };
    assert_eq!(editor.ask(&set_keys), Ok(terminal::Answer::SetKeys));
    let heard = server.notification();
    let listen = terminal::Request::Listen {
        notification: heard,
    };
    server.client(SHELL).ask(listen).unwrap();
    type_text(&server, "a^cb");
    draws(&server);

    network.end(EDITOR);
    // The keys count as typed now. The last cell had a character of the editor.
    assert_eq!(draws(&server), [(0, 0, "$ ^Cb ".into())]);
    assert_eq!(server.server().display.cursor, (0, 5, true));
    assert_eq!(server.signals(heard), 2);
    let stop = server.client(SHELL).ask(terminal::Request::NextStop);
    let stop_of = |stop| Ok(terminal::Answer::NextStop { stop });
    assert_eq!(stop, stop_of(Some(Stop::CtrlC)));
}

#[test]
fn a_new_controller_takes_everything_from_the_old_one() {
    let root = StandIn::root();
    let server = start(&root);
    let shell = server.client(SHELL);
    shell.ask(terminal::Request::Buffer).unwrap();
    let read = shell.begin(streams::Request::Read {
        stream: INPUT,
        most: 1,
    });
    let program = ProgramNumber::new(40).unwrap();
    let control = terminal::Request::Control { program };
    server.client(1).ask(control).unwrap();
    assert_eq!(read.result(), Some(Err(Error::NotFound.into())));
    let size = terminal::Request::Size;
    assert_eq!(shell.ask(size), Err(Error::NotAllowed.into()));
    assert!(server.client(40).ask(size).is_ok());
}

#[test]
fn a_draw_joins_what_is_close() {
    let root = StandIn::root();
    let server = start(&root);
    let network = join(&root, &server);
    let cat = Links::new(network.root(CAT));
    let (cat, buffer) = connect(&cat);
    print(cat, buffer, b"a\x1b[1;4Hb\x1b[4;20Hc");
    let expected = [(0, 0, "a  b".into()), (3, 19, "c".into())];
    assert_eq!(draws(&server), expected);
    // Nothing has changed.
    print(cat, buffer, b"\ra\x1b[2;2H\x07");
    print(cat, buffer, b"\x1b[1;1Ha");
    assert_eq!(draws(&server).len(), 1);
}
