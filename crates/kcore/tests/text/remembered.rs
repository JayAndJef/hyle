//! "The kernel remembers its last 2,048 bytes of text, with the character 10 after each line.
//! If there is more, whole lines are dropped, the oldest first. A longer line keeps its first
//! 2,047 bytes."

use std::collections::VecDeque;

use kcore::text::Lines;
use proptest::prelude::*;

use super::config;

/// The most bytes, with one after each line.
const MOST: usize = 2048;

/// The two pieces as one.
fn all_bytes(lines: &Lines) -> Vec<u8> {
    let (first, second) = lines.bytes();
    [first, second].concat()
}

/// The lines, after checking that both ways to read them say the same.
fn remembered(lines: &Lines) -> Vec<Vec<u8>> {
    let found: Vec<Vec<u8>> = lines.iter().map(<[u8]>::to_vec).collect();
    let mut bytes = Vec::new();
    for line in &found {
        bytes.extend(line);
        bytes.push(10);
    }
    assert!(all_bytes(lines) == bytes, "`bytes` and `iter` differ");
    assert!(bytes.len() <= MOST, "{} bytes", bytes.len());
    found
}

fn with(texts: &[&str]) -> Lines {
    let mut lines = Lines::new();
    for text in texts {
        lines.add(text);
    }
    lines
}

/// Checks that exactly these lines are left.
fn holds(lines: &Lines, expected: &[&str]) {
    let found = remembered(lines);
    let found: Vec<&str> = found
        .iter()
        .map(|line| std::str::from_utf8(line).unwrap())
        .collect();
    assert_eq!(found, expected);
}

#[test]
fn at_the_start_there_is_no_line() {
    // The kernel has it in a `static`, so it must be a constant.
    static NOTHING: Lines = Lines::new();
    holds(&NOTHING, &[]);
    assert_eq!(all_bytes(&NOTHING), []);
}

#[test]
fn a_character_10_follows_each_line() {
    let lines = with(&["hyle: booted", "", " two  words "]);
    assert_eq!(all_bytes(&lines), b"hyle: booted\n\n two  words \n");
    holds(&lines, &["hyle: booted", "", " two  words "]);
    let all: String = (' '..='~').collect();
    holds(&with(&[&all]), &[&all]);
}

/// 2,048 bytes fit, with those after the lines. One more, and the oldest line goes.
#[test]
fn lines_are_dropped_from_2049_bytes_on() {
    let (first, second) = ("a".repeat(1023), "b".repeat(1023));
    let mut lines = with(&[&first, &second]);
    assert_eq!(all_bytes(&lines).len(), MOST);
    holds(&lines, &[&first, &second]);
    lines.add("");
    holds(&lines, &[&second, ""]);
    let longer = "b".repeat(1024);
    holds(&with(&[&first, &longer]), &[&longer]);
}

/// Only as many as needed, and never a part of one.
#[test]
fn whole_lines_are_dropped_and_the_oldest_first() {
    // 100 lines of 20 bytes, so 48 bytes are free.
    let texts: Vec<String> = (0..100)
        .map(|n| format!("line {n:>3} 1234567890"))
        .collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    let lines = with(&texts);
    assert_eq!(all_bytes(&lines).len(), 2000);
    for (length, dropped) in [
        (0, 0),
        (47, 0),
        (48, 1),
        (67, 1),
        (68, 2),
        (147, 5),
        (148, 6),
        (2026, 99),
        (2027, 99),
        (2028, 100),
        (2047, 100),
    ] {
        let mut lines = with(&texts);
        let new = "x".repeat(length);
        lines.add(&new);
        let expected = [&texts[dropped..], &[&new[..]]].concat();
        holds(&lines, &expected);
    }
}

#[test]
fn a_long_line_keeps_its_first_2047_bytes() {
    let text: String = ('0'..='~').cycle().take(6000).collect();
    for length in [2046, 2047, 2048, 2049, 4095, 4096, 4097, 6000] {
        let text = &text[..length];
        let kept = &text[..length.min(2047)];
        holds(&with(&[text]), &[kept]);
        // It takes all of the room, except that one of 2,046 leaves a single byte.
        let expected = if length == 2046 {
            &["", kept][..]
        } else {
            &[kept]
        };
        holds(&with(&["before", "", text]), expected);
        // The next line drops it, however short that is, or not.
        let expected = if length == 2046 {
            &[kept, ""][..]
        } else {
            &[""]
        };
        holds(&with(&[text, ""]), expected);
        holds(&with(&[text, "after"]), &["after"]);
        holds(&with(&[text, text]), &[kept]);
    }
}

/// An empty line has its character 10 too.
#[test]
fn an_empty_line_takes_1_byte() {
    let mut lines = Lines::new();
    for count in 1..=MOST {
        lines.add("");
        assert_eq!(all_bytes(&lines).len(), count);
    }
    assert_eq!(remembered(&lines).len(), MOST);
    lines.add("");
    assert_eq!(remembered(&lines), vec![Vec::new(); MOST]);
    lines.add("ab");
    let found = remembered(&lines);
    assert_eq!(found.len(), MOST - 2);
    assert_eq!(found.last().unwrap(), b"ab");
}

/// "It remembers and hands over the bytes as they are", also those that it cannot draw.
#[test]
fn bytes_are_kept_as_they_are() {
    let texts = ["a\tb\u{1}\u{7f}\u{0}c\u{1b}[0m\r", "é€😀", "next"];
    holds(&with(&texts), &texts);
    assert_eq!(all_bytes(&with(&["é"])), [0xc3, 0xa9, 10]);
    // The limit counts bytes, and not letters. It can cut a letter.
    for before in 0..4 {
        for letter in ["é", "€", "😀"] {
            let text = ["x".repeat(before), letter.repeat(1500)].concat();
            let mut lines = with(&["first", &text]);
            assert_eq!(remembered(&lines), [&text.as_bytes()[..2047]]);
            lines.add("last");
            assert_eq!(remembered(&lines), [b"last"]);
        }
    }
}

/// A character 10 inside a line ends it there, so no line ever has one inside.
///
/// It is not tried whether what follows is the next line, or is left out.
#[test]
fn a_character_10_ends_a_line() {
    for (text, first) in [
        ("ab\ncd", "ab"),
        ("ab\n", "ab"),
        ("\ncd", ""),
        ("a\nb\nc", "a"),
    ] {
        let lines = with(&["before", text]);
        let found = remembered(&lines);
        assert_eq!(found[0], b"before");
        assert_eq!(found[1], first.as_bytes(), "{text:?}");
        assert!(found.iter().flatten().all(|byte| *byte != 10), "{text:?}");
        let bytes = all_bytes(&lines);
        assert!(bytes.starts_with(format!("before\n{first}\n").as_bytes()));
    }
    // Near the limit, whole lines are left all the same.
    let long = "x".repeat(2046);
    for text in [
        format!("{long}\n{long}"),
        format!("a\n{long}"),
        "\n".repeat(5000),
    ] {
        for line in remembered(&with(&["before", &text, "last"])) {
            assert!(!line.contains(&10));
        }
    }
}

/// The list on paper: whole lines, without any thought about where the bytes are.
fn add_on_paper(paper: &mut VecDeque<String>, text: &str) {
    paper.push_back(text.chars().take(2047).collect());
    while paper.iter().map(|line| line.len() + 1).sum::<usize>() > MOST {
        paper.pop_front();
    }
}

/// Lines as the kernel writes them, very short ones, and some near the limit.
fn any_line() -> impl Strategy<Value = String> {
    let length = prop_oneof![
        8 => 0..120_usize,
        3 => 0..3_usize,
        2 => 500..1100_usize,
        1 => 2040..2055_usize,
        1 => 2000..5000_usize,
    ];
    (length, 0..95_u8).prop_map(|(length, first)| {
        let letters = (b' '..=b'~').cycle().skip(first.into()).take(length);
        letters.map(char::from).collect()
    })
}

proptest! {
    #![proptest_config(config(400))]

    #[test]
    fn random_lines_are_remembered_as_on_paper(
        texts in prop::collection::vec(any_line(), 1..80),
    ) {
        let mut lines = Lines::new();
        let mut paper = VecDeque::new();
        for text in &texts {
            lines.add(text);
            add_on_paper(&mut paper, text);
            let found = remembered(&lines);
            let is_same = found.iter().map(Vec::as_slice).eq(paper.iter().map(String::as_bytes));
            prop_assert!(is_same, "after a line of {} bytes", text.len());
        }
    }
}
