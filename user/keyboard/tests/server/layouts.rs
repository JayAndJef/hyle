//! Every key of every layout, and the setting that chooses one.
//!
//! The tables say what is printed on the keys. They are written out by hand, and not made with
//! the crate that the server uses.

use keyboard::{Ignored, Settings};

use super::keys::{
    ALT, CAPS_LOCK, CTRL, FIXED, LEFT_ALT, LEFT_CTRL, LEFT_SHIFT, RIGHT_ALT, SHIFT, keys_with, up,
};
use super::*;

/// The codes of all keys with characters, row by row from the top left. The key right of the
/// left Shift is the first one of the last row. American keyboards do not have it. The one with
/// `\` on an American keyboard is the last one of the third row.
const CODES: [&[u8]; 4] = [
    &[
        0x29, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
    ],
    &[
        0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b,
    ],
    &[
        0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2b,
    ],
    &[
        0x56, 0x2c, 0x2d, 0x2e, 0x2f, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35,
    ],
];

/// Stands for a key that gives nothing.
const NOTHING: char = '\0';

/// What is printed on a keyboard.
struct Print {
    layout: Layout,
    /// The characters without Shift, in the order of [`CODES`].
    plain: [&'static str; 4],
    /// Those with Shift.
    shifted: [&'static str; 4],
    /// The keys with a third character: the first one, the one with AltGr, and the one with
    /// AltGr and Shift.
    third: &'static [(char, char, char)],
}

const PRINTS: [Print; 6] = [
    Print {
        layout: Layout::Us,
        plain: [
            "`1234567890-=",
            "qwertyuiop[]",
            "asdfghjkl;'\\",
            "\0zxcvbnm,./",
        ],
        shifted: [
            "~!@#$%^&*()_+",
            "QWERTYUIOP{}",
            "ASDFGHJKL:\"|",
            "\0ZXCVBNM<>?",
        ],
        third: &[],
    },
    Print {
        layout: Layout::Uk,
        plain: [
            "`1234567890-=",
            "qwertyuiop[]",
            "asdfghjkl;'#",
            "\\zxcvbnm,./",
        ],
        shifted: [
            "¬!\"£$%^&*()_+",
            "QWERTYUIOP{}",
            "ASDFGHJKL:@~",
            "|ZXCVBNM<>?",
        ],
        third: &[
            ('`', '¦', '¦'),
            ('4', '€', '€'),
            ('e', 'é', 'É'),
            ('u', 'ú', 'Ú'),
            ('i', 'í', 'Í'),
            ('o', 'ó', 'Ó'),
            ('a', 'á', 'Á'),
        ],
    },
    Print {
        layout: Layout::De,
        plain: [
            "^1234567890ß´",
            "qwertzuiopü+",
            "asdfghjklöä#",
            "<yxcvbnm,.-",
        ],
        shifted: [
            "°!\"§$%&/()=?`",
            "QWERTZUIOPÜ*",
            "ASDFGHJKLÖÄ'",
            ">YXCVBNM;:_",
        ],
        third: &[
            ('2', '²', '²'),
            ('3', '³', '³'),
            ('7', '{', '{'),
            ('8', '[', '['),
            ('9', ']', ']'),
            ('0', '}', '}'),
            ('ß', '\\', '\\'),
            ('q', '@', '@'),
            ('e', '€', '€'),
            ('+', '~', '~'),
            ('<', '|', '|'),
            ('m', 'µ', 'µ'),
        ],
    },
    Print {
        layout: Layout::Fr,
        plain: [
            "²&é\"'(-è_çà)=",
            "azertyuiop^$",
            "qsdfghjklmù*",
            "<wxcvbn,;:!",
        ],
        shifted: [
            "²1234567890°+",
            "AZERTYUIOP¨£",
            "QSDFGHJKLM%µ",
            ">WXCVBN?./§",
        ],
        third: &[
            ('é', '~', '~'),
            ('"', '#', '#'),
            ('\'', '{', '{'),
            ('(', '[', '['),
            ('-', '|', '|'),
            ('è', '`', '`'),
            ('_', '\\', '\\'),
            ('ç', '^', '^'),
            ('à', '@', '@'),
            (')', ']', ']'),
            ('=', '}', '}'),
            ('e', '€', '€'),
            ('$', '¤', '¤'),
        ],
    },
    Print {
        layout: Layout::Dvorak,
        plain: [
            "`1234567890[]",
            "',.pyfgcrl/=",
            "aoeuidhtns-\\",
            "\0;qjkxbmwvz",
        ],
        shifted: [
            "~!@#$%^&*(){}",
            "\"<>PYFGCRL?+",
            "AOEUIDHTNS_|",
            "\0:QJKXBMWVZ",
        ],
        third: &[],
    },
    Print {
        layout: Layout::Colemak,
        plain: [
            "`1234567890-=",
            "qwfpgjluy;[]",
            "arstdhneio'\\",
            "\0zxcvbkm,./",
        ],
        shifted: [
            "~!@#$%^&*()_+",
            "QWFPGJLUY:{}",
            "ARSTDHNEIO\"|",
            "\0ZXCVBKM<>?",
        ],
        third: &[],
    },
];

/// Returns the code of each key with its characters, without and with Shift.
fn caps(print: &Print) -> Vec<(u8, char, char)> {
    let mut caps = Vec::new();
    for ((codes, plain), shifted) in CODES.iter().zip(print.plain).zip(print.shifted) {
        assert_eq!(codes.len(), plain.chars().count(), "{plain}");
        assert_eq!(codes.len(), shifted.chars().count(), "{shifted}");
        let characters = plain.chars().zip(shifted.chars());
        caps.extend(
            codes
                .iter()
                .zip(characters)
                .map(|(code, (plain, shifted))| (*code, plain, shifted)),
        );
    }
    caps
}

/// Presses a key while others are held down, and checks what comes.
fn check(layout: Layout, held: &[&[u8]], code: u8, expected: char, bits: u64) {
    let found = keys_with(layout, &[&held.concat(), &[code, code | 0x80]]);
    let expected = if expected == NOTHING {
        vec![]
    } else {
        vec![u64::from(expected) | bits]
    };
    assert_eq!(found, expected, "{layout:?} {code:#x} {held:x?}");
}

#[test]
fn every_layout_has_its_characters() {
    assert_eq!(PRINTS.map(|print| print.layout), Layout::ALL);
    let lock: &[u8] = &[0x3a, 0xba];
    assert_eq!(lock[0], CAPS_LOCK[0]);
    for print in PRINTS {
        let layout = print.layout;
        for (code, plain, shifted) in caps(&print) {
            check(layout, &[], code, plain, 0);
            check(layout, &[LEFT_SHIFT], code, shifted, SHIFT);
            // Caps Lock changes only letters, and Shift changes them back.
            let is_letter = plain.is_alphabetic() && plain.to_uppercase().eq([shifted]);
            let (locked, both) = if is_letter {
                (shifted, plain)
            } else {
                (plain, shifted)
            };
            check(layout, &[lock], code, locked, 0);
            check(layout, &[lock, LEFT_SHIFT], code, both, SHIFT);
            // Ctrl and the left Alt key change no character, also not together.
            check(layout, &[LEFT_CTRL], code, plain, CTRL);
            check(layout, &[LEFT_ALT], code, plain, ALT);
            check(layout, &[LEFT_CTRL, LEFT_ALT], code, plain, CTRL | ALT);
        }
    }
}

#[test]
fn altgr_chooses_the_third_character() {
    for print in PRINTS {
        let layout = print.layout;
        // On an American keyboard, it is another Alt key.
        let bit = if layout == Layout::Us { ALT } else { 0 };
        let mut count = 0;
        for (code, plain, shifted) in caps(&print) {
            let mut third = print.third.iter();
            let third = third.find(|(first, ..)| *first == plain);
            count += usize::from(third.is_some());
            let (alone, with_shift) = third.map_or((plain, shifted), |(_, a, b)| (*a, *b));
            check(layout, &[RIGHT_ALT], code, alone, bit);
            check(
                layout,
                &[RIGHT_ALT, LEFT_SHIFT],
                code,
                with_shift,
                SHIFT | bit,
            );
            check(layout, &[RIGHT_ALT, LEFT_CTRL], code, alone, CTRL | bit);
            check(layout, &[RIGHT_ALT, LEFT_ALT], code, alone, ALT);
            // It is let go like every other key.
            check(layout, &[RIGHT_ALT, &up(RIGHT_ALT)], code, plain, 0);
        }
        assert_eq!(count, print.third.len(), "{layout:?}");
    }
}

/// Enter, the arrows, the number block and all others without characters of a layout.
#[test]
fn the_other_keys_are_the_same_everywhere() {
    for layout in Layout::ALL {
        for (code, key) in FIXED {
            assert_eq!(keys_with(layout, &[code]), [key], "{layout:?} {code:x?}");
            let found = keys_with(layout, &[LEFT_ALT, RIGHT_ALT, code]);
            assert_eq!(found, [key | ALT], "{layout:?} {code:x?}");
        }
    }
}

/// Reads settings, and returns what the log would say.
fn read<'a>(words: &[&'a str]) -> (Layout, Vec<Ignored<'a>>) {
    let mut ignored = Vec::new();
    let settings = Settings::read(words.iter().copied(), |word| ignored.push(word));
    (settings.layout, ignored)
}

#[test]
fn it_reads_its_settings() {
    assert_eq!(read(&[]), (Layout::Us, vec![]));
    // Word 0 is the name of the server, whatever it says.
    assert_eq!(read(&["layout=de"]), (Layout::Us, vec![]));
    let names = ["us", "uk", "de", "fr", "dvorak", "colemak"];
    for (name, layout) in names.into_iter().zip(Layout::ALL) {
        let word = format!("layout={name}");
        assert_eq!(read(&["keyboard", &word]), (layout, vec![]));
    }
    for word in ["layout=", "layout=DE", "layout= de", "layout=xx"] {
        let expected = (Layout::Us, vec![Ignored::Senseless(word)]);
        assert_eq!(read(&["keyboard", word]), expected);
    }
    for word in ["", "layout", "Layout=de", "keyboard=de", "=de"] {
        let expected = (Layout::Us, vec![Ignored::Unknown(word)]);
        assert_eq!(read(&["keyboard", word]), expected);
    }
    // It keeps the value that made sense.
    let (layout, ignored) = read(&["keyboard", "layout=fr", "layout=x"]);
    assert_eq!(layout, Layout::Fr);
    assert_eq!(ignored[0].to_string(), "the value makes no sense: layout=x");
}

/// `init` passes on the names from the file of the user.
#[test]
fn it_knows_every_layout_of_the_settings() {
    let names = settings::Layout::ALL.map(settings::Layout::name);
    assert_eq!(names, Layout::ALL.map(Layout::name));
}
