//! Tests the whole system as a person uses it: by pressing keys and reading the screen.
//!
//! locOS has no special code for this, apart from two things in the image
//! [`SystemWithProbe`](crate::qemu::Image::SystemWithProbe): the tool `probe`, and a way to
//! make a terminal crash.

use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use crate::Result;
use crate::control::Control;
use crate::picture::Font;
use crate::qemu::{Build, Machine};
use crate::run::work_dir;

/// How long the system may take to start.
const START: Duration = Duration::from_secs(60);

/// How long a usual command may take.
const COMMAND: Duration = Duration::from_secs(15);

/// How long the shell may take to react to a key that stops a program.
const REACTION: Duration = Duration::from_secs(1);

/// The time between two pictures.
const PAUSE: Duration = Duration::from_millis(40);

/// What the shell prints in `/home` when it waits for a line, without the space at its end.
const PROMPT: &str = "/home$";

/// Somebody at the keyboard, who looks at the screen.
struct Person {
    /// The computer.
    machine: Machine,
    /// Its keyboard and its screen.
    control: Control,
    /// To read the screen.
    font: Font,
    /// The last picture.
    picture: PathBuf,
}

impl Person {
    /// Turns on the computer.
    fn new(build: Build) -> Result<Self> {
        let socket = work_dir()?.join("qemu.sock");
        let machine = Machine::start(build, &socket)?;
        Ok(Self {
            machine,
            control: Control::connect(&socket)?,
            font: Font::new()?,
            picture: work_dir()?.join("screen.ppm"),
        })
    }

    /// Returns the rows on the screen, without the empty ones at the end.
    fn look(&mut self) -> Result<Vec<String>> {
        self.control.take_picture(&self.picture)?;
        let picture = fs::read(&self.picture)
            .map_err(|e| format!("cannot read {}: {e}", self.picture.display()))?;
        let mut rows = self.font.read_picture(&picture)?;
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        Ok(rows)
    }

    /// Looks again and again until `is_right`, and returns the rows on the screen.
    ///
    /// # Errors
    /// Fails after `limit`, with `what` and the last rows as the reason.
    fn wait_for(
        &mut self,
        what: &str,
        limit: Duration,
        is_right: impl Fn(&[String]) -> bool,
    ) -> Result<Vec<String>> {
        let start = Instant::now();
        loop {
            let rows = self.look()?;
            if is_right(&rows) {
                return Ok(rows);
            }
            if start.elapsed() > limit {
                let serial = self.machine.serial()?;
                let last: Vec<_> = serial.lines().rev().take(10).collect();
                let log: Vec<_> = last.into_iter().rev().collect();
                return Err(format!(
                    "not within {limit:?}: {what}. On the screen:\n{}\nIn the log:\n{}",
                    rows.join("\n"),
                    log.join("\n"),
                ));
            }
            thread::sleep(PAUSE);
        }
    }

    /// Types text and waits until it is behind the prompt in the last row.
    fn type_line(&mut self, text: &str) -> Result {
        self.control.type_text(text)?;
        let line = format!("{PROMPT} {text}");
        self.wait_for(&format!("the line {text:?}"), COMMAND, |rows| {
            // A long line goes on in the next row.
            let end = rows.iter().rposition(|row| row.starts_with(PROMPT));
            end.is_some_and(|end| rows[end..].concat() == line.trim_end())
        })?;
        Ok(())
    }

    /// Clears the screen, runs a line in `/home`, and returns what it prints. It must be less
    /// than a full screen.
    fn run(&mut self, line: &str) -> Result<Vec<String>> {
        self.run_within(line, COMMAND)
    }

    /// Does the same with another limit.
    fn run_within(&mut self, line: &str, limit: Duration) -> Result<Vec<String>> {
        self.control.press(&["ctrl", "l"])?;
        self.wait_for("an empty screen", COMMAND, |rows| rows == [PROMPT])?;
        self.type_line(line)?;
        let typed = self.look()?.len();
        self.control.press(&["ret"])?;
        let is_done = |rows: &[String]| rows.len() > typed && is_waiting(rows);
        let rows = self.wait_for(&format!("the end of {line:?}"), limit, is_done)?;
        Ok(rows[typed..rows.len() - 1].to_vec())
    }

    /// Runs a line that must print exactly these rows.
    fn expect(&mut self, line: &str, rows: &[&str]) -> Result {
        let printed = self.run(line)?;
        if printed == rows {
            Ok(())
        } else {
            Err(format!(
                "{line:?} has printed {printed:?} instead of {rows:?}"
            ))
        }
    }

    /// Switches to another terminal.
    fn switch(&mut self, number: &str) -> Result {
        self.control.press(&["alt", number])
    }
}

/// Reports whether the shell waits for a line: the last row is the prompt, and nothing else.
fn is_waiting(rows: &[String]) -> bool {
    rows.last().is_some_and(|row| row == PROMPT)
}

/// Returns a reason to fail, unless `is_right`.
fn check(is_right: bool, what: &str, printed: &[String]) -> Result {
    if is_right {
        Ok(())
    } else {
        Err(format!("{what}: {printed:?}"))
    }
}

/// A part of the test, which begins and ends in terminal 1 with an empty line.
type Part = fn(&mut Person) -> Result;

/// Uses the system once in every way that the plan for M9 names.
///
/// # Errors
/// Says what was different from what a person expects.
pub fn test(build: Build) -> Result<String> {
    let mut person = Person::new(build)?;
    let parts: [(&str, Part); 9] = [
        ("four terminals", four_terminals),
        ("typing", typing),
        ("files", files),
        ("stopping a program", stopping),
        ("a crash", a_crash),
        ("the crash of a terminal", crash_of_a_terminal),
        ("permissions", permissions),
        ("tools", tools),
        ("restart", restart),
    ];
    for (name, part) in parts {
        part(&mut person).map_err(|reason| format!("{name}: {reason}"))?;
    }
    Ok(format!("{} build, {} parts", build.name(), parts.len()))
}

/// The system starts into a shell, and each terminal keeps what is on it.
fn four_terminals(person: &mut Person) -> Result {
    person.wait_for("the first prompt", START, |rows| rows == [PROMPT])?;
    for number in ["2", "3", "4"] {
        person.switch(number)?;
        person.wait_for("another prompt", COMMAND, |rows| rows == [PROMPT])?;
        person.expect(
            &format!("echo this is {number}"),
            &[&format!("this is {number}")],
        )?;
    }
    person.switch("1")?;
    person.wait_for("terminal 1", COMMAND, |rows| rows == [PROMPT])?;
    for number in ["2", "3", "4"] {
        person.switch(number)?;
        let text = format!("this is {number}");
        person.wait_for(&text, COMMAND, |rows| rows.contains(&text))?;
    }
    person.switch("1")?;
    person
        .wait_for("terminal 1", COMMAND, |rows| rows == [PROMPT])
        .map(drop)
}

/// Text to type, keys to press after it, and what stands behind the prompt then.
type Step = (
    &'static str,
    &'static [&'static [&'static str]],
    &'static str,
);

/// Correcting, repeating and completing a line.
fn typing(person: &mut Person) -> Result {
    let line = |text: &str| format!("{PROMPT} {text}");
    let steps: [Step; 14] = [
        ("echo onw", &[&["backspace"]], "echo on"),
        ("e", &[&["home"], &["delete"]], "cho one"),
        ("e", &[&["end"]], "echo one"),
        ("two", &[&["ctrl", "a"]], "echo onetwo"),
        ("x", &[], "xecho onetwo"),
        (
            "",
            &[&["backspace"], &["ctrl", "e"], &["ctrl", "w"]],
            "echo",
        ),
        ("three", &[&["left"], &["left"]], "echo three"),
        ("", &[&["ctrl", "u"]], "ee"),
        ("", &[&["right"]], "ee"),
        ("x", &[], "exe"),
        ("", &[&["ctrl", "d"]], "ex"),
        ("", &[&["ctrl", "c"]], ""),
        // The only command that starts like this.
        ("mkd", &[&["tab"]], "mkdir"),
        ("/bin/spi", &[&["tab"]], "mkdir /bin/spin"),
    ];
    for (text, keys, expected) in steps {
        person.control.type_text(text)?;
        for keys in keys {
            person.control.press(keys)?;
        }
        let expected = line(expected);
        person.wait_for(&expected, COMMAND, |rows| {
            rows.last().is_some_and(|row| *row == expected.trim_end())
        })?;
    }
    person.control.press(&["ctrl", "c"])?;
    person.expect("echo again", &["again"])?;
    person.control.press(&["up"])?;
    let again = line("echo again");
    person.wait_for("the line before", COMMAND, |rows| {
        rows.last() == Some(&again)
    })?;
    person.control.press(&["down"])?;
    person.wait_for("an empty line again", COMMAND, is_waiting)?;
    // The first Tab finds nothing to add, and the second one lists what fits.
    person.control.type_text("cat /bin/c")?;
    person.control.press(&["tab"])?;
    person.control.press(&["tab"])?;
    let same = line("cat /bin/c");
    person.wait_for("the list of names", COMMAND, |rows| {
        let is_list = |row: &String| {
            let names: Vec<_> = row.split_whitespace().collect();
            names == ["cat", "clear", "cp", "crash"]
        };
        rows.iter().any(is_list) && rows.last() == Some(&same)
    })?;
    person.control.press(&["ctrl", "c"])
}

/// Making, copying, moving, removing and reading files.
fn files(person: &mut Person) -> Result {
    for (line, rows) in [
        ("mkdir -p a/b && cd a && echo one > b/x; cd ..", &[][..]),
        ("cat a/b/x", &["one"]),
        ("echo two >> a/b/x; cat < a/b/x", &["one", "two"]),
        ("cp -r a c; mv c/b/x c/y; rm -r a; ls", &["c"]),
        ("ls c; ls c/b", &["b  y"]),
        (
            "cat c/y none; echo $?",
            &["one", "two", "cat: none: not found", "1"],
        ),
        ("rm -r c; ls; echo done", &["done"]),
    ] {
        person.expect(line, rows)?;
    }
    Ok(())
}

/// Ctrl+C ends a program that never ends by itself.
fn stopping(person: &mut Person) -> Result {
    person.type_line("spin")?;
    person.control.press(&["ret"])?;
    thread::sleep(Duration::from_millis(500));
    let rows = person.look()?;
    check(!is_waiting(&rows), "`spin` has ended by itself", &rows)?;
    person.control.press(&["ctrl", "c"])?;
    person.wait_for("the prompt after Ctrl+C", REACTION, is_waiting)?;
    person.expect("echo $?", &["130"])
}

/// The shell says why a program has crashed, and everything goes on.
fn a_crash(person: &mut Person) -> Result {
    let printed = person.run("crash")?;
    // It is longer than a row.
    let text = printed.concat();
    let is_right = text.starts_with("crash: crashed: a forbidden access to memory")
        && text.matches("0x").count() == 2;
    check(is_right, "the reason of the crash is missing", &printed)?;
    person.expect("echo $?", &["139"])
}

/// A terminal that crashes takes only its own shell along, and both come back.
fn crash_of_a_terminal(person: &mut Person) -> Result {
    // Only a shell that goes on knows the first half of a line.
    for number in ["3", "4", "1"] {
        person.switch(number)?;
        person.wait_for("another terminal", COMMAND, is_waiting)?;
        person.type_line(&format!("echo {number} goes"))?;
    }
    person.switch("2")?;
    person.wait_for("terminal 2", COMMAND, is_waiting)?;
    person.type_line("probe crash-terminal")?;
    person.control.press(&["ret"])?;
    person.wait_for("a new terminal 2", COMMAND, |rows| rows == [PROMPT])?;
    person.expect("echo new", &["new"])?;
    for number in ["3", "4", "1"] {
        person.switch(number)?;
        let half = format!("{PROMPT} echo {number} goes");
        person.wait_for("the first half", COMMAND, |rows| rows.last() == Some(&half))?;
        person.control.type_text(" on")?;
        person.control.press(&["ret"])?;
        let whole = format!("{number} goes on");
        person.wait_for(&whole, COMMAND, |rows| {
            rows.contains(&whole) && is_waiting(rows)
        })?;
    }
    let serial = person.machine.serial()?;
    let is_logged = serial.contains("init: terminal/2 has ")
        && serial.contains("init: shell/2 was stopped, because it needs terminal/2")
        && serial.matches("was stopped, because").count() == 1;
    check(
        is_logged,
        "the log does not say it, or says more",
        &[serial],
    )
}

/// Tools get only what the shell allows, and pass on only what they have.
fn permissions(person: &mut Person) -> Result {
    person.expect("probe power", &["power: NotAllowed"])?;
    person.expect("probe files", &["everything outside was refused"])
}

/// `ps`, `free`, `date` and `sleep`, and no memory is lost by 200 programs.
fn tools(person: &mut Person) -> Result {
    let printed = person.run("ps")?;
    let has = |name: &str| {
        printed
            .iter()
            .any(|row| row.split_whitespace().last() == Some(name))
    };
    let names = ["init", "log", "files", "terminal/4", "shell/1", "ps"];
    check(
        names.into_iter().all(has),
        "`ps` leaves out somebody",
        &printed,
    )?;
    let printed = person.run("date")?;
    let is_date = matches!(&printed[..], [row] if row.contains(" UTC 20"));
    check(is_date, "no date", &printed)?;
    person.type_line("sleep 2")?;
    let start = Instant::now();
    person.control.press(&["ret"])?;
    person.wait_for("the end of `sleep 2`", COMMAND, is_waiting)?;
    let slept = start.elapsed();
    check(
        slept >= Duration::from_secs(2),
        &format!("`sleep 2` took {slept:?}"),
        &[],
    )?;

    let line = ["ls > /home/x"; 10].join("; ");
    // The first time, servers may keep memory that they need from then on.
    person.run(&line)?;
    let before = person.run("free")?;
    let numbers = before
        .last()
        .map_or("", |row| row.trim_start_matches("RAM:"));
    let numbers: Vec<u64> = numbers
        .split_whitespace()
        .filter_map(|number| number.parse().ok())
        .collect();
    let is_right =
        matches!(numbers[..], [all, used, free] if used > 0 && free > 0 && used + free == all);
    check(is_right, "`free` does not say how much is free", &before)?;
    for _ in 0..20 {
        person.run(&line)?;
    }
    let after = person.run("free")?;
    check(
        before == after,
        "after 200 programs, less RAM is free",
        &[before, after].concat(),
    )
}

/// `reboot` starts the computer again.
fn restart(person: &mut Person) -> Result {
    person.expect("ls", &["x"])?;
    person.type_line("reboot")?;
    person.control.press(&["ret"])?;
    person.wait_for("the first prompt again", START, |rows| rows == [PROMPT])?;
    // Files in RAM are gone.
    person.expect("ls", &[])
}
