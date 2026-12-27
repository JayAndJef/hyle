//! The second part of the gate `unix`: programs that use the whole screen, and what a program
//! that was built in Hyle may do.

use std::thread;
use std::time::Duration;

use crate::Result;
use crate::system::{PROMPT, Person, is_waiting};

/// How long a program may take to show or do something.
const LIMIT: Duration = Duration::from_secs(20);

/// How long a small tool may take while another terminal is full of programs.
const REACTION: Duration = Duration::from_secs(2);

/// How many programs a session can have.
const SESSION: usize = 64;

/// A part of the test, with its name.
type Part = (&'static str, fn(&mut Person) -> Result);

/// How many parts there are.
pub const PARTS: usize = 5;

/// Goes through all parts. Each one begins and ends in terminal 1.
///
/// # Errors
/// Fails if one of them does not see what it should.
pub fn test(person: &mut Person) -> Result<usize> {
    let parts: [Part; PARTS] = [
        ("vim", vim),
        ("nano", nano),
        ("less", less),
        ("a program built in Hyle", built_here),
        ("a program that forks without end", forks_without_end),
    ];
    for (name, part) in parts {
        part(person).map_err(|error| format!("{name}: {error}"))?;
    }
    Ok(parts.len())
}

/// Types a line after another one, and starts it. Returns what the screen must show when the
/// program has left it as it was.
fn begin(person: &mut Person, line: &str) -> Result<Vec<String>> {
    person.expect("echo before", &["before"])?;
    person.type_line(line)?;
    person.control.press(&["ret"])?;
    Ok([
        &format!("{PROMPT} echo before"),
        "before",
        &format!("{PROMPT} {line}"),
        PROMPT,
    ]
    .map(str::to_owned)
    .to_vec())
}

/// Waits until a program has left the screen as it was.
fn wait_for_end(person: &mut Person, before: &[String]) -> Result {
    person.wait_for("the screen from before", LIMIT, |rows| rows == before)?;
    Ok(())
}

/// Presses keys one after the other.
fn press(person: &mut Person, keys: &[&[&str]]) -> Result {
    keys.iter().try_for_each(|keys| person.control.press(keys))
}

/// Writes a file, changes it, and leaves it without storing.
fn vim(person: &mut Person) -> Result {
    let before = begin(person, "vim text")?;
    person.wait_for("an empty file in vim", LIMIT, |rows| {
        rows.get(1).is_some_and(|row| row == "~") && rows.concat().contains("[New]")
    })?;
    person.control.type_text("ione")?;
    press(person, &[&["ret"]])?;
    person.control.type_text("two")?;
    press(person, &[&["ret"]])?;
    person.control.type_text("three")?;
    press(person, &[&["esc"]])?;
    person.wait_for("three rows of text", LIMIT, |rows| {
        rows.starts_with(&["one", "two", "three", "~"].map(str::to_owned))
    })?;
    person.control.type_text(":wq")?;
    press(person, &[&["ret"]])?;
    wait_for_end(person, &before)?;
    person.expect("cat text", &["one", "two", "three"])?;

    let before = begin(person, "vim text")?;
    person.wait_for("the file in vim", LIMIT, |rows| {
        rows.starts_with(&["one", "two", "three", "~"].map(str::to_owned))
    })?;
    // It begins where it was left. To the top, down with an arrow key, delete the row, undo, and
    // delete the next one.
    person.control.type_text("gg")?;
    press(person, &[&["down"]])?;
    person.control.type_text("dd")?;
    person.wait_for("one row less", LIMIT, |rows| {
        rows.starts_with(&["one", "three", "~"].map(str::to_owned))
    })?;
    person.control.type_text("ujdd:x")?;
    press(person, &[&["ret"]])?;
    wait_for_end(person, &before)?;
    person.expect("cat text", &["one", "two"])?;

    let before = begin(person, "vim text")?;
    person.wait_for("the file in vim", LIMIT, |rows| {
        rows.starts_with(&["one", "two", "~"].map(str::to_owned))
    })?;
    person.control.type_text("dG:q!")?;
    press(person, &[&["ret"]])?;
    wait_for_end(person, &before)?;
    person.expect("cat text; rm text", &["one", "two"])
}

/// Writes a file and stores it.
fn nano(person: &mut Person) -> Result {
    let before = begin(person, "nano text")?;
    person.wait_for("nano", LIMIT, |rows| {
        rows.concat().contains("GNU nano") && rows.concat().contains("New File")
    })?;
    person.control.type_text("one")?;
    press(person, &[&["ret"]])?;
    person.control.type_text("two")?;
    press(person, &[&["ctrl", "o"]])?;
    person.wait_for("the question for the name", LIMIT, |rows| {
        rows.concat().contains("Write to File: text")
    })?;
    press(person, &[&["ret"]])?;
    person.wait_for("the file being stored", LIMIT, |rows| {
        rows.concat().contains("Wrote 2 lines")
    })?;
    press(person, &[&["ctrl", "x"]])?;
    wait_for_end(person, &before)?;
    person.expect("cat text; rm text", &["one", "two"])
}

/// Reads a file, 32 rows at a time, and then a pipe, where the keys come from the terminal all the same.
fn less(person: &mut Person) -> Result {
    person.expect("/usr/bin/seq 500 > rows", &[])?;
    for line in ["less rows", "cat rows | less"] {
        let before = begin(person, line)?;
        let begins_with = |number: &str| {
            let number = number.to_owned();
            move |rows: &[String]| rows.first() == Some(&number)
        };
        person.wait_for("the first page", LIMIT, begins_with("1"))?;
        press(person, &[&["spc"]])?;
        person.wait_for("the second page", LIMIT, begins_with("33"))?;
        press(person, &[&["up"]])?;
        person.wait_for("one row up", LIMIT, begins_with("32"))?;
        person.control.type_text("/^33.$")?;
        press(person, &[&["ret"]])?;
        person.wait_for("what was looked for", LIMIT, begins_with("330"))?;
        person.control.type_text("G")?;
        person.wait_for("the last page", LIMIT, begins_with("469"))?;
        person.control.type_text("q")?;
        wait_for_end(person, &before)?;
    }
    person.expect("rm rows", &[])
}

/// Somebody can write anything into a program that was built here. So it is marked, also when
/// `bash` or `make` starts it, and not only our own shell.
fn built_here(person: &mut Person) -> Result {
    person.expect(
        "echo 'int pause(void); int main(void) { pause(); }' > w.c",
        &[],
    )?;
    person.expect("cc -o w w.c; echo $?", &["0"])?;
    person.expect("bash -c 'printf \"all:\\n\\t./w\\n\" > Makefile'", &[])?;
    for line in ["./w", "bash -c './w; :'", "make -s"] {
        begin(person, line)?;
        go_to(person, "2")?;
        // It takes a moment until `make` has started it.
        let mut marked = Vec::new();
        for _ in 0..20 {
            let printed = person.run_within("ps", LIMIT)?;
            let rows = printed.into_iter().filter(|row| row.contains('!'));
            marked = rows.collect();
            if !marked.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if !matches!(&marked[..], [row] if row.ends_with(" w")) {
            return Err(format!("`ps` marks something else in {line:?}: {marked:?}"));
        }
        go_back(person)?;
        press(person, &[&["ctrl", "c"]])?;
        person.wait_for("the prompt after Ctrl+C", LIMIT, is_waiting)?;
    }
    person.expect("rm w w.c Makefile", &[])
}

/// It gets neither the memory nor the time of the other terminals, and one key ends all of it.
fn forks_without_end(person: &mut Person) -> Result {
    // Our own shell knows no `/dev`, so `bash` sends the messages away.
    let line = "bash -c 'exec 2> /dev/null; f() { f | f; }; while :; do (f); done'";
    begin(person, line)?;
    go_to(person, "2")?;
    let mut most = 0;
    for _ in 0..10 {
        let number = person.run_within("ps | grep bash | wc -l", REACTION)?;
        let number = number.first().and_then(|row| row.trim().parse().ok());
        let number: usize = number.ok_or("`wc` prints no number")?;
        if !(1..=SESSION).contains(&number) {
            return Err(format!("there are {number} copies of `bash`"));
        }
        most = most.max(number);
    }
    if most < SESSION / 2 {
        return Err(format!("there were never more than {most} copies"));
    }
    let printed = person.run_within("bash -c 'echo $((6 * 7))'", REACTION)?;
    if printed != ["42"] {
        return Err(format!("another `bash` prints {printed:?}"));
    }
    go_back(person)?;
    press(person, &[&["ctrl", "backslash"]])?;
    person.wait_for("the prompt after Ctrl+\\", LIMIT, is_waiting)?;
    person.expect("ps | grep bash | wc -l", &["0"])
}

/// Goes to another terminal, in which nothing runs.
fn go_to(person: &mut Person, number: &str) -> Result {
    person.switch(number)?;
    person.wait_for("another terminal", LIMIT, is_waiting)?;
    Ok(())
}

/// Goes back to terminal 1, where something still runs.
fn go_back(person: &mut Person) -> Result {
    person.switch("1")?;
    person.wait_for("terminal 1", LIMIT, |rows| {
        rows.first().is_some_and(|row| row.ends_with("echo before"))
    })?;
    Ok(())
}
