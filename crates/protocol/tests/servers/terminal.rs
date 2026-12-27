//! `docs/spec/terminal.md` and `docs/spec/screen.md`.

use protocol::keyboard::{Key, KeyCode};
use protocol::screen::{self, Cell};
use protocol::terminal::{self, Answer, Mode, Request, Size, Stop, TerminalNumber, VERSION, Way};
use protocol::{Argument, Message, TypedRequest};

use crate::{
    BUFFER, SLOT, check, check_malformed, check_needs_capability, check_unknown, message, program,
    wrong,
};

/// `x` alone.
const KEY: Key = Key::new(KeyCode::Character('x'));
const SIZE: Size = Size {
    columns: 106,
    rows: 33,
};

#[test]
fn terminal_requests_and_answers_are_those_of_the_page() {
    let version = VERSION;
    let describe = Answer::Describe { version };
    check(
        Request::Describe,
        message(0x7_0000, [0; 4]),
        0,
        describe,
        [7, 2, 0, 0],
        2,
    );
    check(
        Request::Buffer,
        message(0x7_0001, [0; 4]),
        0,
        Answer::Buffer(BUFFER),
        [9, 16, 0, 0],
        2,
    );
    let control = Request::Control {
        program: program(20),
    };
    check(
        control,
        message(0x7_0010, [20, 0, 0, 0]),
        1,
        Answer::Control,
        [0; 4],
        0,
    );
    let listen = Request::Listen { notification: SLOT };
    let sent = Message {
        capability: Some(SLOT),
        ..message(0x7_0011, [0; 4])
    };
    check(listen, sent, 0, Answer::Listen, [0; 4], 0);
    for (way, number) in [(Way::Lines, 0), (Way::Keys, 1)] {
        let sent = message(0x7_0012, [number, 0, 0, 0]);
        check(
            Request::SetKeys { way },
            sent,
            1,
            Answer::SetKeys,
            [0; 4],
            0,
        );
    }
    for (key, number) in [(None, 0), (Some(KEY), 0x78)] {
        let sent = message(0x7_0013, [0; 4]);
        check(
            Request::NextKey,
            sent,
            0,
            Answer::NextKey { key },
            [number, 0, 0, 0],
            1,
        );
    }
    for (stop, number) in [
        (None, 0),
        (Some(Stop::CtrlC), 1),
        (Some(Stop::CtrlBackslash), 2),
    ] {
        let sent = message(0x7_0014, [0; 4]);
        check(
            Request::NextStop,
            sent,
            0,
            Answer::NextStop { stop },
            [number, 0, 0, 0],
            1,
        );
    }
    let sent = message(0x7_0015, [0; 4]);
    check(
        Request::Size,
        sent,
        0,
        Answer::Size(SIZE),
        [106, 33, 0, 0],
        2,
    );
}

#[test]
fn terminal_requests_for_unix_programs_are_those_of_the_page() {
    for sum in 0..16 {
        let mode = Mode {
            by_lines: sum & 1 != 0,
            shows: sum & 2 != 0,
            stops: sum & 4 != 0,
            enter_is_10: sum & 8 != 0,
        };
        // Every number is allowed: the terminal only keeps it.
        for number in [0, 7, u64::MAX] {
            let set = Request::SetMode { mode, number };
            let sent = message(0x7_0016, [sum, number, 0, 0]);
            check(set, sent, 2, Answer::SetMode, [0; 4], 0);
            let sent = message(0x7_0017, [0; 4]);
            let answer = Answer::Mode { mode, number };
            check(Request::Mode, sent, 0, answer, [sum, number, 0, 0], 2);
        }
    }
    // "At the start, the mode is 15."
    assert_eq!(Mode::default().number(), 15);
    let groups = [
        (None, 0),
        (Some(program(1)), 1),
        (Some(program((1 << 48) - 1)), (1 << 48) - 1),
    ];
    for (group, number) in groups {
        let set = Request::SetFront { group };
        let sent = message(0x7_0018, [number, 0, 0, 0]);
        check(set, sent, 1, Answer::SetFront, [0; 4], 0);
        let sent = message(0x7_0019, [0; 4]);
        let answer = Answer::Front { group };
        check(Request::Front, sent, 0, answer, [number, 0, 0, 0], 1);
    }
    let sent = message(0x7_001a, [0; 4]);
    check(Request::Forget, sent, 0, Answer::Forget, [0; 4], 0);
}

#[test]
fn wrong_requests_for_unix_programs_are_refused() {
    for (label, words) in [
        (0x7_0016, [16, 0, 0, 0]),
        (0x7_0016, [1 << 32, 0, 0, 0]),
        (0x7_0016, [u64::MAX, 5, 0, 0]),
        (0x7_0018, [1 << 48, 0, 0, 0]),
        (0x7_0018, [u64::MAX, 0, 0, 0]),
    ] {
        let decoded = Request::decode(&message(label, words));
        assert_eq!(decoded, wrong(Argument::Word1), "{words:x?}");
        // A word that is not used counts first.
        let mut unused = message(label, words);
        unused.words[3] = 1;
        assert_eq!(Request::decode(&unused), wrong(Argument::Unused));
    }
    check_malformed(&Request::Mode, &[[16, 0, 0, 0], [u64::MAX, 0, 0, 0]]);
    check_malformed(&Request::Front, &[[1 << 48, 0, 0, 0]]);
}

#[test]
fn wrong_terminal_messages_are_refused() {
    for (label, word) in [(0x7_0010, 0), (0x7_0010, 1 << 48), (0x7_0012, 2)] {
        let decoded = Request::decode(&message(label, [word, 0, 0, 0]));
        assert_eq!(decoded, wrong(Argument::Word1));
    }
    check_needs_capability::<Request>(0x7_0011);
    check_unknown::<Request>(&[0, 0x5_0010, 0x7_0002, 0x7_000f, 0x7_001b, 0x1_0007_0010]);
    check_malformed(&Request::NextKey, &[[0x11_0000, 0, 0, 0]]);
    check_malformed(&Request::NextStop, &[[3, 0, 0, 0]]);
    check_malformed(&Request::Size, &[[0, 1, 0, 0], [1, 0, 0, 0]]);
}

#[test]
fn screen_requests_and_answers_are_those_of_the_page() {
    use screen::{Answer, Request};

    let version = screen::VERSION;
    let describe = Answer::Describe { version };
    check(
        Request::Describe,
        message(0x8_0000, [0; 4]),
        0,
        describe,
        [8, 1, 0, 0],
        2,
    );
    check(
        Request::Buffer,
        message(0x8_0001, [0; 4]),
        0,
        Answer::Buffer(BUFFER),
        [9, 16, 0, 0],
        2,
    );
    for terminal in TerminalNumber::ALL {
        let give = Request::Give {
            terminal,
            program: program(14),
        };
        check(
            give,
            message(0x8_0010, [terminal.get(), 14, 0, 0]),
            2,
            Answer::Give,
            [0; 4],
            0,
        );
    }
    let sent = message(0x8_0011, [0; 4]);
    check(
        Request::Size,
        sent,
        0,
        Answer::Size(SIZE),
        [106, 33, 0, 0],
        2,
    );
    let draw = Request::Draw {
        row: 0,
        column: 104,
        count: 3,
    };
    check(
        draw,
        message(0x8_0012, [0, 104, 3, 0]),
        3,
        Answer::Draw,
        [0; 4],
        0,
    );
    for is_visible in [false, true] {
        let cursor = Request::Cursor {
            row: 3,
            column: 5,
            is_visible,
        };
        let sent = message(0x8_0013, [3, 5, is_visible.into(), 0]);
        check(cursor, sent, 3, Answer::Cursor, [0; 4], 0);
    }
    let listen = Request::Listen { notification: SLOT };
    let sent = Message {
        capability: Some(SLOT),
        ..message(0x8_0014, [0; 4])
    };
    check(listen, sent, 0, Answer::Listen, [0; 4], 0);
    for (key, number) in [(None, 0), (Some(KEY), 0x78)] {
        let sent = message(0x8_0015, [0; 4]);
        check(
            Request::NextKey,
            sent,
            0,
            Answer::NextKey { key },
            [number, 0, 0, 0],
            1,
        );
    }
}

#[test]
fn wrong_screen_messages_are_refused() {
    use screen::Request;

    for (label, words, argument) in [
        (0x8_0010, [0, 0, 0, 0], Argument::Word1),
        (0x8_0010, [5, 14, 0, 0], Argument::Word1),
        (0x8_0010, [1, 0, 0, 0], Argument::Word2),
        (0x8_0010, [1, 1 << 48, 0, 0], Argument::Word2),
        (0x8_0013, [0, 0, 2, 0], Argument::Word3),
    ] {
        assert_eq!(
            Request::decode(&message(label, words)),
            wrong(argument),
            "{words:x?}"
        );
    }
    check_needs_capability::<Request>(0x8_0014);
    check_unknown::<Request>(&[0, 0x7_0010, 0x8_0002, 0x8_000f, 0x8_0016, 0x1_0008_0010]);
    check_malformed(&Request::NextKey, &[[1 << 35, 0, 0, 0]]);
    check_malformed(&Request::Size, &[[0; 4]]);
}

#[test]
fn a_cell_has_the_bytes_of_the_page() {
    let bytes = [0xe9, 0, 0, 0, 200, 3, 0b101, 0];
    let cell = Cell {
        character: 'é',
        colour: 200,
        behind: 3,
        bold: true,
        underlined: false,
        exchanged: true,
    };
    assert_eq!(cell.to_bytes(), bytes);
    assert_eq!(Cell::from_bytes(bytes), Some(cell));
    let underlined = Cell {
        underlined: true,
        ..Cell::default()
    };
    assert_eq!(underlined.to_bytes(), [0x20, 0, 0, 0, 7, 0, 0b10, 0]);
    for wrong in [
        // A number that is no character, twice.
        [0, 0xd8, 0, 0, 7, 0, 0, 0],
        [0, 0, 0x11, 0, 7, 0, 0, 0],
        // Bits that must be 0.
        [0x20, 0, 0, 0, 7, 0, 0b1000, 0],
        [0x20, 0, 0, 0, 7, 0, 0, 1],
    ] {
        assert_eq!(Cell::from_bytes(wrong), None, "{wrong:x?}");
    }
}

#[test]
fn constants_are_those_of_the_pages() {
    assert_eq!((terminal::NUMBER.get(), VERSION.get()), (7, 2));
    assert_eq!((terminal::INPUT, terminal::OUTPUT), (1, 2));
    assert_eq!((terminal::MAX_LINE, terminal::MAX_KEYS), (1_024, 4_096));
    assert_eq!((terminal::MAX_WAITING, terminal::MAX_CLIENTS), (8, 256));
    assert_eq!(
        (terminal::MAX_LINES_BACK, terminal::BUFFER_PAGES),
        (1_000, 16)
    );
    let small = (terminal::SMALL_BUFFER_PAGES, terminal::LARGE_BUFFERS);
    assert_eq!(small, (1, 32));
    let names = TerminalNumber::ALL.map(TerminalNumber::service);
    assert_eq!(
        names,
        ["terminal/1", "terminal/2", "terminal/3", "terminal/4"]
    );

    assert_eq!((screen::NUMBER.get(), screen::VERSION.get()), (8, 1));
    assert_eq!((screen::SERVICE, screen::BUFFER_PAGES), ("screen", 16));
    assert_eq!((screen::MAX_CELLS, screen::MAX_KEYS), (8_192, 64));
}
