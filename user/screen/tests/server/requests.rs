//! The errors of the requests, their order, and clients that end.

use protocol::screen::{BUFFER_PAGES, MAX_CELLS, VERSION};
use protocol::{Argument, Message};

use super::*;

/// The errors that a wrong argument causes.
const UNUSED: Error = Error::InvalidArgument(Argument::Unused);
const WORD_1: Error = Error::InvalidArgument(Argument::Word1);
const WORD_2: Error = Error::InvalidArgument(Argument::Word2);
const WORD_3: Error = Error::InvalidArgument(Argument::Word3);
const CAPABILITY: Error = Error::InvalidArgument(Argument::Capability);

const fn draw(row: u64, column: u64, count: u64) -> Request {
    Request::Draw { row, column, count }
}

const fn cursor(row: u64, column: u64) -> Request {
    Request::Cursor {
        row,
        column,
        is_visible: true,
    }
}

/// Sends a request that no correct client sends.
fn message(
    tested: &Tested<'_, impl RootCalls>,
    client: u64,
    operation: u16,
    words: [u64; 4],
) -> Message {
    let message = Message::request(NUMBER, operation, words);
    tested.server.message(client, message).unwrap()
}

#[test]
fn it_describes_itself_to_everybody() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    let version = VERSION;
    let answer = tested.ask(12, Request::Describe);
    assert_eq!(answer, Ok(Answer::Describe { version }));
    assert_eq!(tested.watched(), []);
}

#[test]
fn it_refuses_what_it_does_not_know() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    for operation in [2, 15, 22, u16::MAX] {
        let answer = message(&tested, 12, operation, [1; 4]);
        assert_eq!(answer, Error::UnknownOperation.encode());
    }
}

/// This counts before the question who asks.
#[test]
fn words_that_are_not_used_must_be_zero() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    let _buffer = tested.client(1, 14);
    // How many words each operation uses. Those are wrong here too.
    for (operation, used) in [
        (0, 0),
        (1, 0),
        (16, 2),
        (17, 0),
        (18, 3),
        (19, 3),
        (20, 0),
        (21, 0),
    ] {
        for word in used..4 {
            let mut words = [0; 4];
            words[..used].fill(u64::MAX);
            words[word] = 1;
            for client in [12, 14] {
                let answer = message(&tested, client, operation, words);
                assert_eq!(answer, UNUSED.encode(), "{operation} {word}");
            }
        }
    }
}

#[test]
fn nobody_else_can_use_it() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    tested.give(1, 14);
    // `init` has no terminal either.
    for client in [INIT, 15] {
        let requests = [
            Request::Buffer,
            Request::Size,
            draw(0, 0, 1),
            cursor(0, 0),
            Request::NextKey,
        ];
        for request in requests {
            let answer = tested.ask(client, request);
            assert_eq!(answer, refused(Error::NotAllowed), "{request:?}");
        }
        assert_eq!(tested.listen(client), refused(Error::NotAllowed));
    }
    // It keeps nothing for them.
    assert_eq!(tested.watched(), []);
}

#[test]
fn only_init_gives_terminals() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    tested.give(1, 14);
    for caller in [14, 15] {
        // This counts before the question whether the program has another one.
        for terminal in [1, 2] {
            let answer = tested.give_as(caller, terminal, 14);
            assert_eq!(answer, refused(Error::NotAllowed));
        }
    }
    // Wrong words count before the question who asks, the first one first.
    let last = (1 << 48) - 1;
    for (words, error) in [
        ([0, 0, 0, 0], WORD_1),
        ([5, 14, 0, 0], WORD_1),
        ([u64::MAX, 14, 0, 0], WORD_1),
        ([1, 0, 0, 0], WORD_2),
        ([4, last + 1, 0, 0], WORD_2),
        ([4, last, 0, 0], Error::NotAllowed),
    ] {
        assert_eq!(message(&tested, 14, 16, words), error.encode(), "{words:?}");
    }
    tested.give(4, last);
}

#[test]
fn a_program_has_one_terminal() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    tested.give(1, 14);
    let again = tested.give_as(INIT, 2, 14);
    assert_eq!(again, refused(Error::AlreadyExists));
    tested.give(1, 14);
    // It has lost terminal 1, so it can get another one.
    tested.give(1, 15);
    assert_eq!(tested.ask(14, Request::NextKey), refused(Error::NotAllowed));
    tested.give(2, 14);
    assert_eq!(tested.next_keys(14), []);
}

/// The errors of `draw`, each one together with all that come after it.
#[test]
fn the_errors_of_draw_have_an_order() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    tested.give(1, 14);
    // Without a buffer, nothing else counts.
    assert_eq!(tested.ask(14, draw(9, 99, 0)), refused(Error::NotAllowed));
    let buffer = tested.buffer(14).unwrap();
    assert_eq!(buffer.write(0, &[0xff; 16]), Ok(()));
    let count = MAX_CELLS + 1;
    for (request, error) in [
        (draw(4, 10, 0), WORD_1),
        (draw(u64::MAX, 10, count), WORD_1),
        (draw(3, 10, 0), WORD_2),
        (draw(3, u64::MAX, u64::MAX), WORD_2),
        (draw(3, 9, 0), WORD_3),
        (draw(3, 9, 2), WORD_3),
        (draw(0, 0, 41), WORD_3),
        (draw(0, 0, count), WORD_3),
        (draw(0, 0, u64::MAX), WORD_3),
        (draw(0, 0, 1 << 61), WORD_3),
        // The cells themselves are wrong.
        (draw(3, 9, 1), WORD_3),
        (draw(0, 0, 40), WORD_3),
    ] {
        assert_eq!(tested.ask(14, request), refused(error), "{request:?}");
    }
    // Without a terminal, all of this counts first.
    tested.give(1, 15);
    assert_eq!(tested.ask(14, draw(4, 0, 1)), refused(WORD_1));
    assert_eq!(tested.ask(14, draw(0, 0, 1)), refused(WORD_3));
    assert_eq!(buffer.write(0, &Cell::new('a').to_bytes()), Ok(()));
    assert_eq!(tested.ask(14, draw(0, 0, 1)), refused(Error::NotAllowed));
    assert_eq!(tested.paper.text(0), "");
}

/// More than 8,192 cells are too many, also if they would fit into the grid.
#[test]
fn a_request_has_at_most_8192_cells() {
    let root = StandIn::root();
    // 200 × 50 = 10,000 characters.
    let screen = Screen {
        width: 1_608,
        height: 800,
        row_size: 6_432,
        ..EXAMPLE
    };
    let layout = Layout::new(screen, Some(FontSize::Small)).unwrap();
    assert_eq!((layout.size().columns, layout.size().rows), (201, 50));
    let paper = Paper::new(screen, &layout);
    let calls = Root::with_calls(root.client(SERVER));
    let clients = Clients::new(calls, root.notification()).unwrap();
    let font = Font::new(FontSize::Small).unwrap();
    let keys = Keys::default();
    let server = ScreenServer::new(
        clients,
        slots(),
        layout,
        font,
        Colours::Dark,
        paper.clone(),
        keys.clone(),
    );
    let tested = Tested {
        root: &root,
        server: StandIn::new(server.unwrap()),
        paper,
        keys,
    };
    let buffer = tested.client(1, 14);
    let all = cells(&"x".repeat(MAX_CELLS as usize));
    assert_eq!(tested.draw(14, &buffer, [0, 0], &all), Ok(Answer::Draw));
    // 8,192 = 40 × 201 + 152.
    assert_eq!(tested.paper.text(40), "x".repeat(152));
    assert_eq!(tested.ask(14, draw(0, 0, MAX_CELLS + 1)), refused(WORD_3));
}

/// One wrong cell, and nothing changes.
#[test]
fn every_cell_must_be_right() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    let buffer = tested.client(1, 14);
    let right = Cell::new('a').to_bytes();
    let wrong = |place: usize, value| {
        let mut bytes = right;
        bytes[place] = value;
        bytes
    };
    let surrogate = [0x00, 0xd8, 0, 0, 7, 0, 0, 0];
    let too_large = [0x00, 0x00, 0x11, 0, 7, 0, 0, 0];
    let mut all = vec![surrogate, too_large, wrong(3, 1), wrong(7, 1)];
    all.extend((3..8).map(|bit| wrong(6, 1 << bit)));
    for bytes in all {
        let cells = [right, right, bytes].concat();
        assert_eq!(buffer.write(0, &cells), Ok(()));
        assert_eq!(tested.ask(14, draw(0, 0, 3)), refused(WORD_3), "{bytes:x?}");
        assert_eq!(tested.paper.text(0), "");
        // The wrong one is not among the first two.
        assert_eq!(tested.ask(14, draw(1, 0, 2)), Ok(Answer::Draw));
    }
}

#[test]
fn the_errors_of_cursor_have_an_order() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    let _buffer = tested.client(1, 14);
    for client in [14, 15] {
        let answer = message(&tested, client, 19, [4, 10, 2, 0]);
        assert_eq!(answer, WORD_3.encode());
        assert_eq!(tested.ask(client, cursor(4, 10)), refused(WORD_1));
        assert_eq!(tested.ask(client, cursor(3, 10)), refused(WORD_2));
    }
    // A hidden one must be right too.
    let hidden = Request::Cursor {
        row: 4,
        column: 0,
        is_visible: false,
    };
    assert_eq!(tested.ask(14, hidden), refused(WORD_1));
    assert_eq!(tested.ask(14, cursor(3, 9)), Ok(Answer::Cursor));
    assert_eq!(tested.ask(15, cursor(3, 9)), refused(Error::NotAllowed));
}

#[test]
fn a_program_has_one_buffer() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    let buffer = tested.client(1, 14);
    assert_eq!(buffer.pages(), BUFFER_PAGES);
    let mut bytes = [1; 64];
    assert_eq!(buffer.read(0, &mut bytes), Ok(()));
    assert_eq!(bytes, [0; 64]);
    let number = || match tested.ask(14, Request::Buffer) {
        Ok(Answer::Buffer(buffer)) => buffer.number,
        other => panic!("a wrong answer: {other:?}"),
    };
    let first = number();
    assert_eq!(number(), first);
    // It loses its terminal, gets another one, and can still use the buffer.
    tested.give(1, 15);
    assert_eq!(tested.ask(14, Request::Buffer), refused(Error::NotAllowed));
    tested.give(2, 14);
    assert_eq!(number(), first);
    assert_eq!(
        tested.draw(14, &buffer, [0, 0], &cells("a")),
        Ok(Answer::Draw)
    );
}

#[test]
fn it_says_when_there_is_no_memory_for_a_buffer() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    tested.give(1, 14);
    // `watch` works, and `map` does not.
    root.server().refuse_after(1, Error::OutOfMemory);
    let answer = tested.ask(14, Request::Buffer);
    assert_eq!(answer, refused(Error::LimitReached));
    assert!(tested.buffer(14).is_ok());
}

#[test]
fn it_forgets_a_program_that_has_ended() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    let used = || Root::with_calls(root.client(SERVER)).usage().unwrap().used;
    let before = used();
    let _buffer = tested.client(1, 14);
    let notification = tested.listen(14).unwrap();
    assert_eq!(used(), before + BUFFER_PAGES);
    assert_eq!(tested.server.held(notification), 1);
    tested.end(14);
    assert_eq!(used(), before);
    assert_eq!(tested.server.held(notification), 0);
    assert_eq!(tested.watched(), []);
    // A request that arrives late changes nothing.
    assert_eq!(tested.ask(14, cursor(0, 0)), refused(Error::NotAllowed));
    // The keys get lost, and the next program can use the terminal.
    tested.press([character('a')]);
    let _buffer = tested.client(1, 15);
    assert_eq!(tested.next_keys(15), []);
}

/// `init` gives the terminal away before the server hears of the end.
#[test]
fn an_old_program_takes_nothing_from_the_new_one() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    let _buffer = tested.client(1, 14);
    root.end(14);
    let buffer = tested.client(1, 15);
    assert_eq!(
        tested.draw(15, &buffer, [0, 0], &cells("new")),
        Ok(Answer::Draw)
    );
    tested.press([character('a')]);
    assert_eq!(tested.watched(), [15]);
    assert_eq!(tested.paper.text(0), "new");
    assert_eq!(tested.next_keys(15), [character('a')]);
}

/// The number is that of a program that has ended, or that has never been there.
#[test]
fn it_keeps_nothing_for_a_program_that_does_not_run() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    root.end(14);
    tested.give(1, 14);
    assert_eq!(tested.ask(14, Request::Buffer), refused(Error::Gone));
    assert_eq!(tested.listen(14), refused(Error::Gone));
    assert_eq!(tested.watched(), []);
}

/// There is room for the four programs with a terminal, and for four that have lost theirs.
#[test]
fn it_has_room_for_eight_clients() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    for client in 20..28 {
        let terminal = client % 4 + 1;
        let _buffer = tested.client(terminal, client);
        tested.listen(client).unwrap();
    }
    tested.give(1, 28);
    assert_eq!(
        tested.ask(28, Request::Buffer),
        refused(Error::LimitReached)
    );
    assert_eq!(tested.listen(28), refused(Error::LimitReached));
    // What needs no room still works.
    assert_eq!(tested.next_keys(28), []);
    tested.end(20);
    assert!(tested.buffer(28).is_ok());
    assert!(tested.listen(28).is_ok());
}

#[test]
fn listen_needs_a_notification() {
    let root = StandIn::root();
    let tested = start(&root, TINY);
    tested.give(1, 14);
    let first = tested.listen(14).unwrap();
    for client in [14, 15] {
        // This counts before the question who asks.
        let answer = message(&tested, client, 20, [0; 4]);
        assert_eq!(answer, CAPABILITY.encode());
        let notification = tested.server.capability();
        let answer = tested.ask(client, Request::Listen { notification });
        assert_eq!(answer, refused(CAPABILITY));
        assert_eq!(tested.server.held(notification), 0);
    }
    // The older one stays.
    tested.press([character('a')]);
    assert_eq!(tested.server.signals(first), 2);
}
