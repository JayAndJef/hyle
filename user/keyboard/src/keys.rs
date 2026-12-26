//! From the bytes and numbers of keyboards to the keys of the protocol.
//!
//! The crate `pc-keyboard` knows the scancodes, the numbers of USB and the layouts, and remembers
//! which keys are held down. It gives a key the same name for both kinds of keyboards, and
//! everything after that is the same code. The page of the protocol differs from the crate in a
//! few points:
//!
//! | The crate | Here |
//! |---|---|
//! | Can turn Ctrl and a letter into a control character | The letter stays, so this is off |
//! | Lets the key Num Lock turn the numbers off | They are always on, so the crate never hears of that key |
//! | Takes Delete for the character 127 | It is a key without a character |
//! | Turns Caps Lock at every byte for it, also when the key repeats | Only once until it is let go |
//! | Takes the left Alt key together with Ctrl for AltGr | Only the right Alt key is AltGr, so the crate never hears of the left one |

use pc_keyboard::layouts::{
    AnyLayout, Azerty, Colemak, De105Key, Dvorak104Key, Uk105Key, Us104Key,
};
use pc_keyboard::{
    DecodedKey, HandleControl, KeyCode as Pressed, KeyEvent, KeyState, PS2Keyboard, ScancodeSet1,
    UsbBootKeyboardReport, UsbKeyboard,
};
use protocol::keyboard::{Key, KeyCode, Special};

use crate::settings::Layout;

/// What has to be remembered about the keyboards that count as one: which keys are held down, and
/// whether Caps Lock is on.
pub(crate) struct Decoder {
    /// What the crate remembers.
    keyboard: PS2Keyboard<AnyLayout, ScancodeSet1>,
    /// Whether Caps Lock is held down.
    caps_lock_is_down: bool,
    /// Whether the left Alt key is held down.
    left_alt_is_down: bool,
    /// Whether the right Alt key counts as Alt. Otherwise it is AltGr.
    right_alt_is_alt: bool,
}

/// The number of the left Ctrl key in USB. The seven other keys with a bit of their own follow.
const FIRST_WITH_BIT: u8 = 0xe0;

/// The character that the crate returns for Delete.
const DELETE: char = '\u{7f}';

/// Starts with no key held down. The crate starts with Num Lock on.
pub(crate) const fn start(layout: Layout) -> Decoder {
    let characters = match layout {
        Layout::Us => AnyLayout::Us104Key(Us104Key),
        Layout::Uk => AnyLayout::Uk105Key(Uk105Key),
        Layout::De => AnyLayout::De105Key(De105Key),
        Layout::Fr => AnyLayout::Azerty(Azerty),
        Layout::Dvorak => AnyLayout::Dvorak104Key(Dvorak104Key),
        Layout::Colemak => AnyLayout::Colemak(Colemak),
    };
    let keyboard = PS2Keyboard::new(ScancodeSet1::new(), characters, HandleControl::Ignore);
    Decoder {
        keyboard,
        caps_lock_is_down: false,
        left_alt_is_down: false,
        right_alt_is_alt: matches!(layout, Layout::Us),
    }
}

/// Takes the next byte of a PS/2 keyboard. Returns a key if the byte completes one that the
/// protocol knows.
pub(crate) fn from_byte(decoder: &mut Decoder, byte: u8) -> Option<Key> {
    // An unknown code is an error, and stands for no key. So do the answers of the keyboard.
    let event = decoder.keyboard.add_byte(byte).ok()??;
    key(decoder, event)
}

/// Takes what has happened to a key of a USB keyboard. Returns a key if it was pressed, and the
/// protocol knows it.
pub(crate) fn from_usage(decoder: &mut Decoder, usage: u8, is_down: bool) -> Option<Key> {
    let code = name(usage)?;
    let state = if is_down {
        KeyState::Down
    } else {
        KeyState::Up
    };
    key(decoder, KeyEvent::new(code, state))
}

/// Returns the name that the crate gives to a number of USB, or `None` for 0.
///
/// The crate has a table, but shows it only through whole reports. So this makes one for a
/// keyboard on which only this key is pressed. The layout has no part in it.
fn name(usage: u8) -> Option<Pressed> {
    let mut report = UsbBootKeyboardReport::default();
    match usage.checked_sub(FIRST_WITH_BIT) {
        Some(bit) => report.modifiers = 1_u8.checked_shl(bit.into())?,
        None => report.keys = [usage, 0, 0, 0, 0, 0],
    }
    let mut keyboard = UsbKeyboard::new(Us104Key, HandleControl::Ignore);
    let event = keyboard.handle_report_raw(&report).next()?;
    Some(event.code)
}

/// Remembers what is held down. Returns a key if one was pressed that the protocol knows.
fn key(decoder: &mut Decoder, event: KeyEvent) -> Option<Key> {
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
    if event.code == Pressed::LAlt {
        decoder.left_alt_is_down = event.state != KeyState::Up;
        return None;
    }
    let code = code(decoder.keyboard.process_keyevent(event)?)?;
    let held = decoder.keyboard.get_modifiers();
    Some(Key {
        code,
        shift: held.is_shifted(),
        ctrl: held.is_ctrl(),
        // The crate knows only the right one.
        alt: decoder.left_alt_is_down || (decoder.right_alt_is_alt && held.is_alt()),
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
