//! Which answers `fetch` understands, and when an answer is complete.

use protocol::Error;
use protocol::network::{NO_NETWORK, RESET, TIMED_OUT};
use protocol::pipes::NO_READER;

use crate::net::{After, OLD, Online, Reply, in_pieces, page, reply};
use crate::world::ran;

/// The text of the pages below.
const BODY: &str = "first line\r\n\r\n0\r\n\r\nlast";

/// The same page in the three forms. Each part of the third one has another form of length.
fn forms() -> [(&'static str, String); 3] {
    [
        ("length", page(BODY)),
        (
            "pieces",
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n\
             c\r\nfirst line\r\n\r\n\
             0000A;name=value\r\n\r\n0\r\n\r\nlas\r\n\
             1\r\nt\r\n\
             0\r\nAfter: all\r\n\r\n"
                .into(),
        ),
        (
            "end",
            format!("HTTP/1.0 200 OK\r\nServer: old\r\n\r\n{BODY}"),
        ),
    ]
}

/// Checks that a page is not printed as if it were whole, and that an old file stays.
#[track_caller]
fn check_broken(answer: impl AsRef<[u8]>, after: After) {
    let answer = answer.as_ref().to_vec();
    let text = String::from_utf8_lossy(&answer).into_owned();
    let online = Online::new(move |_, _| in_pieces(&answer, usize::MAX, after));
    let (result, _, errors) = online.run_bytes("fetch 10.0.2.2/");
    assert_eq!(result, 1, "{text:?}");
    assert!(errors.starts_with("fetch: "), "{text:?}: {errors}");
    let (result, out, errors) = online.run_bytes("fetch -o old 10.0.2.2/");
    assert_eq!((result, out.len()), (1, 0), "{text:?}");
    assert!(errors.starts_with("fetch: "), "{text:?}: {errors}");
    assert_eq!(online.world.read("old"), OLD.as_bytes(), "{text:?}");
}

#[test]
fn all_forms_in_pieces_of_every_size() {
    for (form, answer) in forms() {
        for size in 1..=answer.len() {
            let answer = answer.clone();
            let online = Online::new(move |_, _| in_pieces(&answer, size, After::End));
            assert_eq!(
                online.run("fetch 10.0.2.2/"),
                ran(0, BODY, ""),
                "{form}, {size}"
            );
            assert_eq!(
                online.run("fetch -o old 10.0.2.2/"),
                ran(0, "", ""),
                "{form}, {size}"
            );
            assert_eq!(online.world.tree("/home"), [("old".into(), BODY.into())]);
        }
    }
}

#[test]
fn a_connection_that_breaks_off_at_any_place() {
    for (form, answer) in forms() {
        let head = answer.find("\r\n\r\n").unwrap() + 4;
        for length in 0..answer.len() {
            let part = &answer.as_bytes()[..length];
            for error in [RESET, TIMED_OUT, NO_NETWORK, Error::Gone] {
                // Behind the last piece, only two bytes are missing that say nothing.
                if form != "pieces" || length < answer.len() - "After: all\r\n\r\n".len() {
                    check_broken(part, After::Fails(error));
                }
            }
            // Without a length, a proper end of the connection is the end of the page.
            let is_whole = form == "end" && length >= head;
            let is_nearly_whole =
                form == "pieces" && length >= answer.len() - "After: all\r\n\r\n".len();
            if !is_whole && !is_nearly_whole {
                check_broken(part, After::End);
            }
        }
    }
    // The last form is not whole either if all bytes are there, but not the end.
    check_broken(&forms()[2].1, After::Fails(RESET));
}

#[test]
fn what_was_right_is_printed_before_it_breaks_off() {
    let answer = "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nhalf";
    let online = Online::saying(answer);
    let found = online.run("fetch 10.0.2.2/");
    assert_eq!(found.result, 1);
    assert!("half".starts_with(&found.out), "{}", found.out);
}

#[test]
fn small_differences_in_the_form() {
    for answer in [
        "HTTP/1.1 200 OK\r\nCONTENT-LENGTH:4\r\n\r\ntext",
        "HTTP/1.1 200 OK\r\ncontent-length: \t 4 \t\r\n\r\ntext",
        "HTTP/1.1 200 \r\nContent-Length: 4\r\n\r\ntext",
        "HTTP/1.1 200 Everything is fine\r\nContent-Length: 0004\r\n\r\ntext",
        "HTTP/1.0 200 OK\r\nContent-Length: 4\r\n\r\ntext",
        "HTTP/1.1 200 OK\r\nX-Content-Length: 9\r\nContent-Length: 4\r\nY: Content-Length: 1\r\n\r\ntext",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n\r\n4\r\ntext\r\n0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nLocation: http://10.0.2.9/\r\nContent-Length: 4\r\n\r\ntext",
        // What follows does not belong to the page.
        "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ntextHTTP/1.1 404 Not Found\r\n\r\n",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\ntext\r\n0\r\n\r\nmore",
    ] {
        let online = Online::saying(answer);
        assert_eq!(
            online.run("fetch 10.0.2.2/"),
            ran(0, "text", ""),
            "{answer:?}"
        );
        assert_eq!(online.asked().len(), 1, "{answer:?}");
    }
}

#[test]
fn an_empty_page() {
    for answer in [
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        "HTTP/1.1 200 OK\r\n\r\n",
    ] {
        let online = Online::saying(answer);
        assert_eq!(online.run("fetch 10.0.2.2/"), ran(0, "", ""));
        assert_eq!(online.run("fetch -o old 10.0.2.2/"), ran(0, "", ""));
        assert_eq!(online.world.tree("/home"), [("old".into(), String::new())]);
    }
}

#[test]
fn every_byte_arrives_as_it_is() {
    let body: Vec<u8> = (0..=255).cycle().take(200_000).collect();
    let mut answer = page("").replace(" 0", " 200000").into_bytes();
    answer.extend(&body);
    let online = Online::saying(&answer);
    let (result, out, errors) = online.run_bytes("fetch 10.0.2.2/");
    assert_eq!((result, errors.as_str()), (0, ""));
    assert!(out == body);
    assert_eq!(online.run("fetch -o new 10.0.2.2/"), ran(0, "", ""));
    assert!(online.world.read("new") == body);
    assert_eq!(online.run("fetch 10.0.2.2/ > other"), ran(0, "", ""));
    assert!(online.world.read("other") == body);
}

#[test]
fn wrong_lengths() {
    let huge = "9".repeat(40);
    for length in [
        "",
        "-1",
        "+4",
        "4x",
        "x",
        "0x4",
        "4 4",
        "4,5",
        "4.0",
        "5",
        "65536",
        // Is 4 if somebody computes with 64 or 32 bits.
        "18446744073709551620",
        "4294967300",
        "18446744073709551615",
        "9223372036854775808",
        &huge,
    ] {
        check_broken(
            format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\ntext"),
            After::End,
        );
    }
    // Two lengths. Nobody knows which one is right.
    for lengths in [[4, 8], [8, 4]] {
        let [one, other] = lengths;
        check_broken(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {one}\r\nContent-Length: {other}\r\n\r\nall text"
            ),
            After::End,
        );
    }
}

#[test]
fn wrong_pieces() {
    for pieces in [
        "",
        "\r\n",
        "4\r\ntext",
        "4\r\ntext\r\n",
        "4\r\ntext0\r\n\r\n",
        "4\r\ntextmore\r\n0\r\n\r\n",
        "3\r\ntext\r\n0\r\n\r\n",
        "6\r\ntext\r\n0\r\n\r\n",
        "-4\r\ntext\r\n0\r\n\r\n",
        "+4\r\ntext\r\n0\r\n\r\n",
        "0x4\r\ntext\r\n0\r\n\r\n",
        "g\r\ntext\r\n0\r\n\r\n",
        "4 4\r\ntext\r\n0\r\n\r\n",
        ";\r\ntext\r\n0\r\n\r\n",
        "4\r\ntext\r\n\r\n",
        "10000000000000004\r\ntext\r\n0\r\n\r\n",
        "100000004\r\ntext\r\n0\r\n\r\n",
        "ffffffffffffffff\r\ntext\r\n0\r\n\r\n",
        "fffffffffffffffe\r\ntext\r\n0\r\n\r\n",
        "4\r\ntext\r\nffffffffffffffff\r\ntext\r\n0\r\n\r\n",
        "text",
    ] {
        check_broken(
            format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{pieces}"),
            After::End,
        );
    }
}

#[test]
fn pieces_together_with_a_length_never_show_the_frame() {
    for headers in [
        "Transfer-Encoding: chunked\r\nContent-Length: 4",
        "Content-Length: 4\r\nTransfer-Encoding: chunked",
        "Content-Length: 14\r\nTransfer-Encoding: chunked",
    ] {
        let online = Online::saying(format!(
            "HTTP/1.1 200 OK\r\n{headers}\r\n\r\n4\r\ntext\r\n0\r\n\r\n"
        ));
        let found = online.run("fetch 10.0.2.2/");
        if found.result == 0 {
            assert_eq!(found.out, "text", "{headers}");
        }
    }
}

#[test]
fn a_form_that_nobody_asked_for_is_no_page() {
    // The bytes would look like a page, but are packed.
    for headers in [
        "Transfer-Encoding: gzip",
        "Transfer-Encoding: gzip, chunked",
    ] {
        check_broken(
            format!("HTTP/1.1 200 OK\r\n{headers}\r\n\r\n4\r\ntext\r\n0\r\n\r\n"),
            After::End,
        );
    }
}

#[test]
fn answers_that_are_not_http() {
    for answer in [
        "",
        "\r\n",
        "\r\n\r\n",
        "text",
        "200 OK\r\n\r\ntext",
        "SSH-2.0-OpenSSH_9.9\r\n",
        "HTTP/1.1\r\n\r\ntext",
        "HTTP/1.1 OK\r\n\r\ntext",
        "HTTP/1.1 2000 OK\r\n\r\ntext",
        "HTTP/1.1 20 OK\r\n\r\ntext",
        "<html>200</html>",
        "\0\0\0\0",
        "HTTPS/1.1 200 OK\r\n\r\ntext",
    ] {
        check_broken(answer, After::End);
    }
    check_broken([0xff; 100], After::End);
}

#[test]
fn another_status_is_printed_instead_of_the_page() {
    for (status, printed) in [
        ("404 Not Found", "404 Not Found"),
        ("500 Internal Server Error", "500 Internal Server Error"),
        ("201 Created", "201 Created"),
        ("206 Partial Content", "206 Partial Content"),
        ("304 Not Modified", "304 Not Modified"),
        ("999 X", "999 X"),
    ] {
        let online = Online::saying(format!(
            "HTTP/1.1 {status}\r\nContent-Length: 6\r\n\r\nsecret"
        ));
        let expected = format!("fetch: {printed}\n");
        assert_eq!(online.run("fetch 10.0.2.2/"), ran(1, "", &expected));
        assert_eq!(online.run("fetch -o old 10.0.2.2/"), ran(1, "", &expected));
        assert_eq!(online.run("fetch -o new 10.0.2.2/"), ran(1, "", &expected));
        assert_eq!(online.world.tree("/home"), [("old".into(), OLD.into())]);
    }
    let online = Online::saying("HTTP/1.1 404\r\n\r\n");
    assert!(online.fails("fetch 10.0.2.2/").contains("404"));
}

#[test]
fn a_status_cannot_control_the_terminal() {
    // The page allows codes only in what was asked for, and that goes to `stdout`.
    let online = Online::saying("HTTP/1.1 404 \x1b[2J\x07\x08\x7fgone\r\n\r\n");
    let errors = online.fails("fetch 10.0.2.2/");
    let is_harmless = |one: char| one == '\n' || !one.is_control();
    assert!(errors.chars().all(is_harmless), "{errors:?}");
    assert_eq!(errors.matches('\n').count(), 1, "{errors:?}");
}

#[test]
fn a_long_status_or_one_without_text() {
    let mut answer = b"HTTP/1.1 404 ".to_vec();
    answer.extend([0xff, 0xc3, 0x28]);
    answer.extend(b"\r\n\r\n");
    let online = Online::saying(answer);
    // The tests read the messages as text, so bytes that are none would fail.
    online.fails("fetch 10.0.2.2/");
}

/// Sends the first bytes, and then the same piece again and again.
fn endless(start: &str, piece: &str) -> Reply {
    let piece = piece.repeat(4_000 / piece.len());
    let more = std::iter::repeat_with(move || piece.clone().into_bytes());
    Reply {
        pieces: Box::new(std::iter::once(start.into()).chain(more)),
        after: After::End,
    }
}

#[test]
fn a_head_without_end() {
    // A program has 64 MiB, so it would crash in the end.
    for (start, piece) in [
        ("", "x"),
        ("", "\0"),
        ("", "\r\n"),
        ("HTTP/1.1 200 ", "x"),
        ("HTTP/1.1 200 OK\r\n", "x"),
        ("HTTP/1.1 200 OK\r\n", "Name: value\r\n"),
        ("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n", "0"),
        (
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4;",
            "x",
        ),
        ("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n", "x"),
        (
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n",
            "Name: value\r\n",
        ),
        ("HTTP/1.1 302 Found\r\n", "Location: /a\r\n"),
        ("HTTP/1.1 302 Found\r\nLocation: /", "a"),
    ] {
        let online = Online::new(move |_, _| endless(start, piece));
        online.fails("fetch 10.0.2.2/");
        online.fails("fetch -o old 10.0.2.2/");
        assert_eq!(
            online.world.read("old"),
            OLD.as_bytes(),
            "{start:?} {piece:?}"
        );
    }
}

#[test]
fn a_page_without_end() {
    for (start, piece) in [
        ("HTTP/1.1 200 OK\r\n\r\n", "x"),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 18446744073709551615\r\n\r\n",
            "x",
        ),
        (
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
            "1\r\nx\r\n",
        ),
    ] {
        // It ends as soon as nobody reads the text any more, and says nothing.
        let online = Online::new(move |_, _| endless(start, piece));
        online.world.refuse_output_after(10_000, NO_READER);
        let (result, _, errors) = online.run_bytes("fetch 10.0.2.2/");
        assert_eq!((result, errors.as_str()), (141, ""), "{start:?}");
        // It ends as soon as there is no room any more.
        let online = Online::with(crate::world::World::with_limit(400), move |_, _| {
            endless(start, piece)
        });
        online.fails("fetch -o old 10.0.2.2/");
        assert_eq!(online.world.read("old"), OLD.as_bytes());
    }
}

#[test]
fn a_page_that_cannot_be_printed_is_an_error() {
    let online = Online::saying(page("text"));
    online.world.refuse_output(Error::Gone);
    assert_eq!(online.run("fetch 10.0.2.2/").result, 1);
}

#[test]
fn an_answer_with_many_lines_at_its_start() {
    let lines: String = (0..100)
        .map(|line| format!("X-{line}: {}\r\n", "v".repeat(60)))
        .collect();
    let answer = format!("HTTP/1.1 200 OK\r\n{lines}Content-Length: 4\r\n\r\ntext");
    let online = Online::new(move |_, _| reply(&answer));
    assert_eq!(online.run("fetch 10.0.2.2/"), ran(0, "text", ""));
}
