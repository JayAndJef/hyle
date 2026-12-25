//! Tests of text for `write`, against `docs/spec/log-server.md`.

use proptest::prelude::*;
use proptest::test_runner::Config;
use protocol::log::Text;

/// Puts bytes into words by hand, the first one lowest.
fn words(bytes: [u8; 32]) -> [u64; 4] {
    let mut words = [0; 4];
    for (position, byte) in bytes.into_iter().enumerate() {
        words[position / 8] += u64::from(byte) << (8 * (position % 8));
    }
    words
}

/// Fills `text` up with zeros.
fn filled(text: &[u8]) -> [u8; 32] {
    let mut bytes = [0; 32];
    bytes[..text.len()].copy_from_slice(text);
    bytes
}

/// Whether the page allows a character at any place.
fn is_visible(byte: u8) -> bool {
    (0x20..=0x7e).contains(&byte)
}

/// What the page says about 32 bytes.
fn is_text(bytes: [u8; 32]) -> bool {
    (1..=32).any(|length| {
        let last = bytes[length - 1];
        bytes[..length - 1].iter().copied().all(is_visible)
            && (last == 10 || is_visible(last))
            && bytes[length..].iter().all(|byte| *byte == 0)
    })
}

/// Checks both ways to make text from these bytes.
fn check(bytes: [u8; 32]) {
    let text = Text::from_words(words(bytes));
    assert_eq!(text.is_some(), is_text(bytes), "{bytes:?}");
    if let Some(text) = text {
        assert_eq!(text.words(), words(bytes));
        assert_eq!(filled(text.as_str().as_bytes()), bytes);
        assert_eq!(Text::new(text.as_str()), Some(text));
    }
}

#[test]
fn every_byte_at_every_position_of_every_length() {
    for length in 0..=32 {
        for position in 0..32 {
            for byte in 0..=u8::MAX {
                let mut bytes = filled(&[b' '; 32][..length]);
                bytes[position] = byte;
                check(bytes);
            }
        }
    }
}

#[test]
fn text_of_every_length() {
    for length in 0..100 {
        let text = "~".repeat(length);
        assert_eq!(Text::new(&text).is_some(), (1..=32).contains(&length));
    }
}

#[test]
fn text_with_a_forbidden_character_is_refused() {
    for character in (0..=0x2ff).filter_map(char::from_u32) {
        let visible = (' '..='~').contains(&character);
        for (text, is_last) in [
            (format!("{character}"), true),
            (format!("{character}b"), false),
            (format!("a{character}"), true),
            (format!("a{character}b"), false),
        ] {
            let valid = visible || is_last && character == '\n';
            assert_eq!(Text::new(&text).is_some(), valid, "{text:?}");
        }
    }
}

#[test]
fn debugging_shows_the_characters() {
    let text = Text::new("two words\n").expect("this is valid");
    assert_eq!(format!("{text:?}"), "Text(\"two words\\n\")");
}

proptest! {
    #![proptest_config(Config {
        cases: 1000,
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn random_words_are_checked_like_the_page(any in any::<[u8; 32]>()) {
        check(any);
    }

    #[test]
    fn random_text_is_checked_like_the_page(text in "[ -~]{0,40}\n?") {
        let printed = Text::new(&text);
        prop_assert_eq!(printed.is_some(), (1..=32).contains(&text.len()));
        if let Some(printed) = printed {
            check(filled(text.as_bytes()));
            prop_assert_eq!(printed.as_str(), &text);
        }
    }
}
