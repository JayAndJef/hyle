//! Every key of the page gives the same as on a PS/2 keyboard.
//!
//! The table says which codes a PS/2 keyboard sends for a key of a USB keyboard. It was written
//! by hand from what is printed on the keys, and both specifications.

use super::*;

/// The numbers of the keys with their codes in scancode set 1. `0xe000` means that the byte 0xe0
/// comes first.
pub const KEYS: [(u8, u16); 96] = [
    // The letters, as on an American keyboard.
    (0x04, 0x1e),
    (0x05, 0x30),
    (0x06, 0x2e),
    (0x07, 0x20),
    (0x08, 0x12),
    (0x09, 0x21),
    (0x0a, 0x22),
    (0x0b, 0x23),
    (0x0c, 0x17),
    (0x0d, 0x24),
    (0x0e, 0x25),
    (0x0f, 0x26),
    (0x10, 0x32),
    (0x11, 0x31),
    (0x12, 0x18),
    (0x13, 0x19),
    (0x14, 0x10),
    (0x15, 0x13),
    (0x16, 0x1f),
    (0x17, 0x14),
    (0x18, 0x16),
    (0x19, 0x2f),
    (0x1a, 0x11),
    (0x1b, 0x2d),
    (0x1c, 0x15),
    (0x1d, 0x2c),
    // 1 to 9, and 0.
    (0x1e, 0x02),
    (0x1f, 0x03),
    (0x20, 0x04),
    (0x21, 0x05),
    (0x22, 0x06),
    (0x23, 0x07),
    (0x24, 0x08),
    (0x25, 0x09),
    (0x26, 0x0a),
    (0x27, 0x0b),
    // Enter, Escape, Backspace, Tab and the space.
    (0x28, 0x1c),
    (0x29, 0x01),
    (0x2a, 0x0e),
    (0x2b, 0x0f),
    (0x2c, 0x39),
    // `-`, `=`, `[`, `]` and `\`.
    (0x2d, 0x0c),
    (0x2e, 0x0d),
    (0x2f, 0x1a),
    (0x30, 0x1b),
    (0x31, 0x2b),
    // The key left of Enter on keyboards that are not American. No keyboard has it together with
    // the one before, and a PS/2 keyboard sends the same code for both.
    (0x32, 0x2b),
    // `;`, `'`, the one left of 1, `,`, `.` and `/`.
    (0x33, 0x27),
    (0x34, 0x28),
    (0x35, 0x29),
    (0x36, 0x33),
    (0x37, 0x34),
    (0x38, 0x35),
    // F1 to F12.
    (0x3a, 0x3b),
    (0x3b, 0x3c),
    (0x3c, 0x3d),
    (0x3d, 0x3e),
    (0x3e, 0x3f),
    (0x3f, 0x40),
    (0x40, 0x41),
    (0x41, 0x42),
    (0x42, 0x43),
    (0x43, 0x44),
    (0x44, 0x57),
    (0x45, 0x58),
    // Insert, Home, Page Up, Delete, End and Page Down.
    (0x49, 0xe052),
    (0x4a, 0xe047),
    (0x4b, 0xe049),
    (0x4c, 0xe053),
    (0x4d, 0xe04f),
    (0x4e, 0xe051),
    // Right, Left, Down and Up.
    (0x4f, 0xe04d),
    (0x50, 0xe04b),
    (0x51, 0xe050),
    (0x52, 0xe048),
    // The number block: `/`, `*`, `-`, `+`, Enter, 1 to 9, 0 and `.`.
    (0x54, 0xe035),
    (0x55, 0x37),
    (0x56, 0x4a),
    (0x57, 0x4e),
    (0x58, 0xe01c),
    (0x59, 0x4f),
    (0x5a, 0x50),
    (0x5b, 0x51),
    (0x5c, 0x4b),
    (0x5d, 0x4c),
    (0x5e, 0x4d),
    (0x5f, 0x47),
    (0x60, 0x48),
    (0x61, 0x49),
    (0x62, 0x52),
    (0x63, 0x53),
    // The key right of the left Shift, which American keyboards do not have.
    (0x64, 0x56),
    // Print Screen, Scroll Lock, Num Lock, and the one for a menu. They give nothing.
    (0x46, 0xe037),
    (0x47, 0x46),
    (0x53, 0x45),
    (0x65, 0xe05d),
];

/// The same for the keys that can be held down, and Caps Lock.
pub const HELD: [(u8, u16); 9] = [
    (LEFT_CTRL, 0x1d),
    (LEFT_SHIFT, 0x2a),
    (LEFT_ALT, 0x38),
    (LEFT_WINDOWS, 0xe05b),
    (RIGHT_CTRL, 0xe01d),
    (RIGHT_SHIFT, 0x36),
    (RIGHT_ALT, 0xe038),
    (RIGHT_WINDOWS, 0xe05c),
    (CAPS_LOCK, 0x3a),
];

/// Returns what a PS/2 keyboard sends for a key.
pub fn bytes(usage: u8, is_down: bool) -> Vec<u8> {
    let mut all = KEYS.iter().chain(&HELD);
    let (_, code) = all.find(|(number, _)| *number == usage).unwrap();
    let [first, second] = code.to_be_bytes();
    let second = if is_down { second } else { second | 0x80 };
    let first = (first != 0).then_some(first);
    first.into_iter().chain([second]).collect()
}

/// What is held down while the keys are pressed. Caps Lock is let go again at once.
const TOGETHER: [&[u8]; 16] = [
    &[],
    &[LEFT_SHIFT],
    &[RIGHT_SHIFT],
    &[LEFT_CTRL],
    &[RIGHT_CTRL],
    &[LEFT_ALT],
    &[RIGHT_ALT],
    &[LEFT_WINDOWS],
    &[RIGHT_WINDOWS],
    &[CAPS_LOCK],
    &[CAPS_LOCK, LEFT_SHIFT],
    &[CAPS_LOCK, RIGHT_ALT],
    &[RIGHT_ALT, LEFT_SHIFT],
    &[RIGHT_ALT, LEFT_ALT],
    &[LEFT_CTRL, LEFT_ALT],
    &[LEFT_CTRL, RIGHT_SHIFT, RIGHT_ALT],
];

/// "All of them have the same layout", and the number "names the place on the keyboard, and the
/// layout makes a character of it".
#[test]
fn every_key_gives_the_same_as_on_a_ps2_keyboard() {
    for layout in Layout::ALL {
        for held in TOGETHER {
            let root = StandIn::root();
            // Two servers, so that nothing of one keyboard can help the other.
            let old = World::new(&root, layout, true);
            let new = World::new(&root, layout, true);
            old.listen();
            new.listen();
            for usage in held {
                old.send(&bytes(*usage, true));
                new.press(USB, &[*usage]);
                if *usage == CAPS_LOCK {
                    old.send(&bytes(*usage, false));
                    new.let_go(USB, &[*usage]);
                }
            }
            let mut count = 0;
            for (usage, _) in KEYS {
                old.send(&bytes(usage, true));
                new.press(USB, &[usage]);
                let (expected, found) = (old.keys(), new.keys());
                assert_eq!(found, expected, "{layout:?} {held:x?} {usage:#x}");
                count += found.len();
                old.send(&bytes(usage, false));
                new.let_go(USB, &[usage]);
                assert_eq!(new.keys(), [], "{layout:?} {held:x?} {usage:#x}");
            }
            // All but the last four, and the one that American keyboards do not have.
            assert!((91..=92).contains(&count), "{layout:?} {held:x?} {count}");
        }
    }
}

/// A few of them by hand, in case both servers make the same mistake.
#[test]
fn some_keys_of_each_layout() {
    // `a`, `y`, `[`, both keys for `\`, `;`, and the one right of the left Shift.
    let usages = [0x04, 0x1c, 0x2f, 0x31, 0x32, 0x33, 0x64];
    for (layout, text) in [
        (Layout::Uk, "ay[##;\\"),
        (Layout::De, "azü##ö<"),
        (Layout::Fr, "qy^**m<"),
    ] {
        let root = StandIn::root();
        let world = World::new(&root, layout, true);
        world.listen();
        world.press(USB, &usages);
        assert_eq!(world.keys(), numbers(text), "{layout:?}");
    }
    let root = StandIn::root();
    let world = World::new(&root, Layout::De, true);
    world.listen();
    // AltGr and `q`, and Alt and `q`.
    world.press(USB, &[RIGHT_ALT, 0x14]);
    world.let_go(USB, &[0x14, RIGHT_ALT]);
    world.press(USB, &[LEFT_ALT, 0x14]);
    assert_eq!(world.keys(), [u64::from('@'), u64::from('q') | ALT]);
}

/// "Four keys use the characters that they have in ASCII", "The keys of the number block give
/// what is printed on them", and the table of the page.
#[test]
fn the_keys_that_no_layout_changes() {
    let expected: Vec<u64> = [10, 27, 8, 9, 32]
        .into_iter()
        .chain(0x11_0011..=0x11_001c)
        .chain([0x11_0009, 0x11_0005, 0x11_0007, 0x11_000a, 0x11_0006])
        .chain([0x11_0008, 0x11_0004, 0x11_0003, 0x11_0002, 0x11_0001])
        .chain(numbers("/*-+\n1234567890."))
        .collect();
    let usages: Vec<u8> = (0x28..=0x2c)
        .chain(0x3a..=0x45)
        .chain(0x49..=0x52)
        .chain(0x54..=0x63)
        .collect();
    for layout in Layout::ALL {
        let root = StandIn::root();
        let world = World::new(&root, layout, true);
        world.listen();
        world.press(USB, &usages);
        assert_eq!(world.keys(), expected, "{layout:?}");
    }
}

/// "A number that this page has no key for is ignored", which is no error. Nobody hears of it
/// either, and it changes nothing for the keys after it.
#[test]
fn numbers_without_a_key() {
    let mut has_key = [false; 256];
    // The last four of the table give nothing.
    for (usage, _) in &KEYS[..KEYS.len() - 4] {
        has_key[usize::from(*usage)] = true;
    }
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    let notification = world.listen();
    let others = (0..=u8::MAX).filter(|usage| !has_key[usize::from(*usage)]);
    let others: Vec<u8> = others.collect();
    // 0 to 3, Caps Lock, Print Screen, Scroll Lock, Pause, Num Lock, and from 0x65 on.
    assert_eq!(others.len(), 4 + 1 + 3 + 1 + 155);
    for usage in others {
        world.press(USB, &[usage, usage]);
        world.let_go(USB, &[usage]);
        if usage == CAPS_LOCK {
            world.press(USB, &[usage]);
            world.let_go(USB, &[usage]);
        }
        assert_eq!(world.server.signals(notification), 1, "{usage:#x}");
        assert_eq!(world.keys(), [], "{usage:#x}");
    }
    world.press(USB, &[A, 0x5f]);
    assert_eq!(world.keys(), numbers("a7"));
}

/// "A key that is pressed again without being let go counts as held down, like the repetitions
/// of a PS/2 keyboard."
#[test]
fn a_key_that_is_held_down_comes_again() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    let notification = world.listen();
    world.press(USB, &[A; 5]);
    assert_eq!(world.server.signals(notification), 6);
    assert_eq!(world.keys(), numbers("aaaaa"));
    // Up, and one that is held down together with another key.
    world.press(USB, &[0x52, 0x52, LEFT_SHIFT, A, A]);
    let shifted = u64::from('A') | SHIFT;
    assert_eq!(world.keys(), [0x11_0001, 0x11_0001, shifted, shifted]);
}

/// "Caps Lock changes only once until it is let go."
#[test]
fn caps_lock_changes_once_until_it_is_let_go() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    world.listen();
    world.press(USB, &[CAPS_LOCK, A, CAPS_LOCK, A, CAPS_LOCK, CAPS_LOCK, A]);
    world.let_go(USB, &[CAPS_LOCK]);
    world.press(USB, &[A, CAPS_LOCK, A, CAPS_LOCK, A]);
    assert_eq!(world.keys(), numbers("AAAAaa"));
}

/// "The end of a key that was not pressed" is ignored, and is no error.
#[test]
fn letting_go_what_was_not_pressed() {
    let root = StandIn::root();
    let world = World::new(&root, Layout::Us, true);
    let notification = world.listen();
    let all: Vec<u8> = (0..=u8::MAX).collect();
    world.let_go(USB, &all);
    assert_eq!(world.server.signals(notification), 1);
    world.press(USB, &[A]);
    // The other Shift key was not pressed, so this one counts further on.
    world.press(USB, &[LEFT_SHIFT]);
    world.let_go(USB, &[RIGHT_SHIFT, RIGHT_CTRL, CAPS_LOCK]);
    world.press(USB, &[A]);
    world.let_go(USB, &[LEFT_SHIFT, LEFT_SHIFT]);
    world.press(USB, &[A]);
    let shifted = u64::from('A') | SHIFT;
    assert_eq!(world.keys(), [u64::from('a'), shifted, u64::from('a')]);
}
