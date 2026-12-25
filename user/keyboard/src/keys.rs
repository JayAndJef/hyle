//! From the bytes of the keyboard to the keys of the protocol.
//!
//! The crate `pc-keyboard` knows the scancodes and the American layout, and remembers which
//! keys are held down. The page of the protocol differs from it in a few points:
//!
//! | The crate | Here |
//! |---|---|
//! | Can turn Ctrl and a letter into a control character | The letter stays, so this is off |
//! | Lets the key Num Lock turn the numbers off | They are always on, so the crate never hears of that key |
//! | Takes Delete for the character 127 | It is a key without a character |
//! | Turns Caps Lock at every byte for it, also when the key repeats | Only once until it is let go |

use pc_keyboard::layouts::Us104Key;
use pc_keyboard::{
    DecodedKey, HandleControl, KeyCode as Pressed, KeyState, PS2Keyboard, ScancodeSet1,
};
use protocol::keyboard::{Key, KeyCode, Special};

/// What has to be remembered between two bytes.
pub(crate) struct Decoder {
    /// What the crate remembers.
    keyboard: PS2Keyboard<Us104Key, ScancodeSet1>,
    /// Whether Caps Lock is held down.
    caps_lock_is_down: bool,
}

/// The character that the crate returns for Delete.
const DELETE: char = '\u{7f}';

/// Starts with no key held down. The crate starts with Num Lock on.
pub(crate) const fn start() -> Decoder {
    let keyboard = PS2Keyboard::new(ScancodeSet1::new(), Us104Key, HandleControl::Ignore);
    Decoder {
        keyboard,
        caps_lock_is_down: false,
    }
}

/// Takes the next byte. Returns a key if the byte completes one that the protocol knows.
pub(crate) fn key(decoder: &mut Decoder, byte: u8) -> Option<Key> {
    // An unknown code is an error, and stands for no key. So do the answers of the keyboard.
    let event = decoder.keyboard.add_byte(byte).ok()??;
    if event.code == Pressed::NumpadLock {
        // It would turn Num Lock off. The key Pause contains this code too, and is ignored
        // anyway.
        return None;
    }
    if event.code == Pressed::CapsLock {
        let is_down = event.state != KeyState::Up;
        if is_down && decoder.caps_lock_is_down {
            return None;
        }
        decoder.caps_lock_is_down = is_down;
    }
    let code = code(decoder.keyboard.process_keyevent(event)?)?;
    let held = decoder.keyboard.get_modifiers();
    Some(Key {
        code,
        shift: held.is_shifted(),
        ctrl: held.is_ctrl(),
        alt: held.is_alt(),
    })
}

/// Translates a key. Returns `None` for those that the protocol does not know, such as Shift.
const fn code(key: DecodedKey) -> Option<KeyCode> {
    let special = match key {
        DecodedKey::Unicode(DELETE) => Special::Delete,
        DecodedKey::Unicode(character) => return Some(KeyCode::Character(character)),
        DecodedKey::RawKey(key) => match key {
            Pressed::ArrowUp => Special::Up,
            Pressed::ArrowDown => Special::Down,
            Pressed::ArrowLeft => Special::Left,
            Pressed::ArrowRight => Special::Right,
            Pressed::Home => Special::Home,
            Pressed::End => Special::End,
            Pressed::PageUp => Special::PageUp,
            Pressed::PageDown => Special::PageDown,
            Pressed::Insert => Special::Insert,
            Pressed::F1 => Special::F1,
            Pressed::F2 => Special::F2,
            Pressed::F3 => Special::F3,
            Pressed::F4 => Special::F4,
            Pressed::F5 => Special::F5,
            Pressed::F6 => Special::F6,
            Pressed::F7 => Special::F7,
            Pressed::F8 => Special::F8,
            Pressed::F9 => Special::F9,
            Pressed::F10 => Special::F10,
            Pressed::F11 => Special::F11,
            Pressed::F12 => Special::F12,
            _ => return None,
        },
    };
    Some(KeyCode::Special(special))
}
