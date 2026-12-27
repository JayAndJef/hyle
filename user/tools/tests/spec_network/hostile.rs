//! A server that takes good answers, and changes, cuts and repeats bytes.
//!
//! A small reader of its own says for each answer whether it is whole, broken, or something that
//! the page leaves open. The variable `PROPTEST_CASES` changes how many answers there are.

use proptest::prelude::*;
use proptest::sample::{Index, select};
use protocol::network::RESET;

use crate::net::{After, OLD, Online, in_pieces};

/// What a program must make of an answer.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// It is this page.
    Whole(Vec<u8>),
    /// It is not a page, or not all of it.
    Broken,
    /// Some programs understand it, and others do not. Nothing may be damaged all the same.
    Open,
}

use Verdict::{Broken, Open, Whole};

/// Takes a line with its end off the start.
fn line<'b>(rest: &mut &'b [u8]) -> Option<&'b [u8]> {
    let end = rest.windows(2).position(|two| two == b"\r\n")?;
    let line = &rest[..end];
    *rest = &rest[end + 2..];
    Some(line)
}

fn is_plain(text: &[u8]) -> bool {
    text.iter().all(|byte| matches!(byte, b' '..=b'~'))
}

/// Judges everything that comes through one connection.
fn judge(answer: &[u8], after: After) -> Verdict {
    let mut rest = answer;
    let has_head = [&b"\n\r\n"[..], b"\n\n"]
        .iter()
        .any(|end| answer.windows(end.len()).any(|part| part == *end));
    if !has_head {
        return Broken;
    }
    let Some(status) = line(&mut rest).filter(|line| is_plain(line)) else {
        return Open;
    };
    let is_known = status.starts_with(b"HTTP/1.1 ") || status.starts_with(b"HTTP/1.0 ");
    let is_formed = is_known
        && status.len() >= 13
        && status[9..12].iter().all(u8::is_ascii_digit)
        && status[12] == b' ';
    if !is_formed {
        return Open;
    }
    let (mut lengths, mut encodings, mut location) = (Vec::new(), Vec::new(), false);
    loop {
        let Some(header) = line(&mut rest) else {
            return Open;
        };
        if header.is_empty() {
            break;
        }
        let text = std::str::from_utf8(header).unwrap_or("");
        let Some((name, value)) = text.split_once(':').filter(|_| is_plain(header)) else {
            return Open;
        };
        let is_name = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
        if name.is_empty() || !name.bytes().all(is_name) {
            return Open;
        }
        let value = value.trim_matches(' ').to_ascii_lowercase();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => lengths.push(value),
            "transfer-encoding" => encodings.push(value),
            "location" => location = true,
            _ => {}
        }
    }
    if &status[9..12] != b"200" {
        // The page follows some of these, and says nothing about those that come before others.
        return if location || status[9] < b'2' {
            Open
        } else {
            Broken
        };
    }
    match (&lengths[..], &encodings[..]) {
        ([], []) if after == After::End => Whole(rest.into()),
        ([], []) => Broken,
        ([length], []) => {
            if length.is_empty() || !length.bytes().all(|byte| byte.is_ascii_digit()) {
                return Broken;
            }
            let length = length.parse::<u128>().unwrap_or(u128::MAX);
            match usize::try_from(length) {
                Ok(length) if length <= rest.len() => Whole(rest[..length].into()),
                _ => Broken,
            }
        }
        ([], [encoding]) if encoding == "chunked" => pieces(rest),
        _ => Open,
    }
}

/// Judges a page in pieces.
fn pieces(mut rest: &[u8]) -> Verdict {
    let mut page = Vec::new();
    loop {
        if !rest.contains(&b'\n') {
            return Broken;
        }
        let Some(size) = line(&mut rest).filter(|line| is_plain(line)) else {
            return Open;
        };
        let digits = size.split(|byte| *byte == b';').next().unwrap();
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_hexdigit) || digits.len() > 16 {
            return Open;
        }
        let size = u64::from_str_radix(std::str::from_utf8(digits).unwrap(), 16).unwrap();
        if size == 0 {
            break;
        }
        let size = usize::try_from(size).unwrap();
        let Some((piece, others)) = rest.split_at_checked(size) else {
            return Broken;
        };
        page.extend(piece);
        rest = match others {
            [b'\r', b'\n', others @ ..] => others,
            [b'\n', ..] => return Open,
            _ => return Broken,
        };
    }
    // Lines can follow, and then an empty one. Without it, nothing of the page is missing.
    if rest.starts_with(b"\r\n") {
        Whole(page)
    } else {
        Open
    }
}

/// How the other computer changes its answer.
#[derive(Clone, Debug)]
enum Change {
    Set(Index, u8),
    Insert(Index, Vec<u8>),
    Remove(Index, usize),
    Repeat(Index, usize),
    Cut(Index),
    Swap(Index, Index),
}

impl Change {
    fn apply(&self, bytes: &mut Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        let length = bytes.len();
        let range = |start: &Index, count: usize| {
            let start = start.index(length);
            start..(start + count).min(length)
        };
        match self {
            Self::Set(place, byte) => bytes[place.index(length)] = *byte,
            Self::Insert(place, more) => {
                let place = place.index(length);
                bytes.splice(place..place, more.iter().copied());
            }
            Self::Remove(place, count) => drop(bytes.drain(range(place, *count))),
            Self::Repeat(place, count) => {
                let range = range(place, *count);
                let copy = bytes[range.clone()].to_vec();
                bytes.splice(range.end..range.end, copy);
            }
            Self::Cut(place) => bytes.truncate(place.index(length)),
            Self::Swap(one, other) => bytes.swap(one.index(length), other.index(length)),
        }
    }
}

fn change() -> impl Strategy<Value = Change> {
    // Bytes that have a meaning come more often than others.
    let byte = prop_oneof![select(&b"\r\n :;,0123456789abcdefx-+"[..]), any::<u8>()];
    let bytes = prop_oneof![
        prop::collection::vec(any::<u8>(), 1..5),
        select(
            &[
                "\r\n",
                "\r\n\r\n",
                "0\r\n\r\n",
                "Content-Length: 3\r\n",
                "\r",
                "\n"
            ][..]
        )
        .prop_map(|text| text.as_bytes().to_vec()),
    ];
    let place = any::<Index>;
    prop_oneof![
        3 => (place(), byte).prop_map(|(place, byte)| Change::Set(place, byte)),
        2 => (place(), bytes).prop_map(|(place, bytes)| Change::Insert(place, bytes)),
        2 => (place(), 1..20_usize).prop_map(|(place, count)| Change::Remove(place, count)),
        2 => (place(), 1..60_usize).prop_map(|(place, count)| Change::Repeat(place, count)),
        1 => place().prop_map(Change::Cut),
        1 => (place(), place()).prop_map(|(one, other)| Change::Swap(one, other)),
    ]
}

/// A good answer in one of the three forms, with a body in parts of any size.
fn good() -> impl Strategy<Value = Vec<u8>> {
    let part = prop_oneof![
        prop::collection::vec(any::<u8>(), 1..40),
        prop::collection::vec(any::<u8>(), 200..300),
        Just(b"0\r\n\r\n".to_vec()),
    ];
    let parts = prop::collection::vec(part, 0..5);
    (parts, 0..3_u8, any::<bool>()).prop_map(|(parts, form, has_more)| {
        let mut answer = b"HTTP/1.1 200 OK\r\nServer: paper\r\n".to_vec();
        let mut body = parts.concat();
        match form {
            0 => answer.extend(format!("Content-Length: {}\r\n", body.len()).bytes()),
            1 => {
                answer.extend(b"Transfer-Encoding: chunked\r\n");
                body.clear();
                for part in &parts {
                    body.extend(format!("{:x}\r\n", part.len()).bytes());
                    body.extend(part);
                    body.extend(b"\r\n");
                }
                body.extend(b"0\r\n\r\n");
            }
            _ => {}
        }
        if has_more {
            answer.extend(b"Connection: close\r\n");
        }
        answer.extend(b"\r\n");
        answer.extend(body);
        answer
    })
}

/// A good answer with up to three changes, the size of its pieces, and what comes after them.
fn changed() -> impl Strategy<Value = (Vec<u8>, usize, After)> {
    let changes = prop::collection::vec(change(), 0..4);
    let size = prop_oneof![1..8_usize, 8..400_usize];
    let after = select(&[After::End, After::Fails(RESET)][..]);
    (good(), changes, size, after).prop_map(|(mut answer, changes, size, after)| {
        for change in &changes {
            change.apply(&mut answer);
        }
        (answer, size, after)
    })
}

/// Runs `fetch` twice, once into a file, and checks both against the reader above.
fn check(online: &Online, answer: &[u8], size: usize, after: After) {
    let verdict = judge(answer, after);
    let shown = String::from_utf8_lossy(answer).into_owned();
    let bytes = answer.to_vec();
    online.net().site = Box::new(move |_, _| in_pieces(&bytes, size, after));
    online.world.write("old", OLD.as_bytes());
    let (result, out, errors) = online.run_bytes("fetch 10.0.2.2/");
    let (into_file, nothing, _) = online.run_bytes("fetch -o old 10.0.2.2/");
    assert_eq!((into_file, nothing.len()), (result, 0), "{shown:?}");
    assert_eq!(errors.is_empty(), result == 0, "{shown:?}: {errors}");
    let old = online.world.read("old");
    match result {
        0 => assert!(old == out, "{shown:?}"),
        1 => assert_eq!(old, OLD.as_bytes(), "{shown:?}"),
        _ => panic!("{shown:?}: the result is {result}"),
    }
    assert_eq!(online.world.paths(), "old", "{shown:?}");
    match verdict {
        Whole(page) => assert!(
            result == 0 && page == out,
            "{shown:?} is whole, but: {result}, {errors}"
        ),
        Broken => assert_eq!(result, 1, "{shown:?} is broken"),
        Open => {}
    }
}

/// How many answers there are at most in one case. The stand-ins have room for about 90 programs.
const MANY: usize = 30;

/// Says how many cases each random test has.
fn cases() -> u32 {
    let wanted = std::env::var("PROPTEST_CASES").ok();
    wanted.map_or(300, |count| count.parse().unwrap())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: cases(),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn a_changed_answer_does_no_harm(answers in prop::collection::vec(changed(), 1..MANY)) {
        let online = Online::saying("");
        for (answer, size, after) in answers {
            check(&online, &answer, size, after);
        }
    }

    #[test]
    fn nonsense_does_no_harm(
        answers in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..300), 1..MANY),
        has_start in any::<bool>(),
    ) {
        let online = Online::saying("");
        let start = if has_start { &b"HTTP/1.1 200 OK\r\n"[..] } else { b"" };
        for nonsense in answers {
            check(&online, &[start, &nonsense].concat(), 100, After::End);
        }
    }
}

#[test]
fn the_reader_of_these_tests_knows_the_three_forms() {
    let ok = "HTTP/1.1 200 OK\r\n";
    for (answer, after, verdict) in [
        (
            "Content-Length: 2\r\n\r\nabc",
            After::End,
            Whole(b"ab".into()),
        ),
        ("Content-Length: 4\r\n\r\nabc", After::End, Broken),
        (
            "Transfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
            After::End,
            Whole(b"abc".into()),
        ),
        (
            "Transfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n",
            After::End,
            Broken,
        ),
        ("\r\nabc", After::End, Whole(b"abc".into())),
        ("\r\nabc", After::Fails(RESET), Broken),
    ] {
        assert_eq!(
            judge(format!("{ok}{answer}").as_bytes(), after),
            verdict,
            "{answer:?}"
        );
    }
}
