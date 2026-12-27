//! `grep`, `wc`, `head`, `tail`, `sort` and `find`: everything that the comparison with Linux
//! does not show, and where they differ on purpose.

use protocol::Error;
use protocol::files::{self, ENTRIES};
use protocol::start_page::Streams;
use protocol::streams::{self, CLOSE, READ};

use crate::world::{World, ran};

#[test]
fn grep_refuses_what_has_a_meaning_on_linux() {
    let world = World::with(&["a"]);
    for text in ["\\", "[", "]", "a*", ".", "^a", "a$"] {
        let ran = world.run(&format!("grep {text} a"));
        let why = "\\ [ ] * . ^ and $ have a meaning on Linux, and need -F here";
        assert_eq!(ran, self::ran(2, "", &format!("grep: {text}: {why}\n")));
        assert_eq!(world.run(&format!("grep -F {text} a")).errors, "");
    }
    // These have a meaning only for other tools.
    world.write("b", b"a+?{}|()\n");
    assert_eq!(world.run("grep a+?{}|() b"), ran(0, "a+?{}|()\n", ""));
    let ran = world.run_words(&["grep", "a\nb", "a"]);
    let message = "grep: a?b: the text must be a single line\n";
    assert_eq!(ran, self::ran(2, "", message));
}

#[test]
fn they_say_what_is_wrong() {
    let world = World::with(&["a", "d/x"]);
    let same = "the output goes into the same file, so this could never end";
    for (line, result, message) in [
        ("grep", 2, "grep: it needs a text"),
        ("grep -x a", 2, "grep: -x: there is no such option"),
        ("grep a a >> a", 2, &format!("grep: a: {same}")),
        ("grep a d", 2, "grep: d: is a folder"),
        ("wc -m a", 1, "wc: -m: there is no such option"),
        ("head -n", 1, "head: -n: a value is missing"),
        ("head -n: a", 1, "head: -n: :: this is no number of lines"),
        ("head -: a", 1, "head: -:: there is no such option"),
        ("head -5 a", 1, "head: -5: there is no such option"),
        (
            "head -n -1 a",
            1,
            "head: -n: -1: this is no number of lines",
        ),
        (
            "tail -n +3 a",
            1,
            "tail: -n: +3: this is no number of lines",
        ),
        (
            "tail -n 1K a",
            1,
            "tail: -n: 1K: this is no number of lines",
        ),
        ("tail -f a", 1, "tail: -f: there is no such option"),
        ("sort -k a", 2, "sort: -k: there is no such option"),
        ("sort d", 2, "sort: d: is a folder"),
        ("find none", 1, "find: none: not found"),
        ("find -x", 1, "find: -x: there is no such option"),
        ("find d ! -name x", 1, "find: !: there is no such option"),
        ("find ( -name x )", 1, "find: (: there is no such option"),
        ("find -- d", 1, "find: --: there is no such option"),
        ("find -name", 1, "find: -name: a value is missing"),
        ("find -type l", 1, "find: -type: the value must be f or d"),
        ("find -type f,d", 1, "find: -type: the value must be f or d"),
        (
            "find -type f d",
            1,
            "find: d: a path must stand before all options",
        ),
        (
            "find -name [a]",
            1,
            "find: -name: only * and ? have a meaning here, and [ and \\ are refused",
        ),
        (
            "find -name a\\*",
            1,
            "find: -name: only * and ? have a meaning here, and [ and \\ are refused",
        ),
    ] {
        let ran = world.run(line);
        assert_eq!(
            ran,
            self::ran(result, "", &format!("{message}\n")),
            "{line}"
        );
    }
}

#[test]
fn wc_and_grep_take_a_stdin_that_leads_nowhere_for_an_empty_input() {
    let world = World::with(&["a"]);
    for (words, result) in [
        (&["wc"][..], 0),
        (&["wc", "-l", "-", "a"], 0),
        (&["grep", "a"], 1),
        (&["grep", "-c", "a"], 1),
    ] {
        // The console has nothing to type in, so it is empty too.
        let empty = world.run_words(words);
        assert_eq!(
            (empty.result, empty.errors.as_str()),
            (result, ""),
            "{words:?}"
        );
        assert_eq!(world.run_without_input(words), empty, "{words:?}");
    }
    // Without any stream for reading, they say so as before.
    for (words, result, message) in [
        (&["wc"][..], 1, "wc: -: not found\n"),
        (&["grep", "a"], 2, "grep: -: not found\n"),
    ] {
        let streams = Streams {
            stdin: None,
            ..World::streams()
        };
        let ran = world.run_with_streams(words, streams);
        assert_eq!(ran, self::ran(result, "", message), "{words:?}");
    }
}

/// On Linux, `sort` prints nothing if one of the files is missing.
#[test]
fn sort_goes_on_with_the_other_files() {
    let world = World::with(&["b", "a", "d/x"]);
    let ran = world.run("sort b none d a");
    let message = "sort: none: not found\nsort: d: is a folder\n";
    assert_eq!(ran, self::ran(2, "a\nb\n", message));
}

/// On Linux, `tail -n 0` does not look at the files at all.
#[test]
fn tail_looks_at_the_files_also_for_no_lines() {
    let world = World::with(&["a", "b"]);
    assert_eq!(world.run("tail -n 0 a"), ran(0, "", ""));
    let names = "==> a <==\n\n==> b <==\n";
    assert_eq!(world.run("tail -n 0 a b"), ran(0, names, ""));
    world.fails("tail -n 0 none", "tail: none: not found");
}

/// On Linux, `grep` only says that such a file has the text, and `wc` takes 0xa0 for a space.
#[test]
fn bytes_that_are_no_text_are_like_all_others() {
    let world = World::new();
    world.write("a", b"one\0\xff\ntwo\n\xa0one\xa0\n");
    world.quietly("grep one a > b");
    assert_eq!(world.read("b"), b"one\0\xff\n\xa0one\xa0\n");
    assert_eq!(world.run("wc -w a"), ran(0, "      3 a\n", ""));
}

/// On Linux, `?` stands for one byte with `LC_ALL=C`, and for one character otherwise.
#[test]
fn find_knows_characters() {
    let world = World::with(&["ü", "a", "ab", "d/ü"]);
    assert_eq!(
        world.run("find -name ?"),
        ran(0, ".\n./a\n./d\n./d/ü\n./ü\n", "")
    );
}

#[test]
fn folders_come_in_the_order_of_their_names() {
    let world = World::with(&["b", "a/2", "a/1/x", "c/", "a.b"]);
    let all = ".\n./a\n./a/1\n./a/1/x\n./a/2\n./a.b\n./b\n./c\n";
    assert_eq!(world.run("find"), ran(0, all, ""));
    assert_eq!(world.run("find c b"), ran(0, "c\nb\n", ""));
    let all = "/\n/bin\n/home\n/home/a\n/home/a/1\n/home/a/1/x\n/home/a/2\n/home/a.b\n/home/b\n/home/c\n\
        /tmp\n";
    assert_eq!(world.run("find /"), ran(0, all, ""));
    assert_eq!(world.run("find / -name /"), ran(0, "/\n", ""));
    let ran = world.run("grep -r -c / /");
    let all = "/home/a/1/x:1\n/home/a/2:1\n/home/a.b:0\n/home/b:0\n";
    assert_eq!(ran, self::ran(0, all, ""));
}

#[test]
fn a_folder_that_cannot_be_read_does_not_stop_them() {
    for (line, result) in [("find", 1), ("grep -r x", 2)] {
        let world = World::with(&["a/x", "b/x", "c"]);
        world.refuse(files::NUMBER.get(), ENTRIES, 1, Error::NotAllowed);
        let ran = world.run(line);
        let name = line.split(' ').next().unwrap();
        let message = format!("{name}: ./a: not allowed\n");
        assert_eq!((ran.result, &ran.errors), (result, &message), "{line}");
        assert!(ran.out.contains("b/x"), "{ran:?}");
    }
}

#[test]
fn a_file_that_cannot_be_read_to_its_end_does_not_stop_them() {
    for (line, result) in [
        ("grep b a b", 2),
        ("wc a b", 1),
        ("head -n 1 a b", 1),
        ("tail a b", 1),
        ("sort a b", 2),
    ] {
        let world = World::with(&["b"]);
        world.write("a", &[b'a'; 100_000]);
        world.refuse(streams::NUMBER.get(), READ, 1, Error::OutOfMemory);
        let ran = world.run(line);
        let name = line.split(' ').next().unwrap();
        let message = format!("{name}: a: no RAM is left\n");
        assert_eq!((ran.result, &ran.errors), (result, &message), "{line}");
        assert!(ran.out.contains('b'), "{line}");
    }
}

#[test]
fn many_files_need_no_more_streams_than_one() {
    let world = World::with(&["a", "d/a"]);
    let many = " a none d".repeat(70);
    for tool in ["grep a", "wc", "head", "tail", "sort"] {
        let ran = world.run(&format!("{tool}{many}"));
        assert_eq!(ran.errors.lines().count(), 140, "{tool}");
        assert!(!ran.errors.contains("too many"), "{tool}");
    }
    // Each open file is closed.
    assert_eq!(world.count(streams::NUMBER.get(), CLOSE), 70 * 5);
}

#[test]
fn head_reads_no_more_than_it_needs() {
    let world = World::with(&["a"]);
    world.write("big", &b"line\n".repeat(100_000));
    world.run("head big a");
    assert_eq!(world.count(streams::NUMBER.get(), READ), 1 + 2);
    // Nobody at a terminal has to type more than that.
    world.type_in(&["one\n", "two\n", "three\n"]);
    assert_eq!(world.run("head -n 2"), ran(0, "one\ntwo\n", ""));
    assert_eq!(world.run("cat"), ran(0, "three\n", ""));
}

#[test]
fn small_pieces_change_nothing() {
    let world = World::new();
    let pieces = ["on", "e\ntw", "o\n", "\nthr", "ee"];
    for (line, out) in [
        ("grep -n o", "1:one\n2:two\n"),
        ("grep -nv o", "3:\n4:three\n"),
        ("grep -n two", "2:two\n"),
        ("wc", "      3       3      14\n"),
        ("wc -l", "3\n"),
        ("head -n 2", "one\ntwo\n"),
        ("tail -n 3", "two\n\nthree"),
        ("sort -r", "two\nthree\none\n\n"),
    ] {
        world.type_in(&pieces);
        assert_eq!(world.run(line), ran(0, out, ""), "{line}");
    }
}

#[test]
fn names_cannot_control_a_terminal() {
    let world = World::new();
    world.write("a\x1b[2J", b"one\n");
    world.write("b", b"one\n");
    world.set_columns(80);
    let name = "a\x1b[2J";
    for (words, out) in [
        (vec!["find", name], "a?[2J\n"),
        (vec!["grep", "one", name, "b"], "a?[2J:one\nb:one\n"),
        (vec!["wc", "-l", name], "      1 a?[2J\n"),
        (
            vec!["head", name, "b"],
            "==> a?[2J <==\none\n\n==> b <==\none\n",
        ),
    ] {
        assert_eq!(world.run_words(&words), ran(0, out, ""));
    }
    // Everybody else gets the real name.
    world.quietly("find > list");
    assert_eq!(world.read("list"), b".\n./a\x1b[2J\n./b\n./list\n");
}

#[test]
fn without_a_file_server_they_still_read_what_is_typed() {
    for (line, out) in [
        ("grep o", "one\n"),
        ("wc -l", "1\n"),
        ("head", "one\n"),
        ("tail", "one\n"),
        ("sort", "one\n"),
    ] {
        let world = World::new();
        world.end(2);
        world.type_in(&["one\n"]);
        let words: Vec<_> = line.split(' ').collect();
        assert_eq!(
            world.run_with_streams(&words, World::streams()),
            ran(0, out, "")
        );
    }
}

#[test]
fn df_says_how_much_room_there_is() {
    let world = World::with_limit(1_000);
    // `/` and `/home` are 2 Pages, and a file of 5,000 bytes is another 3. `/bin` and `/tmp` do not
    // count, and neither does what is in them.
    world.write("a", &[0; 5_000]);
    world.write("/bin/a", &[0; 5_000]);
    world.write("/tmp/a", &[0; 5_000]);
    let table = "        total  used  free\nFiles:   4000    20  3980\n";
    assert_eq!(world.run("df"), ran(0, table, ""));
    world.fails("df -h", "df: -h: there is no such option");
    world.fails("df a", "df: a: this tool has no arguments");
    let world = World::new();
    world.end(2);
    let ran = world.run_with_streams(&["df"], World::streams());
    assert_eq!(ran, self::ran(1, "", "df: files: not found\n"));
}
