//! `cat` and `echo`, and what happens when the output does not arrive.

use protocol::files::FULL;
use protocol::start_page::Streams;
use protocol::{Error, streams};

use crate::others_on_paper::{ERRORS, INPUT, OUTPUT};
use crate::world::{World, ran, stream_at};

#[test]
fn cat_prints_files_and_what_is_typed() {
    let world = World::with(&["a", "b"]);
    assert_eq!(world.run("cat a b a"), ran(0, "aba", ""));
    world.type_in(&["one\n", "two\n"]);
    assert_eq!(world.run("cat"), ran(0, "one\ntwo\n", ""));
    world.type_in(&["one\n"]);
    assert_eq!(world.run("cat a - b"), ran(0, "aone\nb", ""));
    // After the end, somebody at a terminal can type more.
    world.type_in(&["one\n", "", "two\n"]);
    assert_eq!(world.run("cat - a -"), ran(0, "one\natwo\n", ""));
}

#[test]
fn cat_says_what_is_wrong() {
    let world = World::with(&["a", "d/x"]);
    let same = "the output goes into the same file, so this would never end";
    for (line, message) in [
        ("cat -n a", "-n: there is no such option"),
        ("cat a --number", "--number: there is no such option"),
        ("cat none", "none: not found"),
        ("cat d", "d: is a folder"),
        ("cat a/", "a/: not a folder"),
        ("cat ''", ": not found"),
        ("cat a >> a", &format!("a: {same}")),
        ("cat < a >> a", &format!("-: {same}")),
        ("cat d/../a >> a", &format!("d/../a: {same}")),
    ] {
        world.fails(line, &format!("cat: {message}"));
    }
    assert_eq!(world.read("a"), b"a");
    let ran = world.run("cat none a d");
    let message = "cat: none: not found\ncat: d: is a folder\n";
    assert_eq!(ran, self::ran(1, "a", message));
}

#[test]
fn cat_copies_in_large_pieces_and_loses_nothing() {
    let world = World::new();
    let contents: Vec<u8> = (0..1_000_000_u32)
        .map(|number| (number % 253) as u8)
        .collect();
    world.write("a", &contents);
    world.quietly("cat a a > b");
    assert!(world.read("b") == [&contents[..], &contents[..]].concat());
    let protocol = streams::NUMBER.get();
    assert_eq!(world.count(protocol, streams::READ), 2 * 5);
    assert_eq!(world.count(protocol, streams::WRITE), 2 * 4);
}

#[test]
fn cat_goes_on_after_a_file_that_cannot_be_read_to_its_end() {
    let world = World::with(&["b"]);
    world.write("a", &[b'a'; 400_000]);
    world.refuse(streams::NUMBER.get(), streams::READ, 1, Error::OutOfMemory);
    let ran = world.run("cat a b > c");
    assert_eq!(ran, self::ran(1, "", "cat: a: no RAM is left\n"));
    let expected = [&[b'a'; 262_144][..], b"b"].concat();
    assert!(world.read("c") == expected);
}

#[test]
fn many_files_need_no_more_streams_than_one() {
    let world = World::with(&["a"]);
    let ran = world.run(&format!("cat{}", " a".repeat(70)));
    assert_eq!(ran, self::ran(0, &"a".repeat(70), ""));
}

#[test]
fn a_tool_says_that_its_output_is_not_complete() {
    let world = World::with_limit(20);
    world.write("a", &[b'a'; 32_768]);
    let message = "the output is not complete: no room is left\n";
    let ran = world.run("cat a a a > b");
    assert_eq!(ran, self::ran(1, "", &format!("cat: {message}")));
    // The disk is full now.
    let ran = world.run("echo hello > /home/b");
    assert_eq!(ran.result, 0, "it makes the file empty first");
    world.refuse(streams::NUMBER.get(), streams::WRITE, 0, FULL);
    let ran = world.run("echo hello > b");
    assert_eq!(ran, self::ran(1, "", &format!("echo: {message}")));
    world.refuse(streams::NUMBER.get(), streams::WRITE, 0, FULL);
    let ran = world.run("ls > b");
    assert_eq!(ran, self::ran(2, "", &format!("ls: {message}")));
}

#[test]
fn without_anybody_for_the_output_all_tools_end_quietly() {
    let world = World::with(&["a", "b"]);
    world.refuse_output(Error::Gone);
    for line in ["cat a b", "echo a", "ps", "free", "date", "clear"] {
        assert_eq!(world.run(line), ran(1, "", ""), "{line}");
    }
    for line in ["ls", "ls a", "ls -l"] {
        assert_eq!(world.run(line), ran(2, "", ""), "{line}");
    }
    world.end(3);
    assert_eq!(world.run("cat a").result, 1);
}

#[test]
fn a_program_without_streams_has_nothing_to_read() {
    let world = World::new();
    let streams = Streams {
        stdin: None,
        stdout: stream_at("terminal/1", OUTPUT),
        stderr: stream_at("terminal/1", ERRORS),
    };
    let ran = world.run_with_streams(&["cat"], streams);
    let message = "cat: -: there is no stream for reading\n";
    assert_eq!(ran, self::ran(1, "", message));
    // There is no log on paper, so all of this is lost.
    let ran = world.run_with_streams(&["echo", "a"], Streams::default());
    assert_eq!(ran, self::ran(1, "", ""));
}

#[test]
fn cat_finds_nothing_in_a_stdin_that_leads_nowhere() {
    let world = World::with(&["a"]);
    for words in [&["cat"][..], &["cat", "-"]] {
        assert_eq!(world.run_without_input(words), ran(0, "", ""), "{words:?}");
    }
    // It goes on with the files.
    let ran = world.run_without_input(&["cat", "-", "a", "-"]);
    assert_eq!(ran, self::ran(0, "a", ""));
    // Without any stream for reading, it says so as before.
    let streams = Streams {
        stdin: None,
        ..World::streams()
    };
    let ran = world.run_with_streams(&["cat", "-"], streams);
    let message = "cat: -: there is no stream for reading\n";
    assert_eq!(ran, self::ran(1, "", message));
}

#[test]
fn echo_prints_its_arguments() {
    let world = World::new();
    assert_eq!(world.run("echo"), ran(0, "\n", ""));
    assert_eq!(world.run("echo a -n"), ran(0, "a -n\n", ""));
    assert_eq!(world.run("echo -nn -n a b"), ran(0, "a b", ""));
    assert_eq!(world.run("echo - -n"), ran(0, "- -n\n", ""));
    let ran = world.run_words(&["echo", "a  b", "", "\x1b[1mc"]);
    assert_eq!(ran, self::ran(0, "a  b  \x1b[1mc\n", ""));
    let long = "word ".repeat(1_000);
    assert_eq!(
        world.run_words(&["echo", "-n", &long]),
        self::ran(0, &long, "")
    );
    for option in ["-e", "-E", "-ne", "-nEn"] {
        let message = format!("echo: {option}: there is no such option");
        world.fails(&format!("echo {option} a"), &message);
    }
    world.fails("echo -n -e a", "echo: -e: there is no such option");
}

#[test]
fn no_message_controls_the_terminal() {
    let world = World::new();
    let ran = world.run_words(&["cat", "a\x1b[2Jb\n\u{9b}c\u{7f}ü"]);
    assert_eq!(ran, self::ran(1, "", "cat: a?[2Jb??c?ü: not found\n"));
    let ran = world.run_words(&["rm", "-\x07"]);
    assert_eq!(ran, self::ran(1, "", "rm: -?: there is no such option\n"));
}

#[test]
fn cat_without_a_file_server_still_prints_what_is_typed() {
    let world = World::new();
    world.end(2);
    let streams = || Streams {
        stdin: stream_at("terminal/1", INPUT),
        stdout: stream_at("terminal/1", OUTPUT),
        stderr: stream_at("terminal/1", ERRORS),
    };
    world.type_in(&["one\n"]);
    let ran = world.run_with_streams(&["cat", "a", "-"], streams());
    assert_eq!(ran, self::ran(1, "one\n", "cat: a: not found\n"));
}
