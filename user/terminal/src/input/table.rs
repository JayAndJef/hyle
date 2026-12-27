//! Which bytes a key becomes while the terminal reads as bytes: the table of
//! `docs/spec/terminal.md`. They are those of `xterm`.

use protocol::keyboard::{Key, KeyCode, Special};

use crate::bytes::Bytes;

/// How the bytes of a key without a character look.
#[derive(Clone, Copy, Debug)]
enum Code {
    /// `ESC [` and this letter.
    Letter(char),
    /// `ESC O` and this letter.
    Function(char),
    /// `ESC [`, this number and `~`.
    Number(u8),
}

/// Returns the bytes of a key, or none if it has no meaning here.
pub(super) fn bytes(key: Key, enter_is_10: bool) -> Bytes {
    let character = match key.code {
        KeyCode::Special(special) => return special_bytes(special, key),
        // Alt changes nothing here, because these are three bytes and no character.
        KeyCode::Character('\t') if key.shift => return Bytes::new(format_args!("\x1b[Z")),
        KeyCode::Character('\n') if enter_is_10 => Some('\n'),
        KeyCode::Character('\n') => Some('\r'),
        KeyCode::Character('\u{8}') => Some('\u{7f}'),
        KeyCode::Character(character) if key.ctrl => with_ctrl(character),
        KeyCode::Character(character) => Some(character),
    };
    match character {
        Some(character) if key.alt => Bytes::new(format_args!("\x1b{character}")),
        Some(character) => Bytes::new(format_args!("{character}")),
        None => Bytes::NONE,
    }
}

/// Returns what a character becomes together with Ctrl. Only Ctrl+\ becomes nothing.
fn with_ctrl(character: char) -> Option<char> {
    match character {
        '\\' => None,
        // Their last 5 bits are the number.
        '@'..='_' | 'a'..='z' => u8::try_from(character).ok().map(|one| (one & 0x1f).into()),
        ' ' => Some('\0'),
        '/' => Some('\u{1f}'),
        '?' => Some('\u{7f}'),
        _ => Some(character),
    }
}

/// Returns the bytes of a key without a character.
fn special_bytes(special: Special, key: Key) -> Bytes {
    let code = match special {
        Special::Up => Code::Letter('A'),
        Special::Down => Code::Letter('B'),
        Special::Right => Code::Letter('C'),
        Special::Left => Code::Letter('D'),
        Special::Home => Code::Letter('H'),
        Special::End => Code::Letter('F'),
        Special::Insert => Code::Number(2),
        Special::Delete => Code::Number(3),
        Special::PageUp => Code::Number(5),
        Special::PageDown => Code::Number(6),
        Special::F1 => Code::Function('P'),
        Special::F2 => Code::Function('Q'),
        Special::F3 => Code::Function('R'),
        Special::F4 => Code::Function('S'),
        Special::F5 => Code::Number(15),
        Special::F6 => Code::Number(17),
        Special::F7 => Code::Number(18),
        Special::F8 => Code::Number(19),
        Special::F9 => Code::Number(20),
        Special::F10 => Code::Number(21),
        Special::F11 => Code::Number(23),
        Special::F12 => Code::Number(24),
    };
    let held = 1 + u8::from(key.shift) + 2 * u8::from(key.alt) + 4 * u8::from(key.ctrl);
    match (code, held) {
        (Code::Letter(letter), 1) => Bytes::new(format_args!("\x1b[{letter}")),
        (Code::Function(letter), 1) => Bytes::new(format_args!("\x1bO{letter}")),
        (Code::Letter(letter) | Code::Function(letter), held) => {
            Bytes::new(format_args!("\x1b[1;{held}{letter}"))
        }
        (Code::Number(number), 1) => Bytes::new(format_args!("\x1b[{number}~")),
        (Code::Number(number), held) => Bytes::new(format_args!("\x1b[{number};{held}~")),
    }
}
