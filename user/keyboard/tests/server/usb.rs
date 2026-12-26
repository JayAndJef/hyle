//! Keys that the drivers for USB report with `key`.

use proptest::prelude::*;
use protocol::keyboard::{MAX_CALLERS, MAX_KEYS, NUMBER};
use protocol::{Argument, Error, Message, ProgramNumber};

use super::keys::{ALT, CTRL, SHIFT, keys_with, up};
use super::*;

/// The keys that have the same place on both kinds of keyboards: the number of USB, and the code
/// in scancode set 1. They are written out by hand from the two specifications.
const SAME: [(u8, &[u8]); 106] = [
    // The letters, from A on.
    (0x04, &[0x1e]),
    (0x05, &[0x30]),
    (0x06, &[0x2e]),
    (0x07, &[0x20]),
    (0x08, &[0x12]),
    (0x09, &[0x21]),
    (0x0a, &[0x22]),
    (0x0b, &[0x23]),
    (0x0c, &[0x17]),
    (0x0d, &[0x24]),
    (0x0e, &[0x25]),
    (0x0f, &[0x26]),
    (0x10, &[0x32]),
    (0x11, &[0x31]),
    (0x12, &[0x18]),
    (0x13, &[0x19]),
    (0x14, &[0x10]),
    (0x15, &[0x13]),
    (0x16, &[0x1f]),
    (0x17, &[0x14]),
    (0x18, &[0x16]),
    (0x19, &[0x2f]),
    (0x1a, &[0x11]),
    (0x1b, &[0x2d]),
    (0x1c, &[0x15]),
    (0x1d, &[0x2c]),
    // 1 to 9 and 0.
    (0x1e, &[0x02]),
    (0x1f, &[0x03]),
    (0x20, &[0x04]),
    (0x21, &[0x05]),
    (0x22, &[0x06]),
    (0x23, &[0x07]),
    (0x24, &[0x08]),
    (0x25, &[0x09]),
    (0x26, &[0x0a]),
    (0x27, &[0x0b]),
    // Enter, Escape, Backspace, Tab and the space bar.
    (0x28, &[0x1c]),
    (0x29, &[0x01]),
    (0x2a, &[0x0e]),
    (0x2b, &[0x0f]),
    (0x2c, &[0x39]),
    // - = [ ] \
    (0x2d, &[0x0c]),
    (0x2e, &[0x0d]),
    (0x2f, &[0x1a]),
    (0x30, &[0x1b]),
    (0x31, &[0x2b]),
    // The one left of Enter on European keyboards, which PS/2 does not tell from the last one.
    (0x32, &[0x2b]),
    // ; ' ` , . /
    (0x33, &[0x27]),
    (0x34, &[0x28]),
    (0x35, &[0x29]),
    (0x36, &[0x33]),
    (0x37, &[0x34]),
    (0x38, &[0x35]),
    (0x39, &[0x3a]),
    // F1 to F12.
    (0x3a, &[0x3b]),
    (0x3b, &[0x3c]),
    (0x3c, &[0x3d]),
    (0x3d, &[0x3e]),
    (0x3e, &[0x3f]),
    (0x3f, &[0x40]),
    (0x40, &[0x41]),
    (0x41, &[0x42]),
    (0x42, &[0x43]),
    (0x43, &[0x44]),
    (0x44, &[0x57]),
    (0x45, &[0x58]),
    // Print, Scroll Lock and Pause, which give nothing.
    (0x46, &[0xe0, 0x37]),
    (0x47, &[0x46]),
    // Insert, Home, Page Up, Delete, End and Page Down.
    (0x49, &[0xe0, 0x52]),
    (0x4a, &[0xe0, 0x47]),
    (0x4b, &[0xe0, 0x49]),
    (0x4c, &[0xe0, 0x53]),
    (0x4d, &[0xe0, 0x4f]),
    (0x4e, &[0xe0, 0x51]),
    // Right, Left, Down and Up.
    (0x4f, &[0xe0, 0x4d]),
    (0x50, &[0xe0, 0x4b]),
    (0x51, &[0xe0, 0x50]),
    (0x52, &[0xe0, 0x48]),
    // The number block: Num Lock, / * - + Enter, 1 to 9, 0 and the point.
    (0x53, &[0x45]),
    (0x54, &[0xe0, 0x35]),
    (0x55, &[0x37]),
    (0x56, &[0x4a]),
    (0x57, &[0x4e]),
    (0x58, &[0xe0, 0x1c]),
    (0x59, &[0x4f]),
    (0x5a, &[0x50]),
    (0x5b, &[0x51]),
    (0x5c, &[0x4b]),
    (0x5d, &[0x4c]),
    (0x5e, &[0x4d]),
    (0x5f, &[0x47]),
    (0x60, &[0x48]),
    (0x61, &[0x49]),
    (0x62, &[0x52]),
    (0x63, &[0x53]),
    // The one right of the left Shift on European keyboards, and the one for a menu.
    (0x64, &[0x56]),
    (0x65, &[0xe0, 0x5d]),
    // Ctrl, Shift, Alt and Windows, on the left and on the right.
    (0xe0, &[0x1d]),
    (0xe1, &[0x2a]),
    (0xe2, &[0x38]),
    (0xe3, &[0xe0, 0x5b]),
    (0xe4, &[0xe0, 0x1d]),
    (0xe5, &[0x36]),
    (0xe6, &[0xe0, 0x38]),
    (0xe7, &[0xe0, 0x5c]),
    // Pause has no code that a keyboard repeats or lets go.
    (0x48, &[]),
];

const A: u8 = 0x04;
const B: u8 = 0x05;
const CAPS_LOCK: u8 = 0x39;
const LEFT_CTRL: u8 = 0xe0;
const LEFT_SHIFT: u8 = 0xe1;
const LEFT_ALT: u8 = 0xe2;
const RIGHT_ALT: u8 = 0xe6;

/// Reports what has happened to a key.
fn key<C: RootCalls>(server: &Tested<C>, caller: u64, usage: u8, is_down: bool) {
    let answer = server.client(caller).ask(Request::Key { usage, is_down });
    assert_eq!(answer, Ok(Answer::Key));
}

/// Presses a key and lets it go.
fn press<C: RootCalls>(server: &Tested<C>, caller: u64, usage: u8) {
    key(server, caller, usage, true);
    key(server, caller, usage, false);
}

/// Returns the keys of a new server after these steps on a USB keyboard.
fn from_usb(layout: Layout, steps: &[(u8, bool)]) -> Vec<u64> {
    let root = StandIn::root();
    let server = start_with(&root, &Imitation::ready(), layout);
    listen(&server, 12);
    for (usage, is_down) in steps {
        key(&server, 20, *usage, *is_down);
    }
    all_keys(&server, 12)
}

/// The programs that the server watches.
fn watched(root: &StandIn<RootStandIn>) -> Vec<u64> {
    let watched = root.server().watched(ProgramNumber::new(SERVER).unwrap());
    watched.into_iter().map(ProgramNumber::get).collect()
}

const fn refused<A>(error: Error) -> Result<A, Failure> {
    Err(Failure::Error(error))
}

/// Steps 6 to 8 of the example.
#[test]
fn the_example_of_the_page() {
    let root = StandIn::root();
    let server = start(&root, &Imitation::ready());
    let notification = listen(&server, 12);
    for usage in [LEFT_SHIFT, A] {
        let message = Message::request(NUMBER, 18, [usage.into(), 1, 0, 0]);
        let answer = server.message(20, message);
        assert_eq!(answer, Some(Message::success([0; 4])));
    }
    assert_eq!(server.signals(notification), 2);
    assert_eq!(all_keys(&server, 12), [0x1_0000_0041]);
}

/// With every layout, and with every key held down that changes others.
#[test]
fn every_key_gives_the_same_as_on_a_ps2_keyboard() {
    let mut numbers: Vec<u8> = SAME.iter().map(|(usage, _)| *usage).collect();
    numbers.sort_unstable();
    numbers.dedup();
    assert_eq!(numbers.len(), SAME.len());
    let code = |usage| SAME.iter().find(|(other, _)| *other == usage).unwrap().1;
    let mut count = 0;
    for layout in Layout::ALL {
        for held in [
            &[][..],
            &[LEFT_SHIFT],
            &[0xe5],
            &[LEFT_CTRL],
            &[0xe4],
            &[LEFT_ALT],
            &[RIGHT_ALT],
            &[RIGHT_ALT, LEFT_SHIFT],
            &[CAPS_LOCK],
            &[CAPS_LOCK, LEFT_SHIFT, LEFT_CTRL, LEFT_ALT],
        ] {
            for (usage, set_1) in SAME {
                // The end of the key that is held down counts too: the second `A` is as before.
                let first = held.iter().copied().chain([usage]);
                let let_go = held.iter().copied().chain([usage]);
                let steps: Vec<_> = first
                    .map(|usage| (usage, true))
                    .chain(let_go.map(|usage| (usage, false)))
                    .chain([(A, true)])
                    .collect();
                let mut bytes: Vec<u8> = held
                    .iter()
                    .flat_map(|usage| code(*usage))
                    .copied()
                    .collect();
                bytes.extend(set_1);
                bytes.extend(held.iter().flat_map(|usage| up(code(*usage))));
                if !set_1.is_empty() {
                    bytes.extend(up(set_1));
                }
                bytes.push(0x1e);
                let expected = keys_with(layout, &[&bytes]);
                let found = from_usb(layout, &steps);
                assert_eq!(found, expected, "{layout:?} {held:x?} {usage:#x}");
                count += found.len();
            }
        }
    }
    // Most keys give something.
    assert!(count > 6 * 10 * (106 + 80), "{count}");
}

#[test]
fn numbers_without_a_key_are_ignored() {
    let known: Vec<u8> = SAME.iter().map(|(usage, _)| *usage).collect();
    for usage in (0..=0xff).filter(|usage| !known.contains(usage)) {
        let steps = [
            (usage, true),
            (usage, true),
            (A, true),
            (usage, false),
            (A, true),
        ];
        assert_eq!(from_usb(Layout::Us, &steps), [0x61, 0x61], "{usage:#x}");
    }
}

#[test]
fn the_end_of_a_key_that_was_not_pressed_changes_nothing() {
    let all = 0..=0xff;
    let mut steps = vec![(LEFT_SHIFT, true)];
    steps.extend(
        all.filter(|usage| *usage != LEFT_SHIFT)
            .map(|usage| (usage, false)),
    );
    steps.push((A, true));
    assert_eq!(from_usb(Layout::Us, &steps), [0x41 | SHIFT]);
}

#[test]
fn a_key_that_is_held_down_comes_again_but_caps_lock_changes_once() {
    assert_eq!(from_usb(Layout::Us, &[(A, true); 4]), [0x61; 4]);
    let (lock, a) = ((CAPS_LOCK, true), (A, true));
    let steps = [lock, a, lock, a, (CAPS_LOCK, false), a, lock, a];
    assert_eq!(from_usb(Layout::Us, &steps), [0x41, 0x41, 0x41, 0x61]);
}

#[test]
fn each_keyboard_counts_for_itself() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    listen(&server, 12);
    // Shift on the PS/2 keyboard, Ctrl on one for USB, and Caps Lock on another one.
    chip.send(&[0x2a]);
    run(&server, &chip);
    key(&server, 20, LEFT_CTRL, true);
    press(&server, 21, CAPS_LOCK);
    let everywhere = || {
        chip.send(&[0x1e]);
        run(&server, &chip);
        for caller in [20, 21, 22] {
            press(&server, caller, A);
        }
        all_keys(&server, 12)
    };
    assert_eq!(everywhere(), [0x41 | SHIFT, 0x61 | CTRL, 0x41, 0x61]);
    // The end of a key counts only there too.
    for caller in [21, 22] {
        for usage in [LEFT_CTRL, LEFT_SHIFT, CAPS_LOCK] {
            key(&server, caller, usage, false);
        }
    }
    chip.send(&[0x9d]);
    run(&server, &chip);
    assert_eq!(everywhere(), [0x41 | SHIFT, 0x61 | CTRL, 0x41, 0x61]);
}

#[test]
fn all_keyboards_have_the_same_layout() {
    let root = StandIn::root();
    let server = start_with(&root, &Imitation::ready(), Layout::De);
    listen(&server, 12);
    for caller in [20, 21] {
        press(&server, caller, 0x1c);
        key(&server, caller, RIGHT_ALT, true);
        press(&server, caller, 0x14);
    }
    let expected = ['z', '@', 'z', '@'].map(u64::from);
    assert_eq!(all_keys(&server, 12), expected);
}

#[test]
fn the_end_of_a_caller_lets_all_its_keys_go() {
    let root = StandIn::root();
    let server = start(&root, &Imitation::ready());
    listen(&server, 12);
    for caller in [20, 21] {
        for usage in [LEFT_SHIFT, LEFT_ALT, CAPS_LOCK] {
            key(&server, caller, usage, true);
        }
    }
    assert_eq!(watched(&root), [12, 20, 21]);
    root.end(20);
    server.signal(1);
    assert_eq!(watched(&root), [12, 21]);
    // The number stands for a new driver of the same controller.
    press(&server, 22, A);
    press(&server, 21, A);
    assert_eq!(all_keys(&server, 12), [0x61, 0x61 | SHIFT | ALT]);
    let late = Request::Key {
        usage: A,
        is_down: true,
    };
    assert_eq!(server.client(20).ask(late), refused(Error::Gone));
    assert_eq!(all_keys(&server, 12), []);
}

#[test]
fn there_is_room_for_8_callers() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    listen(&server, 12);
    let last = 20 + u64::try_from(MAX_CALLERS).unwrap();
    for caller in 20..last {
        // Nothing comes from it, but the server knows the caller.
        key(&server, caller, LEFT_SHIFT, true);
    }
    for (usage, is_down) in [(A, true), (LEFT_SHIFT, false), (0, true)] {
        let request = Request::Key { usage, is_down };
        assert_eq!(
            server.client(last).ask(request),
            refused(Error::LimitReached)
        );
    }
    // A wrong argument counts before that.
    for (words, argument) in [
        ([4, 1, 0, 1], Argument::Unused),
        ([0x100, 2, 0, 0], Argument::Word1),
        ([4, 2, 0, 0], Argument::Word2),
    ] {
        let answer = server.message(last, Message::request(NUMBER, 18, words));
        assert_eq!(answer, Some(Error::InvalidArgument(argument).encode()));
    }
    // Those who are known go on, and so does the PS/2 keyboard.
    press(&server, 20, A);
    chip.send(&[0x1e]);
    run(&server, &chip);
    assert_eq!(all_keys(&server, 12), [0x41 | SHIFT, 0x61]);
    root.end(23);
    server.signal(1);
    press(&server, last, A);
    assert_eq!(all_keys(&server, 12), [0x61]);
}

#[test]
fn it_signals_only_for_keys() {
    let root = StandIn::root();
    let server = start(&root, &Imitation::ready());
    // Without a client, the keys wait.
    press(&server, 20, A);
    let notification = listen(&server, 12);
    assert_eq!(server.signals(notification), 1);
    for (usage, is_down, signals) in [
        (LEFT_SHIFT, true, 1),
        (B, true, 2),
        (B, true, 3),
        (B, false, 3),
        (0, true, 3),
        (0x46, true, 3),
        (LEFT_SHIFT, false, 3),
    ] {
        key(&server, 20, usage, is_down);
        assert_eq!(server.signals(notification), signals, "{usage:#x}");
    }
    assert_eq!(all_keys(&server, 12), [0x61, 0x42 | SHIFT, 0x42 | SHIFT]);
}

#[test]
fn all_keyboards_share_64_places() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    let notification = listen(&server, 12);
    chip.send(&[0x30; 4]);
    run(&server, &chip);
    let before = server.signals(notification);
    for _ in 0..MAX_KEYS {
        key(&server, 20, A, true);
    }
    // No signal for a key that is lost.
    let room = u32::try_from(MAX_KEYS - 4).unwrap();
    assert_eq!(
        u32::try_from(server.signals(notification) - before),
        Ok(room)
    );
    let mut expected = vec![0x62; 4];
    expected.resize(MAX_KEYS, 0x61);
    assert_eq!(all_keys(&server, 12), expected);
}

/// Without the chip, reading its ports gives only ones.
#[test]
fn it_works_without_a_ps2_controller() {
    let root = StandIn::root();
    let chip = Imitation::default();
    chip.machine().fault = Fault::Missing;
    assert_eq!(
        keyboard::set_up(&mut chip.clone()),
        Err(keyboard::Problem::Missing)
    );
    let server = start(&root, &chip);
    listen(&server, 12);
    press(&server, 20, A);
    server.signal(1);
    press(&server, 20, B);
    assert_eq!(all_keys(&server, 12), [0x61, 0x62]);
}

/// One program can be both, and the server must hear of its end in any case.
#[test]
fn the_client_can_also_type() {
    let root = StandIn::root();
    let server = start(&root, &Imitation::ready());
    key(&server, 12, LEFT_SHIFT, true);
    // This is no Notification.
    let notification = server.capability();
    let answer = server.client(12).ask(Request::Listen { notification });
    assert!(answer.is_err());
    assert_eq!(watched(&root), [12]);
    let notification = listen(&server, 12);
    press(&server, 12, A);
    assert_eq!(all_keys(&server, 12), [0x41 | SHIFT]);
    root.end(12);
    server.signal(1);
    assert_eq!((server.held(notification), watched(&root)), (0, vec![]));
    listen(&server, 13);
    press(&server, 14, A);
    assert_eq!(all_keys(&server, 13), [0x61]);
}

/// The Notification of a client is gone between the signal at the start and the move. Then the
/// server still has to hear of the end of a program that types, and of nobody else.
#[test]
fn a_client_without_its_notification_can_still_type() {
    // Here, `listen` moves the capability to the slot in which it has arrived. Making room there
    // deletes it, so the move fails. Nothing else can come between the two on paper.
    let arrived = SlotName::new(u32::MAX, 3);
    let root = StandIn::root();
    let calls = Root::with_calls(root.client(SERVER));
    let layout = Layout::default();
    let chip = Imitation::ready();
    let server = KeyboardServer::new(calls, root.notification(), arrived, chip, layout);
    let server: Tested<_> = StandIn::new(server.unwrap());

    key(&server, 12, LEFT_SHIFT, true);
    for client in [12, 13] {
        let notification = server.notification();
        let answer = server.client(client).ask(Request::Listen { notification });
        let expected = refused(Error::InvalidArgument(Argument::Capability));
        assert_eq!(answer, expected);
        // It is not one that `signal` has refused.
        assert_eq!(server.signals(notification), 1);
        assert_eq!(server.held(notification), 0);
        assert_eq!(watched(&root), [12], "after {client}");
    }
    root.end(12);
    server.signal(1);
    assert_eq!(watched(&root), []);
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, failure_persistence: None, ..ProptestConfig::default() })]

    /// The same keys on both kinds of keyboards, in any order, and also held down.
    #[test]
    fn both_kinds_of_keyboards_do_the_same(
        steps in prop::collection::vec((prop::sample::select(&SAME[..105]), any::<bool>()), 0..60),
        layout in prop::sample::select(&Layout::ALL[..]),
    ) {
        let from_usb = from_usb(layout, &steps.iter().map(|((usage, _), is_down)| (*usage, *is_down)).collect::<Vec<_>>());
        let bytes: Vec<Vec<u8>> = steps.iter().map(|((_, code), is_down)| {
            if *is_down { code.to_vec() } else { up(code) }
        }).collect();
        let bytes: Vec<&[u8]> = bytes.iter().map(Vec::as_slice).collect();
        prop_assert_eq!(from_usb, keys_with(layout, &bytes));
    }

    /// Any numbers from several callers, some of which end. Every key is one of the page.
    #[test]
    fn it_survives_random_numbers(
        steps in prop::collection::vec((20_u64..32, any::<u8>(), any::<bool>(), 0..20_u8), 0..200),
    ) {
        let root = StandIn::root();
        let server = start(&root, &Imitation::ready());
        listen(&server, 12);
        let mut callers = std::collections::BTreeSet::new();
        let mut ended = std::collections::BTreeSet::new();
        for (caller, usage, is_down, end) in steps {
            if end == 0 && ended.insert(caller) {
                root.end(caller);
                server.signal(1);
                callers.remove(&caller);
                continue;
            }
            let is_known = callers.contains(&caller);
            let expected = if !is_known && callers.len() == MAX_CALLERS {
                refused(Error::LimitReached)
            } else if ended.contains(&caller) {
                refused(Error::Gone)
            } else {
                callers.insert(caller);
                Ok(Answer::Key)
            };
            prop_assert_eq!(server.client(caller).ask(Request::Key { usage, is_down }), expected);
            while let Some(key) = next_key(&server, 12).unwrap() {
                prop_assert_eq!(Key::from_number(key.number()), Some(key));
            }
        }
    }
}
