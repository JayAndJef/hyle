//! The codes to which the terminal answers.
//!
//! "The answers to `n` and `c` come as if somebody had typed them, and only while the terminal reads
//! as bytes. One that does not fit as a whole is left out. Those that nobody has read are thrown
//! away when the terminal stops reading as bytes, or a program changes to keys."

use protocol::Error;
use protocol::terminal::{MAX_KEYS, Stop, Way};
use runtime::stand_in::StandIn;

use crate::common::{INIT, SHOWS, STOPS, UP, USUAL, World, ctrl, key, keys, refused};

#[test]
fn the_terminal_answers_with_the_place_of_the_cursor() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 5);
    let vim = world.tool(31);
    vim.set_mode(0);
    for (code, answer) in [
        ("[6n", "\u{1b}[1;1R"),
        ("[3;7H\u{1b}[6n", "\u{1b}[3;7R"),
        // At the last column, whether or not the row is full.
        ("[2;20H\u{1b}[6n", "\u{1b}[2;20R"),
        ("[2;20Hx\u{1b}[6n", "\u{1b}[2;20R"),
        // Places count from the start of the screen, also with a region.
        ("[3;4r\u{1b}[4;2H\u{1b}[6n", "\u{1b}[4;2R"),
        ("[5n", "\u{1b}[0n"),
        ("[c", "\u{1b}[?1;2c"),
        ("[0c", "\u{1b}[?1;2c"),
        // It looks at the cursor when it comes to the code, and not at the end of the text.
        ("[H\u{1b}[6nab漢\u{1b}[6n", "\u{1b}[1;1R\u{1b}[1;5R"),
        (
            "[H\u{1b}[c\u{1b}[5n\u{1b}[6n",
            "\u{1b}[?1;2c\u{1b}[0n\u{1b}[1;1R",
        ),
    ] {
        vim.print(&format!("\u{1b}{code}"));
        assert_eq!(vim.read_all(), answer.as_bytes(), "{code}");
    }
}

/// "It ignores every other code as a whole."
#[test]
fn other_questions_have_no_answer() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 5);
    let shell = world.shell();
    shell.set_mode(0);
    for code in [
        "[n",
        "[0n",
        "[7n",
        "[?6n",
        "[?5n",
        "[>c",
        "[=c",
        "Z",
        "[x",
        "[21t",
        "]11;?\u{7}",
    ] {
        shell.print(&format!("\u{1b}{code}"));
        assert_eq!(shell.read_now(100), refused(Error::NotYet), "{code}");
    }
}

/// With the cut at every byte, there is one answer, and it comes with the last byte.
#[test]
fn a_question_can_be_split() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 5);
    let shell = world.shell();
    shell.set_mode(0);
    let text = b"\x1b[2;3H\x1b[6n";
    for cut in 1..text.len() {
        shell.write(&text[..cut]);
        assert_eq!(shell.read_now(100), refused(Error::NotYet));
        shell.write(&text[cut..]);
        assert_eq!(shell.read_all(), b"\x1b[2;3R");
    }
}

/// They are in their place between the keys, and whoever reads next gets them.
#[test]
fn answers_come_between_what_is_typed() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 5);
    let (vim, other) = (world.tool(31), world.tool(32));
    vim.set_mode(0);
    world.enter("a");
    vim.print("\u{1b}[5n");
    world.press([UP]);
    assert_eq!(vim.read_all(), b"a\x1b[0n\x1b[A");
    // Somebody waits already.
    let reading = other.read(100);
    vim.print("\u{1b}[5n");
    assert_eq!(other.text(&reading), "\u{1b}[0n");
    // And somebody has asked whether there is something.
    let notification = other.listen_to_streams(&world);
    assert!(!other.can_read());
    let before = world.server.signals(notification);
    vim.print("\u{1b}[c");
    assert_eq!(world.server.signals(notification), before + 1);
}

/// "Only while the terminal reads as bytes."
#[test]
fn nobody_else_gets_an_answer() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 5);
    let (shell, tool) = (world.shell(), world.tool(31));
    let questions = "\u{1b}[6n\u{1b}[5n\u{1b}[c";
    // By lines, and nothing comes later either.
    shell.print(questions);
    world.press([ctrl('d')]);
    assert_eq!(shell.read_text(100), "");
    shell.print(questions);
    shell.set_mode(0);
    assert_eq!(shell.read_now(100), refused(Error::NotYet));
    // By keys, also if the mode is for bytes.
    tool.set_way(Way::Keys).unwrap();
    tool.print(questions);
    assert_eq!(tool.next_key(), Ok(None));
    tool.set_way(Way::Lines).unwrap();
    assert_eq!(shell.read_now(100), refused(Error::NotYet));
    assert_eq!(world.grid.rows(), ["", "", "", "", ""]);
}

/// How the terminal stops reading as bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    /// Somebody chooses lines.
    Lines,
    /// The controller asks for keys.
    Keys,
    /// Another program does.
    OthersKeys,
    /// `init` names a new controller.
    Control,
}

/// "So neither a text nor a program that has ended can type anything into a shell."
#[test]
fn answers_that_nobody_has_read_reach_no_shell() {
    for end in [End::Lines, End::Keys, End::OthersKeys, End::Control] {
        // Also if a part of the first one was read.
        for read in [0, 2] {
            let root = StandIn::root();
            let world = World::new(&root, 20, 5);
            let (mut shell, vim) = (world.shell(), world.tool(31));
            vim.set_mode(0);
            vim.print("\u{1b}[5n");
            if read > 0 {
                assert_eq!(vim.read_text(read), "\u{1b}[");
            }
            world.enter("a");
            vim.print("\u{1b}[6n\u{1b}[c");
            world.enter("b");
            vim.print("\u{1b}[6n");
            world.end(31);
            match end {
                End::Lines => shell.set_mode(USUAL),
                End::Keys => {
                    shell.set_way(Way::Keys).unwrap();
                    // What a person has typed stays.
                    assert_eq!(shell.all_keys(), keys("ab"));
                    continue;
                }
                End::OthersKeys => {
                    let other = world.tool(32);
                    other.set_way(Way::Keys).unwrap();
                    other.set_way(Way::Lines).unwrap();
                }
                End::Control => {
                    assert_eq!(world.control(INIT, 21), Ok(()));
                    shell = world.program(21);
                }
            }
            assert_eq!(shell.read_all(), b"ab", "{end:?} {read}");
        }
    }
}

/// Choosing bytes again is no end of reading as bytes.
#[test]
fn answers_stay_while_the_terminal_reads_as_bytes() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 5);
    let shell = world.shell();
    shell.set_mode(0);
    shell.print("\u{1b}[5n");
    shell.set_mode(STOPS);
    assert_eq!(shell.read_all(), b"\x1b[0n");
    shell.print("\u{1b}[5n");
    shell.forget().unwrap();
    assert_eq!(shell.read_now(100), refused(Error::NotYet));
}

/// "One that does not fit as a whole is left out." So a program that never reads cannot fill the
/// memory of the server, and all that is there are whole answers.
#[test]
fn a_flood_of_questions_has_a_limit() {
    for (question, answer) in [("[6n", "[1;1R"), ("[5n", "[0n"), ("[c", "[?1;2c")] {
        let root = StandIn::root();
        let world = World::new(&root, 20, 5);
        let (shell, tool) = (world.shell(), world.tool(31));
        shell.set_mode(STOPS);
        let text = format!("\u{1b}{question}").repeat(10_000);
        for _ in 0..5 {
            tool.print(&text);
        }
        // The person can still stop it.
        world.press([ctrl('c')]);
        assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlC)));
        let answer = format!("\u{1b}{answer}");
        let all = String::from_utf8(shell.read_all()).unwrap();
        let count = all.len() / answer.len();
        assert_eq!(all, answer.repeat(count));
        // "Each byte counts like a key."
        assert_eq!(count, MAX_KEYS / answer.len());
        // Then there is room again.
        world.press([key('x')]);
        tool.print(&format!("\u{1b}{question}"));
        assert_eq!(shell.read_all(), ("x".to_owned() + &answer).as_bytes());
    }
}

/// Keys and answers share their places. What was typed is never pushed out.
#[test]
fn an_answer_that_does_not_fit_is_left_out_as_a_whole() {
    for free in 0..12 {
        let root = StandIn::root();
        let world = World::new(&root, 20, 5);
        let shell = world.shell();
        shell.set_mode(0);
        let typed = "x".repeat(MAX_KEYS - free);
        world.enter(&typed);
        shell.print("\u{1b}[c");
        let all = String::from_utf8(shell.read_all()).unwrap();
        let rest = all.strip_prefix(&typed).unwrap();
        // "Each byte counts like a key", and this answer has seven.
        let expected = if free < 7 { "" } else { "\u{1b}[?1;2c" };
        assert_eq!(rest, expected, "{free}");
        // What was left out does not come later either.
        assert_eq!(shell.read_now(100), refused(Error::NotYet));
    }
}

/// "If the mode shows what is typed, it is shown too." That moves the cursor, and must not lead to
/// further answers.
#[test]
fn shown_answers_do_no_harm() {
    let root = StandIn::root();
    let world = World::new(&root, 20, 5);
    let shell = world.shell();
    shell.set_mode(SHOWS);
    shell.print("\u{1b}[6n");
    assert_eq!(world.grid.rows(), ["^[[1;1R", "", "", "", ""]);
    assert_eq!(shell.read_all(), b"\x1b[1;1R");
    assert_eq!(shell.read_now(100), refused(Error::NotYet));
    shell.print("\u{1b}[2J\u{1b}[Hx");
    assert_eq!(world.grid.rows(), ["x", "", "", "", ""]);
}
