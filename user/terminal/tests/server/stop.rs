//! Ctrl+C and Ctrl+\, and the signals for the controller and for the program with the keys.

use protocol::keyboard::Key;
use protocol::terminal::{Answer, MAX_KEYS, MAX_LINE, Request, Stop, Way};
use protocol::{Argument, Error, Message, TypedRequest};
use runtime::stand_in::StandIn;

use crate::common::{ENTER, INIT, SHELL, World, ctrl, key, refused};

/// Steps 5 to 7 of the example on the page.
#[test]
fn ctrl_c_reaches_the_shell_while_cat_waits() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    let notification = shell.listen(&world);
    shell.set_way(Way::Lines).unwrap();
    let cat = world.tool(31);
    let reading = cat.read(65_536);
    let before = world.server.signals(notification);
    world.press([ctrl('c')]);
    assert!(world.grid.shows("^C"));
    assert!(world.server.signals(notification) > before);
    assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlC)));
    // The terminal ends nothing. That is for the shell to decide.
    assert_eq!(cat.result(&reading), None);
    assert_eq!(shell.next_stop(), Ok(None));
}

#[test]
fn ctrl_c_removes_the_line() {
    for control in ['c', 'C'] {
        let root = StandIn::root();
        let world = World::new(&root, 80, 25);
        let shell = world.shell();
        world.enter("done\nabc");
        world.press([ctrl(control)]);
        assert!(world.grid.shows("^C"));
        world.enter("x\n");
        // Only the unfinished one.
        assert_eq!(shell.read_text(100), "done\n");
        assert_eq!(shell.read_text(100), "x\n");
        assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlC)));
    }
}

/// The table for lines does not have this key, so what is typed stays.
#[test]
fn ctrl_backslash_stops_without_removing_the_line() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    let notification = shell.listen(&world);
    let before = world.server.signals(notification);
    world.enter("ab");
    world.press([ctrl('\\')]);
    assert!(world.grid.shows("^\\"));
    assert!(world.server.signals(notification) > before);
    assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlBackslash)));
    world.enter("c\n");
    assert_eq!(shell.read_text(100), "abc\n");
}

#[test]
fn the_last_one_counts() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    world.press([ctrl('c'), ctrl('\\')]);
    assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlBackslash)));
    assert_eq!(shell.next_stop(), Ok(None));
    world.press([ctrl('\\'), ctrl('c')]);
    assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlC)));
    assert_eq!(shell.next_stop(), Ok(None));
}

#[test]
fn ctrl_c_is_an_ordinary_key_for_the_program_with_the_keys() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let editor = world.tool(31);
    editor.set_way(Way::Keys).unwrap();
    world.press([ctrl('c')]);
    assert_eq!(editor.all_keys(), [ctrl('c')]);
    assert_eq!(world.shell().next_stop(), Ok(None));
    assert!(!world.grid.shows("^C"));
}

/// It is there for a program that reads by keys and hangs.
#[test]
fn ctrl_backslash_reaches_the_controller_past_a_program_with_the_keys() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let (shell, editor) = (world.shell(), world.tool(31));
    let notification = shell.listen(&world);
    editor.set_way(Way::Keys).unwrap();
    let before = world.server.signals(notification);
    world.press([key('a'), ctrl('\\'), key('b')]);
    assert!(world.server.signals(notification) > before);
    assert!(world.grid.shows("^\\"));
    assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlBackslash)));
    assert_eq!(editor.all_keys(), [key('a'), key('b')]);
}

#[test]
fn a_controller_that_reads_by_keys_gets_both_as_keys() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    shell.set_way(Way::Keys).unwrap();
    world.press([ctrl('c'), ctrl('\\')]);
    assert_eq!(shell.all_keys(), [ctrl('c'), ctrl('\\')]);
    assert_eq!(shell.next_stop(), Ok(None));
    assert!(!world.grid.shows("^"));
}

/// So an old Ctrl+C cannot reach the next command.
#[test]
fn set_keys_of_the_controller_forgets_an_old_stop() {
    for way in [Way::Lines, Way::Keys] {
        let root = StandIn::root();
        let world = World::new(&root, 80, 25);
        let shell = world.shell();
        world.press([ctrl('c')]);
        shell.set_way(way).unwrap();
        assert_eq!(shell.next_stop(), Ok(None));
    }
    // Only if the controller calls it.
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let editor = world.tool(31);
    world.press([ctrl('c')]);
    editor.set_way(Way::Keys).unwrap();
    editor.set_way(Way::Lines).unwrap();
    assert_eq!(world.shell().next_stop(), Ok(Some(Stop::CtrlC)));
}

/// Keys that were not fetched count as typed at this moment, also Ctrl+C.
#[test]
fn ctrl_c_that_was_not_fetched_stops_later() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let (shell, editor) = (world.shell(), world.tool(31));
    let notification = shell.listen(&world);
    editor.set_way(Way::Keys).unwrap();
    world.press([key('a'), ctrl('c'), key('b'), ENTER]);
    assert_eq!(shell.next_stop(), Ok(None));
    let before = world.server.signals(notification);
    world.end(31);
    assert!(world.server.signals(notification) > before);
    assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlC)));
    assert!(world.grid.shows("^C"));
    assert_eq!(shell.read_text(100), "b\n");
    // Also for the controller itself: it forgets the old stops first, and then types.
    shell.set_way(Way::Keys).unwrap();
    world.press([key('c'), ctrl('c'), key('d'), ENTER]);
    shell.set_way(Way::Lines).unwrap();
    assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlC)));
    assert_eq!(shell.read_text(100), "d\n");
}

/// The terminal ignores further keys then, but not these two.
#[test]
fn stopping_works_when_there_is_no_room_for_keys() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    world.enter(&("x".repeat(MAX_LINE - 1) + "\n").repeat(MAX_KEYS / MAX_LINE));
    for (character, stop) in [('c', Stop::CtrlC), ('\\', Stop::CtrlBackslash)] {
        world.press([key('y'), ctrl(character)]);
        assert_eq!(shell.next_stop(), Ok(Some(stop)));
    }
}

#[test]
fn without_a_controller_nobody_is_stopped() {
    let root = StandIn::root();
    let world = World::without_shell(&root, 80, 25);
    world.enter("a");
    world.press([ctrl('c'), ctrl('\\')]);
    assert!(world.grid.shows("^C") && world.grid.shows("^\\"));
    world.enter("b\n");
    assert_eq!(world.control(INIT, SHELL), Ok(()));
    assert_eq!(world.shell().read_text(100), "b\n");
}

#[test]
fn only_the_controller_hears_of_stops() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    world.press([ctrl('c')]);
    for program in [&world.tool(31), &world.program(40), &world.program(INIT)] {
        assert_eq!(program.next_stop(), refused(Error::NotAllowed));
    }
    assert_eq!(world.shell().next_stop(), Ok(Some(Stop::CtrlC)));
}

#[test]
fn a_program_with_the_keys_is_signalled_for_each_new_one() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let editor = world.tool(31);
    let notification = editor.listen(&world);
    // The one at the start.
    assert_eq!(world.server.signals(notification), 1);
    editor.set_way(Way::Keys).unwrap();
    for character in ['a', 'b'] {
        let before = world.server.signals(notification);
        world.press([key(character)]);
        assert!(world.server.signals(notification) > before);
    }
    assert_eq!(editor.all_keys(), [key('a'), key('b')]);
}

#[test]
fn set_keys_signals_if_keys_are_there_already() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let editor = world.tool(31);
    let notification = editor.listen(&world);
    world.enter("typed ahead");
    let before = world.server.signals(notification);
    editor.set_way(Way::Keys).unwrap();
    assert!(world.server.signals(notification) > before);
}

#[test]
fn a_new_notification_replaces_the_old_one() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let editor = world.tool(31);
    let old = editor.listen(&world);
    let new = editor.listen(&world);
    assert_eq!((world.server.held(old), world.server.held(new)), (0, 1));
    editor.set_way(Way::Keys).unwrap();
    let before = [old, new].map(|one| world.server.signals(one));
    let alt = Key {
        alt: true,
        ..key('x')
    };
    world.press([alt]);
    assert_eq!(world.server.signals(old), before[0]);
    assert!(world.server.signals(new) > before[1]);
}

/// "Ctrl+C and Ctrl+\ that it has not fetched stay for the new one", also if the old one has ended.
#[test]
fn a_stop_stays_for_the_next_controller() {
    for (last, stop) in [(ctrl('c'), Stop::CtrlC), (ctrl('\\'), Stop::CtrlBackslash)] {
        for ends in [false, true] {
            let root = StandIn::root();
            let world = World::new(&root, 80, 25);
            // "If both were pressed, the last one counts."
            world.press([ctrl('c'), ctrl('\\'), last]);
            if ends {
                world.end(SHELL);
            }
            assert_eq!(world.control(INIT, 21), Ok(()));
            let new = world.program(21);
            assert_eq!(new.next_stop(), Ok(Some(stop)), "{ends}");
            assert_eq!(new.next_stop(), Ok(None));
            assert_eq!(world.shell().next_stop(), refused(Error::NotAllowed));
        }
    }
}

/// "The Notification that the old one has sent with `listen` is deleted." That of `init` cannot
/// come back by itself either, if it names the same program again later.
#[test]
fn control_deletes_the_notification_of_the_old_controller() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let (old, tool) = (world.shell(), world.tool(31));
    let kept = tool.listen(&world);
    let gone = old.listen(&world);
    assert_eq!(world.control(INIT, 21), Ok(()));
    assert_eq!((world.server.held(gone), world.server.held(kept)), (0, 1));
    assert_eq!(world.control(INIT, SHELL), Ok(()));
    let before = world.server.signals(gone);
    world.press([ctrl('c')]);
    assert_eq!(world.server.signals(gone), before);
    let new = old.listen(&world);
    world.press([ctrl('c')]);
    assert_eq!(world.server.signals(new), 2);
}

#[test]
fn a_notification_that_is_gone_does_not_matter() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let shell = world.shell();
    let notification = shell.listen(&world);
    world.server.revoke(notification);
    world.press([ctrl('c')]);
    assert_eq!(shell.next_stop(), Ok(Some(Stop::CtrlC)));
    let notification = shell.listen(&world);
    let before = world.server.signals(notification);
    world.press([ctrl('c')]);
    assert!(world.server.signals(notification) > before);
}

#[test]
fn listen_refuses_what_it_cannot_signal() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let (shell, stranger) = (world.shell(), world.program(40));
    let wrong = Error::InvalidArgument(Argument::Capability);
    let nothing = Message {
        capability: None,
        ..Request::Listen {
            notification: world.server.notification(),
        }
        .encode()
    };
    let kept = shell.listen(&world);
    let other = world.server.capability();
    let request = Request::Listen {
        notification: other,
    };
    // This counts before the question who asks.
    for program in [&shell, &stranger] {
        let answer = world.server.message(program.number, nothing);
        assert_eq!(answer, Some(wrong.encode()));
        assert_eq!(program.ask(request), refused(wrong));
    }
    assert_eq!(world.server.held(other), 0);
    // The older one stays.
    let before = world.server.signals(kept);
    world.press([ctrl('c')]);
    assert!(world.server.signals(kept) > before);

    let notification = world.server.notification();
    let request = Request::Listen { notification };
    assert_eq!(stranger.ask(request), refused(Error::NotAllowed));
    assert_eq!(world.server.held(notification), 0);
    assert_eq!(world.tool(31).ask(request), Ok(Answer::Listen));
}

#[test]
fn the_server_keeps_no_notification_of_a_program_that_has_ended() {
    let root = StandIn::root();
    let world = World::new(&root, 80, 25);
    let editor = world.tool(31);
    let notification = editor.listen(&world);
    editor.set_way(Way::Keys).unwrap();
    world.end(31);
    assert_eq!(world.server.held(notification), 0);
}
