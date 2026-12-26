//! Numbers of 128 bits as text and as bytes: "The mark".

use partitions::{HYLE, Id};

use crate::MARK;

/// Numbers as text, and their bytes in a GPT. The bytes are written by hand, or come from a disk
/// on which `sfdisk` has written the number.
const EXAMPLES: [(&str, [u8; 16]); 6] = [
    ("76a45115-a19f-447e-b77c-79a0b278db7c", MARK),
    // Every byte is different.
    (
        "00112233-4455-6677-8899-aabbccddeeff",
        [
            0x33, 0x22, 0x11, 0x00, 0x55, 0x44, 0x77, 0x66, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ],
    ),
    // The example of `disk.partition`.
    (
        "1b4e28ba-2fa1-41d2-883f-0016d3cca427",
        [
            0xba, 0x28, 0x4e, 0x1b, 0xa1, 0x2f, 0xd2, 0x41, 0x88, 0x3f, 0x00, 0x16, 0xd3, 0xcc,
            0xa4, 0x27,
        ],
    ),
    // The firmware's files (EFI).
    (
        "c12a7328-f81f-11d2-ba4b-00a0c93ec93b",
        [
            0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e,
            0xc9, 0x3b,
        ],
    ),
    ("00000000-0000-0000-0000-000000000000", [0; 16]),
    ("ffffffff-ffff-ffff-ffff-ffffffffffff", [0xff; 16]),
];

/// "In a GPT, the bytes of the first three groups are in reverse order. So the type begins with
/// the bytes `15 51 a4 76 9f a1 7e 44`, and goes on with `b7 7c 79 a0 b2 78 db 7c`."
#[test]
fn the_mark_has_the_bytes_of_the_page() {
    assert_eq!(HYLE.bytes(), MARK);
    assert_eq!(HYLE, Id::from_bytes(MARK));
    assert_eq!(HYLE.to_string(), "76a45115-a19f-447e-b77c-79a0b278db7c");
}

/// "All numbers of this kind are stored like that."
#[test]
fn every_number_is_stored_in_this_order() {
    for (text, bytes) in EXAMPLES {
        let id = Id::parse(text).unwrap_or_else(|| panic!("{text} is right"));
        assert_eq!(id.bytes(), bytes, "{text}");
        assert_eq!(id, Id::from_bytes(bytes));
        assert_eq!(Id::from_bytes(bytes).to_string(), text);
    }
    // `5d1c0a2e-…` has the bytes `2e 0a 1c 5d …`, as the page of the process server says.
    let id = Id::parse("5d1c0a2e-93f4-4b6d-8e07-c1a2b3d4e5f6").expect("it is right");
    assert_eq!(id.bytes()[..4], [0x2e, 0x0a, 0x1c, 0x5d]);
}

/// "As text, capital and small letters mean the same."
#[test]
fn capital_and_small_letters_mean_the_same() {
    for (text, bytes) in EXAMPLES {
        let capital = text.to_uppercase();
        // Every second letter is a capital one.
        let mixed: String = text
            .char_indices()
            .map(|(place, letter)| match place % 2 {
                0 => letter.to_ascii_uppercase(),
                _ => letter,
            })
            .collect();
        for text in [&capital, &mixed] {
            assert_eq!(Id::parse(text), Some(Id::from_bytes(bytes)), "{text}");
        }
        // What is written has small letters.
        assert_eq!(Id::from_bytes(bytes).to_string(), text);
    }
}

/// Text that is nearly a number is none. A typing mistake must not lead to another partition.
#[test]
fn text_that_is_nearly_a_number_is_none() {
    let right = "76a45115-a19f-447e-b77c-79a0b278db7c";
    assert!(Id::parse(right).is_some());
    for wrong in [
        "",
        "-",
        "----",
        "76a45115",
        // Something before, behind or around it.
        " 76a45115-a19f-447e-b77c-79a0b278db7c",
        "76a45115-a19f-447e-b77c-79a0b278db7c ",
        "76a45115-a19f-447e-b77c-79a0b278db7c\n",
        "76a45115-a19f-447e-b77c-79a0b278db7c\0",
        "{76a45115-a19f-447e-b77c-79a0b278db7c}",
        "\"76a45115-a19f-447e-b77c-79a0b278db7c\"",
        "urn:uuid:76a45115-a19f-447e-b77c-79a0b278db7c",
        "PARTUUID=76a45115-a19f-447e-b77c-79a0b278db7c",
        // The right length, but shifted.
        " 6a45115-a19f-447e-b77c-79a0b278db7c",
        "76a45115-a19f-447e-b77c-79a0b278db7 ",
        // One digit too few or too many.
        "76a45115-a19f-447e-b77c-79a0b278db7",
        "76a45115-a19f-447e-b77c-79a0b278db7c0",
        "6a45115-a19f-447e-b77c-79a0b278db7c",
        // The right number of characters, but a digit has moved into another group.
        "76a4511-5a19f-447e-b77c-79a0b278db7c",
        "76a451150-a19-447e-b77c-79a0b278db7c",
        "76a45115-a19f4-47e-b77c-79a0b278db7c",
        "76a45115-a19f-447e-b77c7-9a0b278db7c",
        // Without the lines between the groups, with others, or with too many.
        "76a45115a19f447eb77c79a0b278db7c",
        "76a45115a19f447eb77c79a0b278db7c0000",
        "76a45115 a19f 447e b77c 79a0b278db7c",
        "76a45115_a19f_447e_b77c_79a0b278db7c",
        "76a45115:a19f:447e:b77c:79a0b278db7c",
        "76a45115-a19f-447e-b77c-79a0-278db7c",
        "76a45115--19f-447e-b77c-79a0b278db7c",
        // No digits. `from_str_radix` would take the signs.
        "g6a45115-a19f-447e-b77c-79a0b278db7c",
        "76a45115-a19f-447e-b77c-79a0b278db7g",
        "+6a45115-a19f-447e-b77c-79a0b278db7c",
        "76a45115-+19f-447e-b77c-79a0b278db7c",
        "76a45115-a19f-447e-b77c-79a0b278db+c",
        "0x45115a-a19f-447e-b77c-79a0b278db7c",
        // Letters of several bytes. The first two have 36 bytes, and the others 36 characters.
        "é6a4511-a19f-447e-b77c-79a0b278db7c",
        "76a45115-a19f-447e-b77c-79a0b278dbé",
        "76a45115-a19f-447e-b77c-79a0b278db7é",
        "７6a45115-a19f-447e-b77c-79a0b278db7c",
        "76a45115–a19f–447e–b77c–79a0b278db7c",
    ] {
        assert_eq!(Id::parse(wrong), None, "{wrong:?}");
    }
    // Any other character at any place.
    for place in 0..right.len() {
        for letter in ['-', 'a', 'G', 'g', ' ', '/', ':', '@', '`', '\0', '\x7f'] {
            let mut text: Vec<char> = right.chars().collect();
            text[place] = letter;
            let text: String = text.into_iter().collect();
            let is_line = matches!(place, 8 | 13 | 18 | 23);
            let is_right = if is_line {
                letter == '-'
            } else {
                letter == 'a'
            };
            assert_eq!(Id::parse(&text).is_some(), is_right, "{text:?}");
        }
    }
}

/// Each digit has a place of its own in the bytes.
#[test]
fn each_digit_counts() {
    let zero = "00000000-0000-0000-0000-000000000000";
    // The byte of each pair of digits, in the order of the text.
    let order = [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15];
    let places = (0..36).filter(|place| !matches!(place, 8 | 13 | 18 | 23));
    for (digit, place) in places.enumerate() {
        let mut text = zero.to_owned();
        text.replace_range(place..=place, "9");
        let mut bytes = [0; 16];
        bytes[order[digit / 2]] = if digit % 2 == 0 { 0x90 } else { 0x09 };
        assert_eq!(Id::parse(&text), Some(Id::from_bytes(bytes)), "{text}");
        assert_eq!(Id::from_bytes(bytes).to_string(), text);
    }
}
