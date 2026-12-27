//! `ls`: everything that the output on Linux does not show.

use protocol::Error;
use protocol::files::{self, ENTRIES};

use crate::world::{World, ran};

#[test]
fn it_says_what_is_wrong_and_returns_2() {
    let world = World::with(&["a", "d/x"]);
    for (line, message) in [
        ("ls -x", "ls: -x: there is no such option\n"),
        ("ls -lax d", "ls: -x: there is no such option\n"),
        ("ls d --all", "ls: --all: there is no such option\n"),
        ("ls none", "ls: none: not found\n"),
        ("ls ''", "ls: : not found\n"),
        ("ls a/", "ls: a/: not a folder\n"),
    ] {
        assert_eq!(world.run(line), ran(2, "", message), "{line}");
    }
    let ran = world.run("ls none d a");
    assert_eq!(ran, self::ran(2, "a\n\nd:\nx\n", "ls: none: not found\n"));
}

#[test]
fn a_folder_that_cannot_be_read_does_not_stop_it() {
    let world = World::with(&["d/x", "e/y"]);
    world.refuse(files::NUMBER.get(), ENTRIES, 0, Error::NotAllowed);
    let ran = world.run("ls d e");
    assert_eq!(ran, self::ran(2, "e:\ny\n", "ls: d: not allowed\n"));
}

#[test]
fn the_long_form_has_kind_size_and_time() {
    let world = World::with(&["a", ".h", "d/x"]);
    world.write("big", &[0; 12_345]);
    let time = "2026-06-28 00:00";
    let text = format!("-     1 {time} a\n- 12345 {time} big\nd     0 {time} d\n");
    assert_eq!(world.run("ls -l"), ran(0, &text, ""));
    let text = format!(
        "d     0 {time} .\nd     0 {time} ..\n-     2 {time} .h\n-     1 {time} a\n\
         - 12345 {time} big\nd     0 {time} d\n"
    );
    assert_eq!(world.run("ls -la"), ran(0, &text, ""));
    assert_eq!(world.run("ls -l -a"), ran(0, &text, ""));
    let text = format!("- 1 {time} a\n\nd:\n- 3 {time} x\n");
    assert_eq!(world.run("ls -l d a"), ran(0, &text, ""));
    world.quietly("mkdir e");
    assert_eq!(world.run("ls -l e"), ran(0, "", ""));
}

#[test]
fn the_time_is_that_of_the_user() {
    let world = World::with(&["a"]);
    let row = |time: &str| ran(0, &format!("- 1 {time} a\n"), "");
    world.set_zone(330);
    assert_eq!(world.run("ls -l a"), row("2026-06-28 05:30"));
    world.set_zone(-60);
    assert_eq!(world.run("ls -l a"), row("2026-06-27 23:00"));
    // Without a clock, it is UTC.
    world.refuse_time(Error::NotAllowed);
    assert_eq!(world.run("ls -l a"), row("2026-06-28 00:00"));
}

#[test]
fn a_terminal_gets_columns_and_colours() {
    let world = World::with(&["a", "b", "long-name", "d/", ".h"]);
    let folder = |name: &str| format!("\x1b[1;34m{name}\x1b[0m");
    let d = folder("d");
    world.set_columns(80);
    let text = format!("a  b  {d}  long-name\n");
    assert_eq!(world.run("ls"), ran(0, &text, ""));
    world.set_columns(12);
    let text = format!("a  {d}\nb  long-name\n");
    assert_eq!(world.run("ls"), ran(0, &text, ""));
    world.set_columns(5);
    let text = format!("a\nb\n{d}\nlong-name\n");
    assert_eq!(world.run("ls"), ran(0, &text, ""));
    world.set_columns(80);
    let text = format!(
        "{}  {}  .h  a  b  {d}  long-name\n",
        folder("."),
        folder("..")
    );
    assert_eq!(world.run("ls -a"), ran(0, &text, ""));
    let text = format!("a  b\n\nd:\n\n.:\na  b  {d}  long-name\n");
    // `.` comes before `d`.
    let text = text
        .replace("d:\n\n", "")
        .replace("  long-name\n", "  long-name\n\nd:\n");
    assert_eq!(world.run("ls b d . a"), ran(0, &text, ""));
    let long = world.run("ls -l d b .").out;
    assert!(
        long.ends_with(" long-name\n\nd:\n") && long.contains(&d),
        "{long}"
    );

    // Neither goes into a file.
    world.quietly("ls > a");
    assert_eq!(world.read("a"), b"a\nb\nd\nlong-name\n");
}

#[test]
fn names_cannot_control_the_terminal() {
    let world = World::new();
    world.write("e\x1b[2J\n\u{9b}x", b"");
    world.add("ü/");
    world.add("d\ta/x");
    let text = "d\ta\ne\x1b[2J\n\u{9b}x\nü\n";
    assert_eq!(world.run("ls"), ran(0, text, ""));
    world.set_columns(80);
    let text = "\x1b[1;34md?a\x1b[0m  e?[2J??x  \x1b[1;34mü\x1b[0m\n";
    assert_eq!(world.run("ls"), ran(0, text, ""));
    let long = world.run("ls -l").out;
    assert!(long.contains(" e?[2J??x\n"), "{long:?}");
    let ran = world.run_words(&["ls", "d\ta", "ü"]);
    assert_eq!(ran, self::ran(0, "d?a:\nx\n\nü:\n", ""));
}

#[test]
fn a_folder_with_more_names_than_fit_into_one_answer_is_whole() {
    let world = World::new();
    let names: Vec<_> = (0..2_800).map(|number| format!("{number:0200}")).collect();
    for name in &names {
        world.write(name, b"");
    }
    let out = world.run("ls").out;
    assert!(out.lines().eq(&names));
    assert_eq!(world.count(files::NUMBER.get(), ENTRIES), 3);
}
