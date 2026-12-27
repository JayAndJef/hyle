//! What happens if the output leads to a pipe that nobody can ever read.

use protocol::pipes::NO_READER;
use protocol::{Error, files, streams};

use crate::world::{World, ran};

/// Every tool that prints, with a line for which it prints something.
const LINES: [&str; 18] = [
    "ls",
    "ls -l none a",
    "cat a",
    "cat none a",
    "echo a",
    "ps",
    "free",
    "date",
    "clear",
    "df",
    "grep a a",
    "grep -c none a",
    "wc a none",
    "head a none",
    "tail a",
    "sort a none",
    "find",
    "find none a",
];

#[test]
fn every_tool_ends_with_141_and_says_nothing_about_it() {
    for line in LINES {
        let world = World::with(&["a", "d/x"]);
        let errors = world.run(line).errors;
        world.refuse_output(NO_READER);
        let ran = world.run(line);
        assert_eq!((ran.result, ran.out.as_str()), (141, ""), "{line}");
        // Only what was wrong before anything was printed.
        assert!(errors.starts_with(&ran.errors), "{line}: {ran:?}");
        assert!(!ran.errors.contains("output"), "{line}: {ran:?}");
    }
}

/// For other servers, the number of this error can mean something else.
#[test]
fn only_a_pipe_has_no_reader() {
    let world = World::with(&["a"]);
    world.refuse_output(NO_READER);
    world.set_columns(80);
    let ran = world.run("echo a");
    assert_eq!(ran.result, 1);
    assert!(ran.errors.starts_with("echo: the output is not complete: "));
}

#[test]
fn a_tool_ends_in_the_middle_of_a_long_output() {
    let (read, list) = (
        (streams::NUMBER.get(), streams::READ),
        (files::NUMBER.get(), files::LIST),
    );
    for (line, (protocol, operation), most) in [
        ("cat big", read, 3),
        ("grep line big", read, 3),
        ("grep -v none big big", read, 3),
        ("head -n 999999 big", read, 3),
        ("wc big none big", read, 40),
        ("find", list, 20),
        ("find -type d", list, 20),
        ("grep -r x", list, 20),
        ("grep -rc none", list, 20),
    ] {
        let world = World::new();
        // 20 pieces. `cat` reads larger ones.
        let size = if line.starts_with("cat") {
            1 << 20
        } else {
            1 << 18
        };
        world.write("big", &b"line\n".repeat(size));
        if operation == files::LIST {
            for folder in 0..200 {
                world.add(&format!("{folder:03}/x"));
            }
        }
        world.refuse_output_after(100, NO_READER);
        let ran = world.run(line);
        if line.starts_with("wc") {
            // It prints only a few bytes.
            assert_eq!(ran.result, 1);
            continue;
        }
        assert_eq!((ran.result, ran.errors.as_str()), (141, ""), "{line}");
        let count = world.count(protocol, operation);
        assert!(count <= most, "{line}: {count} requests");
    }
}

#[test]
fn what_is_only_gone_is_an_error_as_before() {
    for (line, result) in [
        ("grep a a", 2),
        ("sort a", 2),
        ("wc a", 1),
        ("head a", 1),
        ("tail a", 1),
        ("find", 1),
        ("df", 1),
    ] {
        let world = World::with(&["a"]);
        world.refuse_output(Error::Gone);
        assert_eq!(world.run(line), ran(result, "", ""), "{line}");
    }
}

/// `cat a | cat >> a` is no mistake: the second one reads from a pipe.
#[test]
fn a_pipe_is_never_the_file_into_which_the_output_goes() {
    let world = World::with(&["a"]);
    world.type_in(&["one\n"]);
    world.quietly("cat >> a");
    world.type_in(&["one\n"]);
    world.quietly("grep one >> a");
    // Both ends are pipes here.
    world.type_in(&["one\n"]);
    assert_eq!(world.run("cat - a"), ran(0, "one\naone\none\n", ""));
}
