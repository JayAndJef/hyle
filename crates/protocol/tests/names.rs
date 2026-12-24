//! Tests of names in messages.

use proptest::prelude::*;
use proptest::test_runner::Config;
use protocol::Name;

/// Puts bytes into words by hand, the first one lowest.
fn words(bytes: [u8; 24]) -> [u64; 3] {
    let mut words = [0; 3];
    for (position, byte) in bytes.into_iter().enumerate() {
        words[position / 8] += u64::from(byte) << (8 * (position % 8));
    }
    words
}

/// Fills `text` up with zeros.
fn filled(text: &[u8]) -> [u8; 24] {
    let mut bytes = [0; 24];
    bytes[..text.len()].copy_from_slice(text);
    bytes
}

/// What the specification says about 24 bytes.
fn is_name(bytes: [u8; 24]) -> bool {
    (1..=24).any(|length| {
        bytes[..length]
            .iter()
            .all(|byte| (b'!'..=b'~').contains(byte))
            && bytes[length..].iter().all(|byte| *byte == 0)
    })
}

/// Checks both ways to make a name from these bytes.
fn check(bytes: [u8; 24]) {
    let name = Name::from_words(words(bytes));
    assert_eq!(name.is_some(), is_name(bytes), "{bytes:?}");
    if let Some(name) = name {
        assert_eq!(name.words(), words(bytes));
        assert_eq!(filled(name.as_str().as_bytes()), bytes);
        assert_eq!(Name::new(name.as_str()), Some(name));
    }
}

#[test]
fn the_example_of_the_specification() {
    let name = Name::new("console").expect("this is a valid name");
    assert_eq!(name.words(), [0x0065_6c6f_736e_6f63, 0, 0]);
    assert_eq!(name.to_string(), "console");
    assert_eq!(format!("{name:?}"), "Name(\"console\")");
}

#[test]
fn every_byte_at_every_position_of_every_length() {
    for length in 0..=24 {
        for position in 0..24 {
            for byte in 0..=u8::MAX {
                let mut bytes = filled(&[b'a'; 24][..length]);
                bytes[position] = byte;
                check(bytes);
            }
        }
    }
}

#[test]
fn every_length_of_text() {
    for length in 0..100 {
        let text = "~".repeat(length);
        let name = Name::new(&text);
        assert_eq!(name.is_some(), (1..=24).contains(&length), "{length}");
        if let Some(name) = name {
            assert_eq!(name.as_str(), text);
        }
    }
}

#[test]
fn text_with_a_forbidden_character_is_refused() {
    for character in (0..=0x2ff).filter_map(char::from_u32) {
        let valid = ('!'..='~').contains(&character);
        for text in [
            format!("{character}"),
            format!("{character}b"),
            format!("a{character}"),
            format!("a{character}b"),
        ] {
            assert_eq!(Name::new(&text).is_some(), valid, "{text:?}");
        }
    }
}

#[test]
fn names_are_equal_only_if_all_bytes_are() {
    let name = |text| Name::new(text).expect("this is a valid name");
    assert_eq!(name("a"), name("a"));
    assert_ne!(name("a"), name("A"));
    assert_ne!(name("a"), name("aa"));
    let long = "abcdefghijklmnopqrstuvwx";
    assert_ne!(name(long), name(&long.replace('x', "y")));
}

proptest! {
    #![proptest_config(Config {
        cases: 1000,
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn random_words_are_checked_like_the_specification(any in any::<[u8; 24]>()) {
        check(any);
    }

    #[test]
    fn random_text_is_checked_like_the_specification(text in "[ -~]{0,30}") {
        let valid = (1..=24).contains(&text.len()) && !text.contains(' ');
        let name = Name::new(&text);
        prop_assert_eq!(name.is_some(), valid);
        if let Some(name) = name {
            prop_assert_eq!(name.as_str(), &text);
            prop_assert_eq!(Name::from_words(name.words()), Some(name));
        }
    }
}
