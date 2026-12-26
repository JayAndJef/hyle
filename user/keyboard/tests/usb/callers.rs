//! Several drivers at once, drivers that end, and the errors.

use protocol::keyboard::{MAX_KEYS, NUMBER};
use protocol::{Argument, Error, Message, ProgramNumber};

use super::*;

/// How many drivers the server remembers.
const MOST: u64 = 8;

const LIMIT_REACHED: Result<(), Failure> = Err(Failure::Error(Error::LimitReached));

/// Returns the programs that the server watches.
fn watched(root: &StandIn<RootStandIn>) -> Vec<u64> {
    let watched = root.server().watched(ProgramNumber::new(SERVER).unwrap());
    let mut watched: Vec<u64> = watched.into_iter().map(ProgramNumber::get).collect();
    watched.sort_unstable();
    watched
}

/// "Each keyboard counts for itself. Shift on one of them does not change the keys of another,
/// and neither does Caps Lock."
#[test]
fn each_driver_counts_for_itself() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::De, true);
    world.listen();
    let [first, second, third, fourth, last] = [0, 1, 2, 3, 4].map(|number| USB + number);
    world.press(first, &[LEFT_SHIFT]);
    world.press(second, &[CAPS_LOCK]);
    world.let_go(second, &[CAPS_LOCK]);
    world.press(third, &[RIGHT_CTRL]);
    world.press(fourth, &[RIGHT_ALT]);
    // The key with `q`, `Q` and `@`.
    let q: u8 = 0x14;
    for _ in 0..3 {
        for driver in [first, second, third, fourth, last] {
            world.press(driver, &[q]);
        }
        world.send(&[0x10, 0x90]);
        let [plain, upper] = ['q', 'Q'].map(u64::from);
        let expected = [
            upper | SHIFT,
            upper,
            plain | CTRL,
            u64::from('@'),
            plain,
            plain,
        ];
        assert_eq!(world.keys(), expected);
        for driver in [last, fourth, third, second, first] {
            world.let_go(driver, &[q]);
        }
    }
    // Letting go at one does not let go at another.
    world.let_go(second, &[LEFT_SHIFT, RIGHT_CTRL, RIGHT_ALT]);
    world.press(first, &[q]);
    assert_eq!(world.keys(), [u64::from('Q') | SHIFT]);
}

/// The PS/2 keyboard is one more, in both directions.
#[test]
fn the_ps2_keyboard_counts_for_itself() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    world.listen();
    // Shift and Caps Lock on the old one.
    world.send(&[0x2a, 0x3a, 0xba]);
    world.press(USB, &[A]);
    world.send(&[0x1e, 0x9e]);
    assert_eq!(world.keys(), [u64::from('a'), u64::from('a') | SHIFT]);
    // Let go there, pressed here.
    world.press(USB, &[LEFT_SHIFT]);
    world.send(&[0xaa]);
    world.let_go(USB, &[A]);
    world.press(USB, &[A]);
    world.send(&[0x1e, 0x9e]);
    assert_eq!(world.keys(), [u64::from('A') | SHIFT, u64::from('A')]);
}

/// A key of a PS/2 keyboard can consist of several bytes, and a driver can come between them.
#[test]
fn a_driver_between_two_bytes_of_the_ps2_keyboard() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    world.listen();
    for usage in [A, 0x52, LEFT_SHIFT, 0x65, 0x00] {
        world.send(&[0xe0]);
        world.press(USB, &[usage]);
        world.let_go(USB, &[usage]);
        world.send(&[0x48, 0xe0]);
        world.press(USB, &[usage]);
        world.let_go(USB, &[usage]);
        world.send(&[0xc8]);
    }
    let (a, up) = (u64::from('a'), 0x11_0001);
    assert_eq!(world.keys(), [a, up, a, up, up, up, up, up, up]);
}

/// "Their keys come in the order in which they were pressed", and "the server keeps 64 keys that
/// nobody has asked for. Further ones are lost."
#[test]
fn there_is_one_queue() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    // Nobody listens yet, and the keys are kept all the same.
    let mut expected = Vec::new();
    for number in 0..20 {
        let usage = u8::try_from(number).unwrap() + A;
        world.press(USB + number % 3, &[usage]);
        world.send(&[0x02, 0x82]);
        expected.extend([u64::from('a') + number, u64::from('1')]);
    }
    let notification = world.listen();
    assert_eq!(world.server.signals(notification), 1);
    assert_eq!(world.keys(), expected);

    world.press(USB, &[A; MAX_KEYS]);
    // These are lost, but Shift counts, and so does letting it go.
    world.press(USB, &[A, LEFT_SHIFT, 0x05]);
    world.press(USB + 1, &[LEFT_SHIFT, A]);
    world.let_go(USB + 1, &[LEFT_SHIFT]);
    world.send(&[0x02]);
    assert_eq!(world.keys(), [u64::from('a'); MAX_KEYS]);
    world.press(USB, &[0x05]);
    world.press(USB + 1, &[0x05]);
    assert_eq!(world.keys(), [u64::from('B') | SHIFT, u64::from('b')]);
}

/// "The server signals when there is a new key", and not when one is let go.
#[test]
fn it_signals_only_for_keys() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    let notification = world.listen();
    let signals = || world.server.signals(notification);
    world.press(USB, &[LEFT_SHIFT, RIGHT_ALT, CAPS_LOCK]);
    assert_eq!(signals(), 1);
    world.press(USB, &[A]);
    assert_eq!(signals(), 2);
    world.let_go(USB, &[A, LEFT_SHIFT, RIGHT_ALT, CAPS_LOCK]);
    assert_eq!(signals(), 2);
    world.press(USB + 1, &[0x52]);
    assert_eq!(signals(), 3);
}

/// "Whoever may connect can also type." That gives nobody the keys of the others.
#[test]
fn a_driver_gets_no_keys() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    world.press(USB, &[A]);
    let not_allowed = Err(Failure::Error(Error::NotAllowed));
    let next = world.server.client(USB).ask(Request::NextKey);
    assert_eq!(next, not_allowed);
    world.listen();
    let next = world.server.client(USB).ask(Request::NextKey);
    assert_eq!(next, not_allowed);
    // There is one listener, also if the other one is a driver.
    let notification = world.server.notification();
    let second = world
        .server
        .client(USB)
        .ask(Request::Listen { notification });
    assert_eq!(second, Err(Failure::Error(Error::LimitReached)));
    assert_eq!(world.keys(), numbers("a"));
    // The listener can type too, and gets its own keys.
    world.press(SCREEN, &[LEFT_SHIFT, A]);
    assert_eq!(world.keys(), [u64::from('A') | SHIFT]);
}

/// "If the caller ends, all its keys count as let go, and its Caps Lock is off." The next one
/// takes its place, and must find nothing there.
#[test]
fn a_driver_ends_while_keys_are_held() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    world.listen();
    for number in 0..3 * MOST {
        let driver = USB + number;
        world.press(driver, &[A]);
        assert_eq!(world.keys(), numbers("a"), "{number}");
        world.press(driver, &[LEFT_SHIFT, RIGHT_CTRL, LEFT_ALT, RIGHT_ALT]);
        world.press(driver, &[CAPS_LOCK, A]);
        let expected = u64::from('a') | SHIFT | CTRL | ALT;
        assert_eq!(world.keys(), [expected], "{number}");
        world.end(&[driver]);
        assert_eq!(watched(&root), [SCREEN]);
        assert_eq!(world.keys(), []);
    }
}

/// The others keep what they hold down.
#[test]
fn others_do_not_notice_the_end_of_a_driver() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    world.listen();
    let drivers: Vec<u64> = (USB..USB + MOST).collect();
    for driver in &drivers {
        world.press(*driver, &[LEFT_SHIFT]);
    }
    for (count, driver) in drivers.iter().enumerate() {
        world.end(&[*driver]);
        for other in &drivers[count + 1..] {
            world.press(*other, &[A]);
            assert_eq!(world.keys(), [u64::from('A') | SHIFT]);
        }
    }
    world.press(USB + 50, &[A]);
    assert_eq!(world.keys(), numbers("a"));
}

/// Keys that a driver has sent before its end are not lost.
#[test]
fn keys_stay_after_the_end_of_a_driver() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    world.listen();
    world.press(USB, &[A, 0x05]);
    world.end(&[USB]);
    assert_eq!(world.keys(), numbers("ab"));
}

/// "The server remembers up to 8 callers. … There are 8 other callers: `LimitReached`."
#[test]
fn nine_drivers() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    world.listen();
    let ninth = USB + MOST;
    for driver in USB..ninth {
        world.press(driver, &[A]);
    }
    assert_eq!(world.keys(), numbers("aaaaaaaa"));
    for (usage, is_down) in [(A, true), (A, false), (LEFT_SHIFT, true), (0, true)] {
        assert_eq!(world.key(ninth, usage, is_down), LIMIT_REACHED, "{usage}");
    }
    assert_eq!(world.keys(), []);
    let mut expected: Vec<u64> = (USB..ninth).collect();
    expected.insert(0, SCREEN);
    assert_eq!(watched(&root), expected);
    // The eight notice nothing, and the PS/2 keyboard and the listener do not count.
    for driver in USB..ninth {
        world.press(driver, &[0x05]);
    }
    world.send(&[0x2e]);
    assert_eq!(world.keys(), numbers("bbbbbbbbc"));
    // It gets the first place that is free.
    world.end(&[USB + 3]);
    world.press(ninth, &[A]);
    assert_eq!(world.keys(), numbers("a"));
    assert_eq!(world.key(ninth + 1, A, true), LIMIT_REACHED);
}

/// All end at once, and the server hears of it with one signal.
#[test]
fn all_drivers_end_at_once() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    world.listen();
    for round in 0..3 {
        let first = USB + round * MOST;
        let drivers: Vec<u64> = (first..first + MOST).collect();
        for driver in &drivers {
            world.press(*driver, &[A]);
            world.press(*driver, &[LEFT_SHIFT, CAPS_LOCK]);
        }
        assert_eq!(world.keys(), numbers("aaaaaaaa"));
        world.end(&drivers);
        assert_eq!(watched(&root), [SCREEN]);
    }
}

/// A request can arrive after its sender has ended. The page does not say what it does. It must
/// not use up a place for ever, because nobody tells the server of this end again.
#[test]
fn drivers_that_have_ended_use_up_no_place() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    world.listen();
    for driver in USB..USB + 2 * MOST {
        world.end(&[driver]);
        let _ = world.key(driver, LEFT_SHIFT, true);
        world.server.signal(1);
    }
    for driver in USB + 100..USB + 100 + MOST {
        world.press(driver, &[A]);
    }
    assert_eq!(world.keys(), numbers("aaaaaaaa"));
}

/// The same program can have both roles, in any order. Its end ends both.
#[test]
fn one_program_listens_and_types() {
    for types_first in [false, true] {
        let root = StandIn::root();
        let world = World::new(&root, Layout::Us, true);
        if types_first {
            world.press(SCREEN, &[LEFT_SHIFT]);
        }
        let notification = world.listen();
        world.press(SCREEN, &[LEFT_SHIFT, A]);
        assert_eq!(world.keys(), [u64::from('A') | SHIFT]);
        assert_eq!(watched(&root), [SCREEN]);
        world.end(&[SCREEN]);
        assert_eq!(watched(&root), []);
        assert_eq!(world.server.held(notification), 0);
        // All 8 places are free.
        for driver in USB..USB + MOST {
            world.press(driver, &[A]);
        }
        assert_eq!(world.key(USB + MOST, A, true), LIMIT_REACHED);
    }
}

/// The end of the listener changes nothing for the drivers.
#[test]
fn the_listener_ends() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    let notification = world.listen();
    world.press(USB, &[LEFT_SHIFT]);
    world.end(&[SCREEN]);
    assert_eq!(world.server.held(notification), 0);
    world.press(USB, &[A]);
    let next = SCREEN + 1;
    let notification = world.server.notification();
    let listen = Request::Listen { notification };
    assert_eq!(world.server.client(next).ask(listen), Ok(Answer::Listen));
    let key = Key::from_number(u64::from('A') | SHIFT);
    let answer = world.server.client(next).ask(Request::NextKey);
    assert_eq!(answer, Ok(Answer::NextKey { key }));
}

/// "On a computer without the old PS/2 controller, the server goes on with USB keyboards alone."
#[test]
fn a_computer_without_the_old_chip() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Fr, false);
    let notification = world.listen();
    world.press(USB, &[A, LEFT_SHIFT, 0x1e]);
    assert_eq!(world.server.signals(notification), 3);
    assert_eq!(world.keys(), [u64::from('q'), u64::from('1') | SHIFT]);
    // Any signal makes it look at the chip, where every port reads as 0xff.
    world.server.signal(1);
    world.end(&[USB]);
    world.press(USB + 1, &[A]);
    assert_eq!(world.keys(), numbers("q"));
}

/// The errors of the page, in their order. A refused request changes nothing.
#[test]
fn the_errors_and_their_order() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    world.listen();
    let ask = |driver, words| {
        let answer = world
            .server
            .message(driver, Message::request(NUMBER, 18, words));
        answer.unwrap()
    };
    let wrong = |argument| Error::InvalidArgument(argument).encode();
    for driver in USB..USB + 20 {
        assert_eq!(ask(driver, [256, 2, 0, 0]), wrong(Argument::Word1));
        assert_eq!(ask(driver, [0x104, 1, 0, 0]), wrong(Argument::Word1));
        assert_eq!(ask(driver, [4, 2, 0, 0]), wrong(Argument::Word2));
        assert_eq!(ask(driver, [256, 2, 1, 0]), wrong(Argument::Unused));
        assert_eq!(ask(driver, [4, 1, 0, 1]), wrong(Argument::Unused));
    }
    assert_eq!(world.keys(), []);
    // They have not used up a place.
    for driver in USB + 20..USB + 20 + MOST {
        assert_eq!(ask(driver, [4, 1, 0, 0]), Message::success([0; 4]));
    }
    // Wrong words count before the limit.
    let ninth = USB + 50;
    assert_eq!(ask(ninth, [256, 0, 0, 0]), wrong(Argument::Word1));
    assert_eq!(ask(ninth, [4, 2, 0, 0]), wrong(Argument::Word2));
    assert_eq!(ask(ninth, [4, 1, 0, 0]), Error::LimitReached.encode());
    assert_eq!(world.keys(), numbers("aaaaaaaa"));
}
