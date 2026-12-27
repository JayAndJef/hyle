//! What a program that leaves a mess cannot change for the next one: the normal state of the
//! screen, and what `control` puts back.
//!
//! "The normal state: the cursor is shown, the region is the whole screen, a full row goes on in the
//! next one, the first screen is there with the normal look, `u` has nothing to return to, and no
//! code is unfinished. The terminal returns to it when the program that has asked for keys ends,
//! when the controller sets the mode, and with `control`."

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use protocol::Error;
use protocol::screen::Cell;
use protocol::streams::{Direction, Request};
use protocol::terminal::{INPUT, OUTPUT, Way};
use runtime::stand_in::StandIn;

use crate::common::{
    ENTER_IS_10, INIT, LINES, SHELL, SHOWS, STOPS, UP, USUAL, World, ctrl, key, refused,
};

/// How the terminal returns to the normal state.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Back {
    /// The program had asked for keys, and ends.
    Ends,
    /// It ends, and the controller sets the mode.
    SetMode,
    /// `init` names a new controller, while the old one and the program go on.
    Control,
}

/// All three.
const WAYS_BACK: [Back; 3] = [Back::Ends, Back::SetMode, Back::Control];

/// Program 31 prints this, and then the terminal returns to the normal state. Returns the number of
/// the controller.
fn make_mess(world: &World<'_>, mess: &[u8], back: Back) -> u64 {
    let tool = world.tool(31);
    if back == Back::Ends {
        tool.set_way(Way::Keys).unwrap();
    }
    tool.write(mess);
    match back {
        Back::Ends => world.end(31),
        Back::SetMode => {
            world.end(31);
            world.shell().set_mode(USUAL);
        }
        Back::Control => {
            assert_eq!(world.control(INIT, 21), Ok(()));
            return 21;
        }
    }
    SHELL
}

/// Text that looks different in every other state than the normal one. The first codes only empty
/// the screen, because the text of the program before stays. The last `u` has nothing to return to.
const PROBE: &str = "\u{1b}[2J\u{1b}[H1\n2\n3\n4\n5\n6\u{1b}[H12345678ab\u{1b}[4;1Hx\ny\u{1b}[ub";

/// Prints a prompt, and compares the terminal with one on which nobody has left a mess.
fn check(world: &World<'_>, controller: u64, mess: &[u8]) {
    let shell = world.program(controller);
    let mess = String::from_utf8_lossy(mess);
    // The next program shows a prompt without any code, and all of it must be there.
    shell.print("\r\n$ ls");
    let (row, column, is_visible) = world.grid.cursor();
    assert!(is_visible, "{mess:?} hides the cursor");
    assert_eq!(column, 4, "{mess:?}");
    let prompt: Vec<_> = (0..4).map(|column| world.grid.cell(row, column)).collect();
    let expected: Vec<_> = "$ ls".chars().map(Cell::new).collect();
    assert_eq!(prompt, expected, "{mess:?}");
    shell.print(PROBE);
    let root = StandIn::root();
    let clean = World::new(&root, 8, 4);
    clean.shell().print(PROBE);
    assert_eq!(world.grid.rows(), clean.grid.rows(), "{mess:?}");
    assert_eq!(*world.grid.cells(), *clean.grid.cells(), "{mess:?}");
    assert_eq!(world.grid.cursor(), clean.grid.cursor(), "{mess:?}");
}

#[test]
fn no_mess_reaches_the_next_program() {
    for mess in [
        // One part of the state at a time.
        "\u{1b}[?25l",
        "\u{1b}[2;3r",
        "\u{1b}[1;2r\u{1b}[4;1H",
        "\u{1b}[3;4r\u{1b}[H",
        "\u{1b}[?7l",
        "\u{1b}[?7labcdefghijk",
        "\u{1b}[?1049h",
        "\u{1b}[?1049h\u{1b}[?1049hfull",
        "\u{1b}[1;4;7;31;42m",
        "\u{1b}[3;3H\u{1b}[31m\u{1b}[s\u{1b}[m",
        "\u{1b}7\u{1b}[?1049h\u{1b}7",
        "\u{1b}[?1049h\u{1b}[s\u{1b}[?1049l",
        "\u{1b}[31m\u{1b}[?1049h\u{1b}[m",
        // The colour behind of cleared places.
        "\u{1b}[41m\u{1b}[2J",
        "\u{1b}[41m\u{1b}[?1049h\u{1b}[2J",
        // Where the last one of something counts.
        "abcdefgh",
        "\u{1b}[4;8Hx",
        "\u{1b}[4;7H漢",
        // All together.
        "\u{1b}[31;1m\u{1b}[s\u{1b}[?1049h\u{1b}[?25l\u{1b}[?7l\u{1b}[2;3r\u{1b}[7m\u{1b}7\u{1b}[3;8H漢",
        // Codes and characters that nobody has finished.
        "\u{1b}",
        "\u{1b}[",
        "\u{1b}[3",
        "\u{1b}[?25",
        "\u{1b}[1;1;1;1",
        "\u{1b}[2 ",
        "\u{1b}(",
        "\u{1b}]0;title",
        "\u{1b}]",
        "\u{1b}P",
        "\u{1b}P1$r",
        "\u{1b}_",
        "\u{1b}^",
        "\u{1b}X",
    ] {
        for back in WAYS_BACK {
            let root = StandIn::root();
            let world = World::new(&root, 8, 4);
            let controller = make_mess(&world, mess.as_bytes(), back);
            check(&world, controller, mess.as_bytes());
        }
    }
}

/// The parts of characters too: a half one appears as U+FFFD, and takes nothing with it.
#[test]
fn half_a_character_does_not_reach_the_next_program() {
    for mess in [&b"\xc3"[..], b"\xe6\xbc", b"\xf0\x9f\xa6"] {
        for back in WAYS_BACK {
            let root = StandIn::root();
            let world = World::new(&root, 8, 4);
            let controller = make_mess(&world, mess, back);
            check(&world, controller, mess);
        }
    }
}

/// The program that has begun a code can still run, such as one in the background. "When the
/// controller calls this, the screen returns to its normal state too." So what the controller prints
/// next is no part of that code.
#[test]
fn set_mode_of_the_controller_also_ends_a_code_that_nobody_has_finished() {
    for mess in ["\u{1b}", "\u{1b}[3", "\u{1b}]0;title", "\u{1b}P"] {
        let root = StandIn::root();
        let world = World::new(&root, 8, 4);
        world.tool(31).print(mess);
        world.shell().set_mode(USUAL);
        world.shell().print("mhi");
        assert_eq!(world.grid.row(0), "mhi", "{mess:?}");
    }
}

/// What the first screen had stays, and the program goes on behind it.
#[test]
fn the_normal_state_keeps_the_text_and_the_cursor() {
    for back in WAYS_BACK {
        let root = StandIn::root();
        let world = World::new(&root, 8, 4);
        world.shell().print("$ vi");
        let mess = "\u{1b}[?1049h\u{1b}[?25l\u{1b}[31m\u{1b}[2;3r\u{1b}[4;1Htext";
        let controller = make_mess(&world, mess.as_bytes(), back);
        assert_eq!(world.grid.rows(), ["$ vi", "", "", ""], "{back:?}");
        assert_eq!(world.grid.cursor(), (0, 4, true), "{back:?}");
        world.program(controller).print("m");
        assert_eq!(world.grid.row(0), "$ vim");
        assert_eq!(world.grid.cell(0, 4), Cell::new('m'));
    }
}

/// Only these three do it: neither the mode of another program, nor the end of one that has not
/// asked for keys, nor the way back to lines.
#[test]
fn others_do_not_change_the_screen() {
    let root = StandIn::root();
    let world = World::new(&root, 8, 4);
    let (editor, other) = (world.tool(31), world.tool(32));
    other.print("x");
    editor.set_way(Way::Keys).unwrap();
    editor.print("\u{1b}[?1049h\u{1b}[?25l\u{1b}[31m\u{1b}[H");
    other.set_mode(0);
    other.set_mode(USUAL);
    world.end(32);
    world.shell().set_way(Way::Lines).unwrap();
    editor.set_way(Way::Lines).unwrap();
    editor.print("full");
    assert_eq!(world.grid.rows(), ["full", "", "", ""]);
    assert!(!world.grid.cursor().2);
    assert_eq!(world.grid.cell(0, 0).colour, 1);
    // It does not have the keys any more, so its end changes nothing either.
    world.end(31);
    assert_eq!(world.grid.rows(), ["full", "", "", ""]);
    // The controller can choose any mode, and the screen returns.
    world.shell().set_mode(0);
    assert_eq!(world.grid.rows(), ["x", "", "", ""]);
    assert!(world.grid.cursor().2);
}

/// "The mode is 15, its number and the group in front are 0."
#[test]
fn control_puts_the_mode_and_the_group_back() {
    // Also if the same program is named again.
    for next in [21, SHELL] {
        for mode in [0, SHOWS, LINES, STOPS | ENTER_IS_10, USUAL] {
            let root = StandIn::root();
            let world = World::new(&root, 8, 4);
            world.shell().set_mode_with(mode, 77).unwrap();
            world.shell().set_front(31).unwrap();
            assert_eq!(world.control(INIT, next), Ok(()));
            let shell = world.program(next);
            assert_eq!(shell.mode(), Ok((USUAL, 0)));
            assert_eq!(shell.front(), Ok(0));
            // It is not only the number.
            world.press([key('a'), ctrl('c'), key('b')]);
            assert!(shell.next_stop().unwrap().is_some());
            world.enter("\n");
            assert_eq!(shell.read_text(100), "b\n");
            // The `a` has gone with its line.
            assert_eq!(world.grid.row(0), "^Cb");
        }
    }
}

/// A mistake must not change anything.
#[test]
fn a_control_that_is_refused_changes_nothing() {
    let root = StandIn::root();
    let world = World::new(&root, 8, 4);
    let shell = world.shell();
    shell.set_mode_with(3, 7).unwrap();
    shell.set_front(9).unwrap();
    shell.print("\u{1b}[?25l");
    assert_eq!(world.control(SHELL, 21), refused(Error::NotAllowed));
    assert_eq!((shell.mode(), shell.front()), (Ok((3, 7)), Ok(9)));
    assert!(!world.grid.cursor().2);
}

/// "The one before is not the controller any more, and loses keys and streams. If it waits in
/// `read`, it gets `NotFound`."
#[test]
fn nothing_of_the_old_controller_stays() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 4);
    let old = world.shell();
    let heard = [old.listen(&world), old.listen_to_streams(&world)];
    old.set_way(Way::Keys).unwrap();
    // The question is remembered.
    assert!(!old.can_read());
    let reading = old.read(100);
    assert_eq!(world.control(INIT, 21), Ok(()));
    assert_eq!(old.result(&reading), Some(refused(Error::NotFound)));
    // "The Notification that the old one has sent with `listen` is deleted."
    assert_eq!(world.server.held(heard[0]), 0);
    let before = heard.map(|notification| world.server.signals(notification));
    let new = world.program(21);
    // It hears of nothing that is for the new one.
    world.press([key('a'), ctrl('c')]);
    world.enter("one\n");
    new.set_way(Way::Keys).unwrap();
    world.press([UP]);
    let after = heard.map(|notification| world.server.signals(notification));
    assert_eq!(after, before);
    assert_eq!(old.next_key(), refused(Error::NotAllowed));
    assert_eq!(old.next_stop(), refused(Error::NotAllowed));
    assert_eq!(old.mode(), refused(Error::NotAllowed));
    assert_eq!(old.forget(), refused(Error::NotAllowed));
    assert_eq!(old.read_now(1), refused(Error::NotFound));
    for stream in [INPUT, OUTPUT] {
        let answer = old.ready(stream, Direction::Both);
        assert_eq!(answer, refused(Error::NotFound));
        let answer = old.ask(Request::Close { stream });
        assert_eq!(answer, refused(Error::NotFound));
    }
}

/// "Keys that it has not fetched count as typed."
#[test]
fn keys_of_the_old_controller_count_as_typed() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 4);
    world.shell().set_way(Way::Keys).unwrap();
    world.enter("one\ntw");
    assert_eq!(world.control(INIT, 21), Ok(()));
    world.enter("o\n");
    let shell = world.program(21);
    assert_eq!(shell.read_text(100), "one\n");
    assert_eq!(shell.read_text(100), "two\n");
}

/// Bytes that nobody has read are finished, and the lines behind them are lines again.
#[test]
fn bytes_that_nobody_has_read_survive_a_new_controller() {
    let root = StandIn::root();
    let world = World::new(&root, 40, 4);
    world.shell().set_mode(0);
    world.press([key('a'), UP]);
    assert_eq!(world.control(INIT, 21), Ok(()));
    world.enter("b\n");
    let shell = world.program(21);
    assert_eq!(shell.read_text(100), "a\u{1b}[A");
    assert_eq!(shell.read_text(100), "b\n");
}

/// Codes, half of them wrong or not finished, and text.
fn mess() -> impl Strategy<Value = Vec<u8>> {
    let end = select(b"ABCDEFGHJKLMPSTX@cdfhlmnrsu".to_vec());
    let numbers = vec(
        prop_oneof![0_u32..10, Just(25), Just(1_049), any::<u32>()],
        0..4,
    );
    let code = (select(vec!["", "?", ">"]), numbers, end).prop_map(|(before, numbers, end)| {
        let numbers: Vec<_> = numbers.iter().map(u32::to_string).collect();
        format!("\u{1b}[{before}{}{}", numbers.join(";"), char::from(end)).into_bytes()
    });
    let whole = select(vec![
        "\u{1b}[?1049h",
        "\u{1b}[?25l",
        "\u{1b}[?7l",
        "\u{1b}[2;3r",
        "\u{1b}[1;7;32;43m",
        "\u{1b}7",
        "\u{1b}8",
        "\u{1b}c",
        "\u{1b}]0;",
        "\u{1b}P",
        "\u{1b}",
        "漢",
        "\n\n\n",
    ]);
    let part = prop_oneof![
        4 => code,
        3 => whole.prop_map(|text| text.as_bytes().to_vec()),
        1 => vec(any::<u8>(), 1..6),
    ];
    vec(part, 1..12).prop_map(|parts| parts.concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn no_random_mess_reaches_the_next_program(mess in mess(), back in select(WAYS_BACK.to_vec())) {
        let root = StandIn::root();
        let world = World::new(&root, 8, 4);
        world.shell().print("$ mess\n");
        let controller = make_mess(&world, &mess, back);
        check(&world, controller, &mess);
    }
}
