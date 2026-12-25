//! Every key, as the page names it.

use proptest::prelude::*;
use protocol::keyboard::{KeyCode, Special};

use super::*;

/// The bits of a key.
pub const SHIFT: u64 = 1 << 32;
pub const CTRL: u64 = 1 << 33;
pub const ALT: u64 = 1 << 34;

/// The codes of the keys that are held down, in scancode set 1. Adding 0x80 to the last byte
/// means that the key is let go.
pub const LEFT_SHIFT: &[u8] = &[0x2a];
pub const RIGHT_SHIFT: &[u8] = &[0x36];
pub const LEFT_CTRL: &[u8] = &[0x1d];
pub const RIGHT_CTRL: &[u8] = &[0xe0, 0x1d];
pub const LEFT_ALT: &[u8] = &[0x38];
pub const RIGHT_ALT: &[u8] = &[0xe0, 0x38];
pub const CAPS_LOCK: &[u8] = &[0x3a];
const NUM_LOCK: &[u8] = &[0x45];

/// Rows of the American keyboard: the code of the first key, and the characters without and
/// with Shift.
const ROWS: [(u8, &str, &str); 5] = [
    (0x02, "1234567890-=", "!@#$%^&*()_+"),
    (0x10, "qwertyuiop[]", "QWERTYUIOP{}"),
    (0x1e, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
    (0x2b, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
    (0x39, " ", " "),
];

/// Keys that are the same with Shift.
pub const FIXED: [(&[u8], u64); 42] = [
    (&[0x01], 27),
    (&[0x0e], 8),
    (&[0x0f], 9),
    (&[0x1c], 10),
    // The number block.
    (&[0x37], '*' as u64),
    (&[0x47], '7' as u64),
    (&[0x48], '8' as u64),
    (&[0x49], '9' as u64),
    (&[0x4a], '-' as u64),
    (&[0x4b], '4' as u64),
    (&[0x4c], '5' as u64),
    (&[0x4d], '6' as u64),
    (&[0x4e], '+' as u64),
    (&[0x4f], '1' as u64),
    (&[0x50], '2' as u64),
    (&[0x51], '3' as u64),
    (&[0x52], '0' as u64),
    (&[0x53], '.' as u64),
    (&[0xe0, 0x1c], 10),
    (&[0xe0, 0x35], '/' as u64),
    // The numbers of the page.
    (&[0xe0, 0x48], 0x11_0001),
    (&[0xe0, 0x50], 0x11_0002),
    (&[0xe0, 0x4b], 0x11_0003),
    (&[0xe0, 0x4d], 0x11_0004),
    (&[0xe0, 0x47], 0x11_0005),
    (&[0xe0, 0x4f], 0x11_0006),
    (&[0xe0, 0x49], 0x11_0007),
    (&[0xe0, 0x51], 0x11_0008),
    (&[0xe0, 0x52], 0x11_0009),
    (&[0xe0, 0x53], 0x11_000a),
    (&[0x3b], 0x11_0011),
    (&[0x3c], 0x11_0012),
    (&[0x3d], 0x11_0013),
    (&[0x3e], 0x11_0014),
    (&[0x3f], 0x11_0015),
    (&[0x40], 0x11_0016),
    (&[0x41], 0x11_0017),
    (&[0x42], 0x11_0018),
    (&[0x43], 0x11_0019),
    (&[0x44], 0x11_001a),
    (&[0x57], 0x11_001b),
    (&[0x58], 0x11_001c),
];

/// A key of the keyboard.
#[derive(Clone, Debug)]
struct Cap {
    /// Its code when it is pressed.
    code: Vec<u8>,
    /// What it gives without Shift.
    plain: u64,
    /// What it gives with Shift.
    shifted: u64,
}

/// Returns every key that gives something.
fn caps() -> Vec<Cap> {
    let mut caps = Vec::new();
    for (first, plain, shifted) in ROWS {
        for ((code, plain), shifted) in (first..).zip(plain.chars()).zip(shifted.chars()) {
            caps.push(Cap {
                code: vec![code],
                plain: u64::from(plain),
                shifted: u64::from(shifted),
            });
        }
    }
    for (code, key) in FIXED {
        caps.push(Cap {
            code: code.to_vec(),
            plain: key,
            shifted: key,
        });
    }
    caps
}

/// Returns the bytes for letting a key go.
pub fn up(code: &[u8]) -> Vec<u8> {
    let mut code = code.to_vec();
    *code.last_mut().unwrap() |= 0x80;
    code
}

/// Sends bytes to a new server, and returns the numbers of the keys.
fn keys(parts: &[&[u8]]) -> Vec<u64> {
    keys_with(Layout::default(), parts)
}

/// Does the same with any layout.
pub fn keys_with(layout: Layout, parts: &[&[u8]]) -> Vec<u64> {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start_with(&root, &chip, layout);
    listen(&server, 12);
    let mut keys = Vec::new();
    for part in parts {
        chip.send(part);
        run(&server, &chip);
        // Soon enough that none is lost.
        keys.extend(all_keys(&server, 12));
    }
    keys
}

#[test]
fn every_key_has_its_number() {
    let caps = caps();
    assert_eq!(caps.len(), 12 + 12 + 12 + 11 + 1 + 42);
    for Cap {
        code,
        plain,
        shifted,
    } in caps
    {
        assert_eq!(keys(&[&code, &up(&code)]), [plain], "{code:x?}");
        for shift in [LEFT_SHIFT, RIGHT_SHIFT] {
            // After Shift is let go, it is as before.
            let found = keys(&[shift, &code, &up(shift), &code]);
            assert_eq!(found, [shifted | SHIFT, plain], "{code:x?}");
        }
        for (held, bit) in [
            (LEFT_CTRL, CTRL),
            (RIGHT_CTRL, CTRL),
            (LEFT_ALT, ALT),
            (RIGHT_ALT, ALT),
        ] {
            // They do not change the character.
            let found = keys(&[held, &code, &up(held), &code]);
            assert_eq!(found, [plain | bit, plain], "{code:x?} {held:x?}");
        }
        let all = keys(&[LEFT_SHIFT, RIGHT_CTRL, LEFT_ALT, &code]);
        assert_eq!(all, [shifted | SHIFT | CTRL | ALT], "{code:x?}");
    }
}

#[test]
fn caps_lock_changes_only_letters() {
    for Cap {
        code,
        plain,
        shifted,
    } in caps()
    {
        let is_letter = u8::try_from(plain).is_ok_and(|byte| byte.is_ascii_alphabetic());
        let (locked, both) = if is_letter {
            (shifted, plain)
        } else {
            (plain, shifted)
        };
        let lock = [CAPS_LOCK, &up(CAPS_LOCK)].concat();
        let found = keys(&[
            &lock,
            &code,
            LEFT_SHIFT,
            &code,
            &up(LEFT_SHIFT),
            &lock,
            &code,
        ]);
        assert_eq!(found, [locked, both | SHIFT, plain], "{code:x?}");
    }
}

/// A keyboard sends the code again and again while the key is held down.
#[test]
fn caps_lock_changes_once_until_it_is_let_go() {
    let a: &[u8] = &[0x1e];
    let release = up(CAPS_LOCK);
    let found = keys(&[
        CAPS_LOCK, a, CAPS_LOCK, a, CAPS_LOCK, a, &release, a, CAPS_LOCK, a,
    ]);
    assert_eq!(found, [0x41, 0x41, 0x41, 0x41, 0x61]);
}

/// The examples of the page in "Keys".
#[test]
fn ctrl_keeps_the_letter() {
    let c: &[u8] = &[0x2e];
    assert_eq!(keys(&[LEFT_CTRL, c]), [0x2_0000_0063]);
    assert_eq!(keys(&[CAPS_LOCK, LEFT_CTRL, c]), [0x2_0000_0043]);
    assert_eq!(keys(&[LEFT_SHIFT, &[0x1e]]), [0x1_0000_0041]);
}

/// Letting go one of two keys that mean the same changes nothing.
#[test]
fn both_keys_can_be_held_down() {
    let a: &[u8] = &[0x1e];
    for (left, right, held) in [
        (LEFT_SHIFT, RIGHT_SHIFT, u64::from('A') | SHIFT),
        (LEFT_CTRL, RIGHT_CTRL, u64::from('a') | CTRL),
        (LEFT_ALT, RIGHT_ALT, u64::from('a') | ALT),
    ] {
        for (first, second) in [(left, right), (right, left)] {
            let found = keys(&[left, right, a, &up(first), a, &up(second), a]);
            assert_eq!(found, [held, held, u64::from('a')]);
        }
    }
}

/// The number block always gives numbers.
#[test]
fn num_lock_does_nothing() {
    let seven: &[u8] = &[0x47];
    let lock = [NUM_LOCK, &up(NUM_LOCK)].concat();
    let found = keys(&[seven, &lock, seven, &lock, seven, LEFT_SHIFT, seven]);
    let plain = u64::from('7');
    assert_eq!(found, [plain, plain, plain, plain | SHIFT]);
}

#[test]
fn other_keys_give_nothing() {
    let pause: &[u8] = &[0xe1, 0x1d, 0x45, 0xe1, 0x9d, 0xc5];
    let print_screen: &[u8] = &[0xe0, 0x2a, 0xe0, 0x37, 0xe0, 0xb7, 0xe0, 0xaa];
    let others: [&[u8]; 14] = [
        pause,
        print_screen,
        LEFT_SHIFT,
        RIGHT_SHIFT,
        LEFT_CTRL,
        RIGHT_CTRL,
        LEFT_ALT,
        RIGHT_ALT,
        NUM_LOCK,
        // Scroll Lock, both Windows keys, and the one for a menu.
        &[0x46],
        &[0xe0, 0x5b],
        &[0xe0, 0x5c],
        &[0xe0, 0x5d],
        // Louder.
        &[0xe0, 0x30],
    ];
    for other in others {
        assert_eq!(keys(&[other]), [], "{other:x?}");
    }
    // They leave nothing behind.
    let seven: &[u8] = &[0x47];
    let found = keys(&[pause, seven, print_screen, seven, &[0x1e]]);
    assert_eq!(found, "77a".chars().map(u64::from).collect::<Vec<_>>());
}

/// Many keyboards send codes for Shift around the arrows, which nobody has pressed.
#[test]
fn shifts_that_nobody_has_pressed_do_not_count() {
    let up_arrow: &[u8] = &[0xe0, 0x2a, 0xe0, 0x48];
    let let_go: &[u8] = &[0xe0, 0xc8, 0xe0, 0xaa];
    assert_eq!(keys(&[up_arrow, &[0x1e], let_go]), [0x11_0001, 0x61]);
    // With Shift, they send the opposite.
    let up_arrow: &[u8] = &[0xe0, 0xaa, 0xe0, 0x48];
    let found = keys(&[LEFT_SHIFT, up_arrow, &[0x1e]]);
    assert_eq!(found, [0x11_0001 | SHIFT, 0x41 | SHIFT]);
}

#[test]
fn a_key_that_is_held_down_comes_again() {
    assert_eq!(keys(&[&[0x1e; 5]]), [0x61; 5]);
}

/// What somebody does with the keyboard.
#[derive(Clone, Debug)]
enum Step {
    /// Presses one of the keys that can be held down, or lets it go.
    Hold(usize, bool),
    /// Presses Caps Lock.
    Lock,
    /// Presses a key.
    Press(usize),
}

/// The keys that can be held down, with their bits.
const HELD: [(&[u8], u64); 6] = [
    (LEFT_SHIFT, SHIFT),
    (RIGHT_SHIFT, SHIFT),
    (LEFT_CTRL, CTRL),
    (RIGHT_CTRL, CTRL),
    (LEFT_ALT, ALT),
    (RIGHT_ALT, ALT),
];

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (0..HELD.len(), any::<bool>()).prop_map(|(key, down)| Step::Hold(key, down)),
        1 => Just(Step::Lock),
        6 => (0..caps().len()).prop_map(Step::Press),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, failure_persistence: None, ..ProptestConfig::default() })]

    /// Compares the server with a model that knows only what is held down.
    #[test]
    fn it_follows_a_simple_model(steps in prop::collection::vec(step(), 0..60)) {
        let root = StandIn::root();
        let chip = Imitation::ready();
        let server = start(&root, &chip);
        listen(&server, 12);
        let caps = caps();
        let (mut held, mut is_locked) = ([false; HELD.len()], false);
        let mut expected = Vec::new();
        for step in steps {
            match step {
                Step::Hold(key, down) => {
                    let (code, _) = HELD[key];
                    chip.send(&if down { code.to_vec() } else { up(code) });
                    held[key] = down;
                }
                Step::Lock => {
                    chip.send(&[0x3a, 0xba]);
                    is_locked = !is_locked;
                }
                Step::Press(key) => {
                    let Cap { code, plain, shifted } = &caps[key];
                    chip.send(&[code.clone(), up(code)].concat());
                    let bits = HELD.iter().zip(held).filter(|(_, held)| *held);
                    let bits = bits.fold(0, |bits, ((_, bit), _)| bits | bit);
                    let is_letter = (97..=122).contains(plain);
                    let is_upper = (bits & SHIFT != 0) != (is_letter && is_locked);
                    expected.push(if is_upper { *shifted } else { *plain } | bits);
                }
            }
            run(&server, &chip);
        }
        prop_assert_eq!(all_keys(&server, 12), expected);
    }

    /// Whatever the keyboard sends, the server goes on, and every key is one of the page.
    #[test]
    fn it_survives_random_bytes(
        bytes in prop::collection::vec(any::<u8>(), 0..400),
        layout in prop::sample::select(&Layout::ALL[..]),
    ) {
        let root = StandIn::root();
        let chip = Imitation::ready();
        let server = start_with(&root, &chip, layout);
        listen(&server, 12);
        for bytes in bytes.chunks(20) {
            chip.send(bytes);
            run(&server, &chip);
            while let Some(key) = next_key(&server, 12).unwrap() {
                prop_assert_eq!(Key::from_number(key.number()), Some(key));
                prop_assert_ne!(key.code, KeyCode::Character('\u{7f}'));
            }
        }
        // Whatever was held down is let go, and Caps Lock can be on.
        chip.send(&[0x00, 0x00]);
        chip.send(&HELD.map(|(code, _)| up(code)).concat());
        chip.send(&[0xe0, 0x53]);
        run(&server, &chip);
        let delete = Key::new(KeyCode::Special(Special::Delete));
        prop_assert_eq!(all_keys(&server, 12), [delete.number()]);
    }
}
