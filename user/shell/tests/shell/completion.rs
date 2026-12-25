//! What Tab does.

use shell::completion::{Completion, complete, in_columns};

use crate::replace::Paths;

fn paths() -> Paths {
    Paths::new(&[
        "bin/",
        "bin/cat",
        "bin/clear",
        "bin/clock",
        "bin/test",
        "bin/folder/",
        "home/",
        "home/my file.txt",
        "home/my file.old",
        "home/work/",
        "home/work/é1",
        "home/work/é2",
        "home/.hidden",
        "home/bad\tname",
        "home/$x",
    ])
}

/// Returns the line after Tab, and all names that fit.
fn tab(line: &str) -> Option<(Option<String>, Vec<String>)> {
    let Completion { start, text, names } = complete(line, &paths())?;
    Some((text.map(|text| line[..start].to_owned() + &text), names))
}

/// Returns the line after Tab.
fn line(before: &str) -> String {
    tab(before).unwrap().0.unwrap()
}

#[test]
fn one_name_is_completed() {
    assert_eq!(line("ca"), "cat ");
    assert_eq!(line("ec"), "echo ");
    assert_eq!(line("cat w"), "cat work/");
    assert_eq!(line("cat /b"), "cat /bin/");
    assert_eq!(line("cat a; w/../ca < .h"), "cat a; w/../ca < .hidden ");
    assert_eq!(line("cat ~/w"), "cat ~/work/");
    assert_eq!(line("/bin/ca"), "/bin/cat ");
    // The quotes become the other form, which can be completed further.
    assert_eq!(line("cat 'my file.t"), r"cat my\ file.txt ");
    assert_eq!(line(r"cat \$"), r"cat \$x ");
    // Only the space is missing.
    assert_eq!(line("cat"), "cat ");
}

#[test]
fn several_names_are_completed_as_far_as_they_share() {
    assert_eq!(line("cat m"), r"cat my\ file.");
    let names = |names: &[&str]| -> Vec<String> { names.iter().map(|one| (*one).into()).collect() };
    let files = names(&["my file.old", "my file.txt"]);
    assert_eq!(tab(r"cat my\ file."), Some((None, files)));
    assert_eq!(line("cat work/"), "cat work/é");
    // What is hidden, and what the terminal could not show, is left out.
    let all = names(&["$x", "my file.old", "my file.txt", "work"]);
    assert_eq!(tab("cat "), Some((None, all)));
    // Commands come from two places. Folders are no commands, and bash has its own `test`.
    assert_eq!(
        tab("c"),
        Some((None, names(&["cat", "cd", "clear", "clock"])))
    );
    assert_eq!(tab("cl").unwrap().0, None);
}

#[test]
fn nothing_is_completed_where_nobody_knows() {
    for before in [
        "none",
        "cat none",
        "cat none/x",
        "cat *",
        "cat $?",
        "cat # w",
        "a | w",
        "te",
        "fo",
        "~",
    ] {
        assert_eq!(tab(before), None, "{before}");
    }
    let long = format!("cat {}/x", "a".repeat(2_000));
    assert_eq!(tab(&long), None);
}

#[test]
fn names_stand_in_columns() {
    let names = ["a", "bbb", "é", "dd"].map(String::from);
    assert_eq!(in_columns(&names, 8), "a    bbb\né    dd\n");
    assert_eq!(in_columns(&names, 7), "a\nbbb\né\ndd\n");
    assert_eq!(in_columns(&names, 1), "a\nbbb\né\ndd\n");
    assert_eq!(in_columns(&names, 80), "a    bbb  é    dd\n");
}
