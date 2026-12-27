//! What a client does with the requests of `docs/spec/terminal.md` for Unix programs.

use protocol::terminal::Mode;
use protocol::{Error, Failure};
use runtime::terminal::Terminal;

use crate::common::number;
use crate::paper::with_paper;

#[test]
fn requests_for_unix_programs_are_those_of_the_page() {
    with_paper(|desk| {
        let terminal = Terminal::new(desk.link);
        for sum in 0..16 {
            let mode = Mode {
                by_lines: sum & 1 != 0,
                shows: sum & 2 != 0,
                stops: sum & 4 != 0,
                enter_is_10: sum & 8 != 0,
            };
            desk.answer([0; 4]);
            assert_eq!(terminal.set_mode(mode, u64::MAX - sum), Ok(()));
            desk.has_sent(0x7_0016, [sum, u64::MAX - sum, 0, 0], b"");
            desk.answer([sum, 5, 0, 0]);
            assert_eq!(terminal.mode(), Ok((mode, 5)));
            desk.has_sent(0x7_0017, [0; 4], b"");
        }
        for (group, word) in [(None, 0), (Some(number(31)), 31)] {
            desk.answer([0; 4]);
            assert_eq!(terminal.set_front(group), Ok(()));
            desk.has_sent(0x7_0018, [word, 0, 0, 0], b"");
            desk.answer([word, 0, 0, 0]);
            assert_eq!(terminal.front(), Ok(group));
            desk.has_sent(0x7_0019, [0; 4], b"");
        }
        desk.answer([0; 4]);
        assert_eq!(terminal.forget(), Ok(()));
        desk.has_sent(0x7_001a, [0; 4], b"");
    });
}

#[test]
fn a_terminal_can_refuse_all_of_them() {
    with_paper(|desk| {
        let terminal = Terminal::new(desk.link);
        let failure = Failure::Error(Error::NotAllowed);
        for _ in 0..5 {
            desk.refuse(Error::NotAllowed);
        }
        assert_eq!(terminal.set_mode(Mode::default(), 0), Err(failure));
        assert_eq!(terminal.mode(), Err(failure));
        assert_eq!(terminal.set_front(None), Err(failure));
        assert_eq!(terminal.front(), Err(failure));
        assert_eq!(terminal.forget(), Err(failure));
        // Answers that no terminal may give.
        desk.answer([16, 0, 0, 0]);
        assert_eq!(terminal.mode(), Err(Failure::Malformed));
        desk.answer([1 << 48, 0, 0, 0]);
        assert_eq!(terminal.front(), Err(Failure::Malformed));
    });
}
