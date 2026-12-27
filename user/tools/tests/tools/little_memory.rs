//! Input that is larger than the memory. These tests run in a process of their own that can
//! have only [`MEMORY`], and do nothing on a system without `ulimit`.

use std::process::Command;

use crate::world::{World, ran};

/// How much memory the process can have, in KiB. The test itself needs a part of it: the stand-in for
/// the root program reserves 33 MiB for each of two areas, and uses little of that.
const MEMORY: &str = "116736";

/// How many pieces the input has, of 64 KiB each. Together, they are larger than that.
const PIECES: usize = 2_000;

/// Says to the test that it runs in the other process.
const VARIABLE: &str = "HYLE_LITTLE_MEMORY";

/// Runs `test`, which has this name, in another process with little memory.
#[track_caller]
fn with_little_memory(name: &str, test: fn()) {
    if std::env::var_os(VARIABLE).is_some() {
        return test();
    }
    let this = std::env::current_exe().unwrap();
    let limit = "ulimit -v \"$1\" 2>&- || exit 0; shift; exec \"$@\"";
    let done = Command::new("sh")
        .args(["-c", limit, "sh", MEMORY])
        .arg(this)
        .args(["--exact", &format!("little_memory::{name}")])
        .env(VARIABLE, "yes")
        .output()
        .unwrap();
    let [out, errors] = [done.stdout, done.stderr].map(|text| String::from_utf8(text).unwrap());
    assert!(done.status.success(), "{}: {out}{errors}", done.status);
}

/// Lets a tool read this again and again.
fn feed(world: &World, text: &str) {
    let piece = text.repeat((1 << 16) / text.len()).into_bytes();
    world.feed(std::iter::repeat_n(piece.into(), PIECES));
}

/// 16 bytes, so that a piece ends with a line.
const LINE: &str = "one two threes \n";

#[test]
fn most_tools_need_no_more_memory_for_a_large_file() {
    with_little_memory("most_tools_need_no_more_memory_for_a_large_file", || {
        let world = World::new();
        let lines = PIECES << 12;
        for (line, result, out) in [
            ("grep -c two", 0, format!("{lines}\n")),
            ("grep four", 1, String::new()),
            ("grep -v two", 1, String::new()),
            ("wc -l", 0, format!("{lines}\n")),
            ("wc -w", 0, format!("{}\n", lines * 3)),
            ("head -n 2", 0, LINE.repeat(2)),
            ("tail -n 2", 0, LINE.repeat(2)),
        ] {
            feed(&world, LINE);
            assert_eq!(world.run(line), ran(result, &out, ""), "{line}");
        }
    });
}

#[test]
fn a_line_that_is_larger_than_the_memory_is_no_problem_if_nobody_wants_it() {
    let name = "a_line_that_is_larger_than_the_memory_is_no_problem_if_nobody_wants_it";
    with_little_memory(name, || {
        let world = World::new();
        for (line, result, out) in [
            ("grep -c two", 0, "1\n"),
            ("grep -c four", 1, "0\n"),
            ("grep -v two", 1, ""),
            ("wc -l", 0, "0\n"),
        ] {
            feed(&world, "one two threes  ");
            assert_eq!(world.run(line), ran(result, out, ""), "{line}");
        }
    });
}

#[test]
fn a_tool_without_enough_memory_says_so() {
    with_little_memory("a_tool_without_enough_memory_says_so", || {
        let world = World::new();
        let line = "one two threes  ";
        for (text, line, result, message) in [
            (
                LINE,
                "sort",
                2,
                "sort: the text does not fit into the memory",
            ),
            (
                line,
                "sort",
                2,
                "sort: the text does not fit into the memory",
            ),
            // Here, the text fits, but not the list of its lines.
            (
                "\n",
                "sort",
                2,
                "sort: the text does not fit into the memory",
            ),
            (
                LINE,
                "tail -n 99999999",
                1,
                "tail: -: the last lines do not fit into the memory",
            ),
            (
                line,
                "tail",
                1,
                "tail: -: the last lines do not fit into the memory",
            ),
            (
                line,
                "grep four",
                2,
                "grep: (standard input): a line does not fit into the memory",
            ),
        ] {
            feed(&world, text);
            if text == "\n" {
                world.feed(std::iter::repeat_n(vec![b'\n'; 1 << 16].into(), 200));
            }
            assert_eq!(world.run(line), ran(result, "", &format!("{message}\n")));
        }
        // It goes on with the next file.
        world.write("a", b"four\n");
        feed(&world, line);
        let ran = world.run("grep four - a");
        assert_eq!((ran.result, ran.out.as_str()), (2, "a:four\n"));
        feed(&world, line);
        let ran = world.run("tail - a");
        assert_eq!((ran.result, ran.out.as_str()), (1, TAIL));
    });
}

/// What `tail` prints if only the second file fits.
const TAIL: &str = "==> standard input <==\n\n==> a <==\nfour\n";
