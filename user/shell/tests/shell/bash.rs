//! The rule for the language: every line that the shell accepts does the same in bash.
//!
//! The real bash runs whole batches of lines, and so does a small model here, which uses the
//! parser and the replacing of the shell. Both write down each command with its words and what
//! it reads, and really carry out the redirections, each in a folder of its own. In a pipeline,
//! bash runs all commands at once, and the model one after the other.
//!
//! **Nothing outside of these folders can be touched.** Bash gets only lines that the parser
//! accepts, finds no program, and every command is a function that writes itself down. Its own
//! commands, such as `cd`, are switched off, apart from four that the functions need. Lines
//! with a `/` or a `~` have no redirection and only one command, see [`is_harmless`].

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use proptest::prelude::*;
use shell::language::{
    Command, Condition, Output, Piece, Pipeline, RedirectionKind, Refusal, parse, quote,
};
use shell::names::{BUILT_IN, KEYWORDS, ONLY_IN_BASH, belongs_to_bash, runs_only_alone};
use shell::replace::{Folders, Item, replace, replace_name};

/// How long bash may take for one batch.
const TIME_LIMIT: Duration = Duration::from_secs(20);

/// What comes before the lines of a batch. `$1` is the file for the notes.
///
/// Expanding the history is switched on, as at a prompt, because it looks at a line before
/// everything else and has rules of its own for quotes.
///
/// Each command writes one note, and then a text to `stderr` and one to `stdout`. The last one can end it, if nobody reads.
const PRELUDE: &str = r#"
exec 9>"$1"
shift
HISTFILE=
set -o history -o histexpand
[[ $- == *H* ]] && printf 'history\n' >&9
__note() {
    local word part note
    printf -v note 'command %d\n' $#
    for word; do printf -v part '%d:%s\n' ${#word} "$word"; note+=$part; done
    if [[ ! /dev/fd/0 -ef /dev/null ]]; then
        word=
        IFS= read -r -d '' word 2>/dev/null
        printf -v part 'reads %d:%s\n' ${#word} "$word"
        note+=$part
    fi
    printf '%s\n' "${note//$'\n'/$'\2'}" >&9
    printf 'e%d;' $# >&2
    printf '%d;' $#
    return $(($# % 3))
}
__line() { local last=$?; printf 'LINE %d\n' "$1" >&9; return $last; }
command_not_found_handle() { __note "$@"; }
a() { __note a "$@"; }
b() { __note b "$@"; }
x() { __note x "$@"; }
.() { __note . "$@"; }
:() { __note : "$@"; }
cd() { __note cd "$@"; }
for name in $(compgen -b); do
    [[ $name == @(enable|local|printf|read|return) ]] || enable -n "$name"
done
enable -n enable
"#;

/// Where the lines run, within the folder for bash or for the model. So `..` shows nothing that
/// others change, up to three times.
const INSIDE: &str = "one/two/in";

/// A folder for one test, which is removed at the end.
struct Playground(PathBuf);

impl Playground {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("shell-{}-{count}", std::process::id());
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        fs::create_dir_all(path.join("nothing")).unwrap();
        for name in ["bash", "model"] {
            let place = path.join(name).join(INSIDE);
            fs::create_dir_all(place.join("d/e")).unwrap();
            fs::create_dir(place.join("d-f")).unwrap();
            for file in ["a", "b", "a b", ".h", "d/x", "d/.y", "d/e/x", "d-f/x"] {
                fs::write(place.join(file), file).unwrap();
            }
        }
        Self(path)
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.0.join(name).join(INSIDE)
    }

    /// Lets bash run a script in the folder for it. Returns what it has printed.
    fn bash(&self, bash: &Path, script: &str, arguments: &[&Path]) -> String {
        let [file, output] = ["script", "output"].map(|name| self.0.join(name));
        fs::write(&file, script).unwrap();
        let mut child = Process::new(bash)
            .args(["--norc", "--noprofile"])
            .arg(file)
            .args(arguments)
            .env_clear()
            .env("LC_ALL", "C")
            .env("HOME", "/home")
            .env("PATH", self.0.join("nothing"))
            .current_dir(self.folder("bash"))
            .stdin(Stdio::null())
            .stdout(File::create(&output).unwrap())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() > TIME_LIMIT {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("bash takes too long");
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        read(&output)
    }
}

impl Drop for Playground {
    fn drop(&mut self) {
        // If something is left, `cargo clean` removes it.
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read(path: &Path) -> String {
    String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned()
}

/// Finds bash 5.3 or later: the page describes what that version does. Without one, this says
/// so, also if `cargo test` hides what tests print, and returns `None`.
fn find_bash() -> Option<PathBuf> {
    let folders = std::env::var_os("PATH").unwrap_or_default();
    let is_new = |bash: &PathBuf| {
        let script = "((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 503))";
        let result = Process::new(bash).args(["-c", script]).status();
        result.is_ok_and(|status| status.success())
    };
    let bash = std::env::split_paths(&folders)
        .map(|folder| folder.join("bash"))
        .find(|bash| bash.is_file())
        .filter(is_new);
    if bash.is_none() {
        // `eprintln!` would be hidden.
        let mut stderr = std::io::stderr();
        let _ = writeln!(
            stderr,
            "NOT TESTED: there is no bash 5.3 or later to compare with"
        );
    }
    bash
}

/// What the [tools](crate::tools) do, for bash. It finds no real program.
const TOOLS: &str = r#"
cat() {
    local file code=0
    local -a text
    if (($# == 0)); then
        while IFS= read -r file; do printf '%s\n' "$file"; done
        printf '%s' "$file"
        return
    fi
    for file; do
        [[ -f $file ]] || { echo "cat: $file: not found" >&2; code=1; }
    done
    for file; do
        [[ -f $file ]] && { mapfile text < "$file"; printf '%s' "${text[@]}"; }
    done
    return $code
}
print() { echo 'to stderr' >&2; local IFS='|'; echo "$*"; }
lines() { local -a text; mapfile text; echo ${#text[@]}; }
take() { local line left=$1; while ((left-- > 0)) && IFS= read -r line; do echo "$line"; done; }
many() { local line; for ((line = 1; line <= $1; line++)); do echo $line; done; }
flood() { while echo y; do :; done; }
code() { return $1; }
quiet() { :; }
"#;

/// What a line has done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// What it has printed to `stdout`.
    pub printed: String,
    /// Its result, or the code with which it has ended the shell.
    pub result: u8,
    /// All files in `/home` and what is in them.
    pub files: Vec<(String, String)>,
}

/// Runs lines in bash itself, with its own commands and our [`TOOLS`]. Each one starts in a new
/// folder `/home` with the files of the example on the page and a folder `work`. A message of
/// bash is the line `MESSAGE`. Returns `None` without bash.
///
/// The words of the lines come from the tests, and all of them stay in their folder.
pub fn run_lines(lines: &[&str]) -> Option<Vec<Outcome>> {
    let bash = find_bash()?;
    let playground = Playground::new();
    let top = playground.0.join("own");
    let mut script = String::from(TOOLS);
    for (number, line) in lines.iter().enumerate() {
        let home = top.join(number.to_string()).join("home");
        fs::create_dir_all(home.join("work")).unwrap();
        for (file, text) in [("a.txt", "one\n"), ("b c.txt", "two\n"), ("work/x", "")] {
            fs::write(home.join(file), text).unwrap();
        }
        // The end of a subshell is that of the line, also after `exit`.
        let line = quote(line);
        writeln!(
            script,
            "(HOME=$1/{number}/home; cd; unset OLDPWD; eval {line}) > $1/{number}/printed\n\
             echo $? > $1/{number}/result"
        )
        .unwrap();
    }
    playground.bash(&bash, &script, &[&top]);
    let start = playground.0.join("script").display().to_string();
    let results = (0..lines.len()).map(|number| {
        let place = top.join(number.to_string());
        let normal = |text: String| {
            // Bash writes the whole path of the folder.
            let text = text.replace(place.to_str().unwrap(), "");
            with_marks(&text, &[&start])
        };
        let files = contents(&place.join("home"));
        Outcome {
            printed: normal(read(&place.join("printed"))),
            result: read(&place.join("result")).trim().parse().unwrap(),
            files: files
                .into_iter()
                .map(|(name, text)| (name, normal(text)))
                .collect(),
        }
    });
    Some(results.collect())
}

/// Replaces each line that begins with one of these by `MESSAGE`.
pub fn with_marks(text: &str, starts: &[&str]) -> String {
    let lines = text.split_inclusive('\n').map(|line| {
        if starts.iter().any(|start| line.starts_with(start)) {
            "MESSAGE\n"
        } else {
            line
        }
    });
    lines.collect()
}

/// Returns whether nothing of a line can reach outside of the folder, even if the parser has
/// taken it apart in a wrong way.
///
/// Without a `/` and a `~`, no word leads out of the folder, and bash finds no program. With
/// one, there must be a single command, which is the function `x`, and no redirection.
fn is_harmless(line: &str) -> bool {
    let is_inside = !line.contains(['/', '~']);
    let is_simple =
        line.starts_with("x ") && !line.contains(['<', '>', ';', '&', '|', '(', ')', '`', '\n']);
    is_inside || is_simple
}

/// Returns whether no word of a line lists folders outside that change all the time, as `/*/*`
/// would. Nor does one lead with `..` to where other tests have their folders.
fn is_stable(line: &str) -> bool {
    let pipelines = parse(line).unwrap_or_default();
    let mut words = commands(&pipelines).flat_map(|command| &command.words);
    words.all(|word| {
        let text = replace_name(word, 0);
        let stars = text.matches('*').count();
        let ups = text.matches("..").count();
        if text.starts_with('/') {
            stars <= 1
        } else {
            stars == 0 || ups == 0 || (stars == 1 && ups <= INSIDE.split('/').count())
        }
    })
}

/// Returns all commands of a line.
fn commands(pipelines: &[Pipeline]) -> impl Iterator<Item = &Command> {
    pipelines.iter().flat_map(|pipeline| &pipeline.commands)
}

/// Returns whether each pipeline of a line can do only one thing in bash. All of its commands
/// run at the same time there, so no file may matter to two of them.
fn is_settled(line: &str) -> bool {
    let pipelines = parse(line).unwrap_or_default();
    pipelines.iter().all(|Pipeline { commands, .. }| {
        let mut files: Vec<_> = commands.iter().flat_map(|one| &one.redirections).collect();
        let writes = files.iter().any(|one| one.kind != RedirectionKind::Read);
        let mut words = commands.iter().flat_map(|one| &one.words);
        let has_star = words.any(|word| word.has_star());
        let is_open = |name: &shell::language::Word| name.pieces.contains(&Piece::LastResult);
        let has_open = files.iter().any(|one| is_open(&one.name));
        let count = files.len();
        files.sort_by_key(|one| replace_name(&one.name, 0));
        files.dedup_by_key(|one| replace_name(&one.name, 0));
        let is_apart = files.len() == count && !(has_open && count > 1);
        commands.len() == 1 || (is_apart && !(has_star && writes))
    })
}

/// The files of a real folder.
struct Real(PathBuf);

impl Folders for Real {
    fn list(&self, path: &str) -> Option<Vec<Item>> {
        let entries = fs::read_dir(self.0.join(path)).ok()?;
        let item = |entry: std::io::Result<fs::DirEntry>| {
            let entry = entry.ok()?;
            Some(Item {
                name: entry.file_name().into_string().ok()?,
                // Follows links, as bash does. locOS has none.
                is_folder: entry.path().is_dir(),
            })
        };
        Some(entries.filter_map(item).collect())
    }

    fn exists(&self, path: &str) -> bool {
        fs::metadata(self.0.join(path)).is_ok()
    }
}

/// Runs lines as the shell does, but only notes the commands.
struct Model {
    folder: Real,
    last: u8,
    /// How bash begins its messages, up to the number of the line in its script.
    script: String,
}

/// What a command in the model has done.
struct Ran {
    notes: String,
    /// What it has printed into the pipe.
    printed: String,
    result: u8,
}

impl Model {
    /// Returns whether a `*` at the start of a command could become a name that belongs to bash,
    /// such as that of a file `%`, or in a pipeline one that cannot run there. The shell
    /// refuses this only when the line runs, see `a_name_from_a_star_can_belong_to_bash`, so
    /// there is nothing to compare.
    fn may_refuse(&self, line: &str) -> bool {
        let pipelines = parse(line).unwrap();
        let is_refused = |name: &str| belongs_to_bash(name) || runs_only_alone(name);
        let mut new = commands(&pipelines).flat_map(|command| &command.redirections);
        commands(&pipelines).any(|command| command.words[0].has_star())
            && (new.any(|new| is_refused(&replace_name(&new.name, self.last)))
                || self
                    .folder
                    .list("")
                    .unwrap()
                    .iter()
                    .any(|item| is_refused(&item.name)))
    }

    /// Returns the notes for one line, which is at this place in the script of bash.
    fn run(&mut self, line: &str, place: usize) -> String {
        let mut notes = String::new();
        for pipeline in parse(line).unwrap() {
            if !pipeline.condition.fits(self.last) {
                continue;
            }
            let mut pipe = None;
            let mut last = 0;
            for command in &pipeline.commands {
                let ran = self.run_command(command, pipe.take(), place);
                notes += &ran.notes;
                pipe = Some(ran.printed);
                last = ran.result;
            }
            self.last = last;
        }
        notes
    }

    /// Runs one command, with what comes through the pipe.
    fn run_command(&self, command: &Command, pipe: Option<String>, place: usize) -> Ran {
        let mut ran = Ran {
            notes: String::new(),
            printed: String::new(),
            result: 1,
        };
        let words = replace(&command.words, self.last, &self.folder).unwrap();
        let (mut stdin, mut stdout, mut stderr) = (None, None, None);
        for one in &command.redirections {
            let name = replace_name(&one.name, self.last);
            let path = self.folder.0.join(&name);
            let mut how = OpenOptions::new();
            let (file, output) = match one.kind {
                RedirectionKind::Read => (File::open(&path), None),
                RedirectionKind::Replace(output) => (File::create(&path), Some(output)),
                RedirectionKind::Append(output) => {
                    (how.append(true).create(true).open(&path), Some(output))
                }
            };
            // The path of an empty name is the folder itself.
            let file = if name.is_empty() {
                Err(ErrorKind::NotFound)
            } else {
                file.map_err(|error| error.kind())
            };
            let place_of_file = match output {
                None => &mut stdin,
                Some(Output::Stdout) => &mut stdout,
                Some(Output::Stderr) => &mut stderr,
            };
            match file {
                Ok(file) => *place_of_file = Some(file),
                Err(error) => {
                    if let Some(mut stderr) = stderr {
                        let error = match error {
                            ErrorKind::NotFound => "No such file or directory",
                            ErrorKind::IsADirectory => "Is a directory",
                            other => panic!("{other:?}"),
                        };
                        let script = &self.script;
                        writeln!(stderr, "{script}: line {place}: {name}: {error}").unwrap();
                    }
                    return ran;
                }
            }
        }
        writeln!(ran.notes, "command {}", words.len()).unwrap();
        for word in &words {
            writeln!(ran.notes, "{}:{word}", word.len()).unwrap();
        }
        let text = match stdin {
            Some(mut file) => {
                let mut text = String::new();
                // This fails for a folder. Bash opens one, and then cannot read it either.
                let _ = file.read_to_string(&mut text);
                Some(text)
            }
            None => pipe,
        };
        if let Some(text) = text {
            writeln!(ran.notes, "reads {}:{text}", text.len()).unwrap();
        }
        if let Some(mut file) = stderr {
            write!(file, "e{};", words.len()).unwrap();
        }
        let printed = format!("{};", words.len());
        match stdout {
            Some(mut file) => write!(file, "{printed}").unwrap(),
            None => ran.printed = printed,
        }
        ran.result = (words.len() % 3) as u8;
        ran
    }
}

/// Returns the notes of a line so that they can be compared. In a pipeline, all commands run at
/// the same time, so the order of the notes says nothing.
fn in_order(line: &str, notes: &str) -> String {
    if parse(line)
        .unwrap()
        .iter()
        .all(|one| one.commands.len() == 1)
    {
        return notes.into();
    }
    let mut notes: Vec<_> = notes.split("command ").collect();
    notes.sort_unstable();
    notes.join("command ")
}

/// Returns the names and contents of all files in a folder, without those in other folders.
fn contents(folder: &Path) -> Vec<(String, String)> {
    let mut files: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_type().unwrap().is_file())
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, read(&entry.path()))
        })
        .collect();
    files.sort();
    files
}

/// Returns the notes that bash has written. It writes line by line, so each note comes as one, in
/// which the character 2 ends the lines. Otherwise those of a pipeline could mix.
fn read_notes(path: &Path) -> String {
    read(path).replace("\x02\n", "\n").replace('\x02', "\n")
}

/// Lets bash and the model run the same lines, all of which the parser accepts. Returns the
/// first difference.
fn compare(bash: &Path, lines: &[&str]) -> Result<(), String> {
    let playground = Playground::new();
    let mut model = Model {
        folder: Real(playground.folder("model")),
        last: 0,
        script: playground.0.join("script").display().to_string(),
    };
    let mut script = String::from(PRELUDE);
    let mut from_model = Vec::new();
    for line in lines {
        assert!(is_harmless(line), "{line}");
        if !model.may_refuse(line) {
            let number = from_model.len();
            writeln!(script, "__line {number}").unwrap();
            let place = script.lines().count() + 1;
            writeln!(script, "{line}").unwrap();
            from_model.push((line, format!("{number}\n{}", model.run(line, place))));
        }
    }
    script += "__line end\n";
    let notes = playground.0.join("notes");
    playground.bash(bash, &script, &[&notes]);
    let notes = read_notes(&notes);
    let mut notes = notes.split("LINE ");
    assert_eq!(
        notes.next(),
        Some("history\n"),
        "the history is not expanded"
    );
    for (line, from_model) in from_model {
        let from_bash = notes.next().unwrap_or("nothing: it has stopped before");
        if in_order(line, from_bash) != in_order(line, &from_model) {
            return Err(format!(
                "{line:?}\n--- bash:\n{from_bash}\n--- this shell:\n{from_model}"
            ));
        }
    }
    let [from_bash, from_model] = ["bash", "model"].map(|name| contents(&playground.folder(name)));
    if from_bash == from_model {
        Ok(())
    } else {
        Err(format!("the files differ: {from_bash:?}\n{from_model:?}"))
    }
}

/// Lines for the rows of the tables on the page, and others that have been difficult.
const LINES: &[&str] = &[
    "",
    "   ",
    "# comment",
    "a;",
    "a; b x;b;   a",
    "a && b x && a",
    "a x y && b; b",
    "a x&&b;a x y&&b x y&&a",
    "a $?; a $?; a x $?; a $?",
    "a 'b  c' \"d  e\" f\\ g\\\th",
    r#"a "\"\\\`\$?$?" "\a\'\*\!\ " '\'"#,
    r"a \a\\\'\$\`\!\?\*\[\]\{\}\(\)\<\>\|\&\;\#",
    r#"a '' "" ''"" b''"#,
    r#"'' a"#,
    "a b#c #d",
    "a \\#b '#'c ''#d;#e",
    "a b;#it's \"x",
    "'if' a; \"time\" b; i\\f; '{' ; \\}; '[['; \\!",
    "a if then do",
    "cd d; echo a > c; echo *; pwd; exit; help",
    "a = b=c =d 1=2 b+=c",
    "1A=2; =b; A-=1; +=1; 'A'=1; A\\=1; A''=1; A$?=1; é=1",
    // Words with `*`.
    "a *",
    "a .* *.*",
    "a d* *none*",
    "a **; a ***b",
    "a \\* '*' \"*\" \\** 'a'* \"a \"* a\\ * '.'*",
    "*",
    "a * > new; a *; a * >> new; a < new",
    // Pipelines.
    "a | b; a x | b y | x",
    "a|b x|x>c;b<c",
    "a x y | b && a; a | b || b; a | b x y || x; a | b x y && x",
    "a x y || b; a || b; a || b || x; a $?",
    "a && b || x; a x y && b || x; a || b && x; a x y || b && x; a x y && b && a || x; a $?",
    "a x; a $? | b $? $? || x $?; a $?",
    "a ||b||a",
    "a | b | a | b | a | b | x",
    "'cd' a; echo a | b; b | 'echo' x | echo",
    "a > c | b; b < c",
    "a | b < a; a | b < none; a $?; a | b < none | x",
    "a < none | b; a $?; a > '' | b",
    "nosuch | b; b | nosuch x; a $?",
    "a \\| '|' \"||\" b\\|| x",
    "a * | b d*",
    "a | b # | x",
    "a | > c b; b < c; > d a | b; a | 2> c b; b < c",
    "a 2>c|b;b<c",
    // `stderr`.
    "a 2> c; b < c; a x 2>> c; b < c; b x 2>c; b < c",
    "2> c a; b < c; 2>>c a x; b < c; a 2>c>d; a 2> c > e; b < c; b < e",
    "a > c 2> e; b < c; b < e; a 2> c 2> e; b < c; b < e",
    "a > c 2> c; b < c; a x 2>> c >> c; b < c",
    "a 2 2> c; a 2 2>> c; b < c; a 2 > c; a2> c; a\\2> c; b < c",
    "a ''2> c; a '2'> c; a \"2\"> c; a \\2> c; a $?2> c; b < c",
    "a 22 2> 2 2; b < 2; a > 2 2> 2x; b < 2; b < 2x",
    "a 2> none 2> ''; a $?; b < none; a 2> d; a $?",
    "a 2> c < none; b < c; a < none 2> e; b < e; a 2> c > ''; b < c; a 2>> c > d; b < c",
    "a 2> c | b 2> e; x < c; x < e; a 2> c < none | b; x < c",
    "a 2> $?; a x 2> \"$?\"b; a *",
    // Redirections.
    "a > c; b < c; a x >> c; b < c; b x > c; b < c",
    "> c a; < c b; a >c x <a y",
    "a > c > e; b < c; b < e",
    "a < a < b; a < none; a $?; a < none > never; a *",
    "a > d; a $?; a > ''; a < d",
    "a < none && b; a < none; b $?",
    "a 2 > c; a 2\\>c 2'>'c; a c2>c; a $?>c; b < c",
    "a x > $?; a x > \"$?\"b; a *",
    "a > 'c c'; a *; b < c\\ c",
    "a>c&&b<c;a>>c",
    "a > .; a > ..; a $?",
    // The history looks for a `!` and has its own rules for quotes.
    r#"a "it's" '!x'"#,
    r#"a \" '!x' \' '!y' "\"" '!z'"#,
    r#"a '\' '!x' "\\" '!y' \\'!z'"#,
    r#"a "\!x" \!x '!!' # it's !x "!y"#,
    "a b^c^d; b ^b^c",
];

/// The same for lines with paths that lead out of the folder.
const PATHS: &[&str] = &[
    "x ~ ~/ ~/a ~/'b c' ~/\"$?\"",
    "x a~ '~' \\~ \"~\" ''~ \"~/a\" ~/~ a/~",
    "x =\\~ 'a=~' b:'~' \"\\~\"",
    "x d* d*/ */",
    "x */x */e/* */*/x */.y */.* */none",
    "x \"d/\"* d'/'* *'/'x",
    "x */.",
    "x */..",
    "x d//*",
    "x *//x",
    "x .//*//",
    "x ./d*///",
    "x d/./*",
    "x d/../d/*/",
    "x none/../*",
    "x a/*",
    "x a/../*",
    "x */e//x",
    "x d/e//x*",
    "x ../*",
    "x ../../two*/in",
    "x ../../../../bash*/one/two/in",
    "x /*",
    "x //*/",
    "x ~/*",
    "x *'//'x",
    "x '*/'x",
    "x \\/ho*",
];

#[test]
fn fixed_lines_do_the_same_in_bash() {
    let Some(bash) = find_bash() else { return };
    for lines in [LINES, PATHS] {
        for line in lines {
            if let Err(refusal) = parse(line) {
                panic!("{line}: {refusal}");
            }
        }
        if let Err(difference) = compare(&bash, lines) {
            panic!("{difference}");
        }
    }
}

/// A test that can only pass proves nothing.
#[test]
fn a_difference_is_noticed() {
    let Some(bash) = find_bash() else { return };
    let playground = Playground::new();
    let notes = playground.0.join("notes");
    let run = |line: &str| {
        let script = format!("{PRELUDE}{line}\n__line end\n");
        playground.bash(&bash, &script, &[&notes]);
        read_notes(&notes)
    };
    assert_eq!(run("a 'b c'"), "history\ncommand 2\n1:a\n3:b c\nLINE 0\n");
    // Its own commands are off, so this changes no folder.
    assert_eq!(
        run("cd d; true"),
        "history\ncommand 2\n2:cd\n1:d\ncommand 1\n4:true\nLINE 0\n"
    );
    // Bash finds no such line in the history, and does nothing.
    assert_eq!(run("a !zz"), "history\nLINE 0\n");
    // Here bash loses the `\x01`.
    let expected = "history\ncommand 2\n1:a\n3:\\\\a\nLINE 0\n";
    assert_eq!(run("a \"\\\x01\\a\"''"), expected);
    // Why these are refused: they do something else than their characters say.
    // The number of another stream, and a pipe for `stderr` too.
    assert_eq!(run("a 02> c; b < c"), run("a 2> c; b < c"));
    let expected = "history\ncommand 1\n1:a\ncommand 1\n1:b\nreads 5:e1;1;\nLINE 0\n";
    assert_eq!(run("a |& b"), expected);
    assert_eq!(run("a b=~"), "history\ncommand 2\n1:a\n7:b=/home\nLINE 0\n");
    assert_eq!(run("'%1'; a $?"), "history\ncommand 2\n1:a\n1:1\nLINE 0\n");
}

/// Compares the lists of names with those of bash.
#[test]
fn bash_has_the_same_names() {
    let Some(bash) = find_bash() else { return };
    let playground = Playground::new();
    let names = |script| {
        let output = playground.bash(&bash, script, &[]);
        let mut names: Vec<_> = output.lines().map(String::from).collect();
        names.sort();
        names
    };
    let sorted = |names: &[&'static str]| {
        let mut names = names.to_vec();
        names.sort_unstable();
        names
    };
    assert_eq!(names("compgen -k"), sorted(&KEYWORDS));
    let built_in = [&ONLY_IN_BASH[..], &BUILT_IN[..]].concat();
    assert_eq!(names("compgen -b"), sorted(&built_in));
}

/// Pieces of lines: everything that is special, short words, and spaces.
fn piece() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        8 => Just(" "),
        8 => prop::sample::select(vec!["a", "b", "x", "a", "b", "c", "d"]),
        6 => prop::sample::select(vec!["'", "\"", "\\"]),
        6 => prop::sample::select(vec!["*", "$?", ";", "&&", ">", ">>", "<", "#"]),
        5 => prop::sample::select(vec!["|", "||", "|", " 2>", " 2>>", "2>", "2"]),
        2 => prop::sample::select(vec![
            "=", ":", "+", "-", ".", "^", "%", ",", "@", "1", "2", "A=", "é", "\t", "_",
        ]),
        1 => prop::sample::select(vec![
            "!", "$", "`", "?", "[", "]", "{", "}", "(", ")", "|", "&", "if", "time", "''", "\"\"",
        ]),
    ]
}

/// A line that the parser accepts, without a path that leads out of the folder.
fn line() -> impl Strategy<Value = String> {
    // Most lines start with a word, because otherwise few are accepted.
    let start = prop::sample::select(vec!["a ", "b", "", "a x"]);
    let pieces = prop::collection::vec(piece(), 0..14);
    let any = (start, pieces).prop_map(|(start, pieces)| start.to_owned() + &pieces.concat());
    prop_oneof![any, list()]
}

/// A line that is a list of pipelines without mistakes, with many redirections.
fn list() -> impl Strategy<Value = String> {
    let word = prop::sample::select(vec![
        "a", "b", "x", "a x", "b $?", "x 2", "nosuch", "echo a", "b x y", "a *",
    ]);
    let redirection = prop::sample::select(vec![">", ">>", "<", "2>", "2>>", "2> c <"]);
    let file = prop::sample::select(vec!["a", "b", "c", "f", "g", "h", "none", "$?", "d", "''"]);
    let redirections = prop::collection::vec((redirection, file), 0..3);
    let separator = prop::sample::select(vec!["|", "|", " | ", "||", "&&", ";"]);
    let commands = prop::collection::vec((word, redirections, separator), 1..6);
    commands.prop_map(|commands| {
        let mut line = String::new();
        for (index, (word, redirections, separator)) in commands.iter().enumerate() {
            if index > 0 {
                line += separator;
            }
            line += word;
            for (kind, file) in redirections {
                write!(line, " {kind} {file}").unwrap();
            }
        }
        line
    })
}

/// A line with a path: one command without redirections.
fn path_line() -> impl Strategy<Value = String> {
    let piece = prop::sample::select(vec![
        "/", "/", "/", "~", "~", "*", "*", "d", "e", "x", ".", "..", " ", " ", "'", "\"", "\\",
        "=", ":", "$?", "none", "d/", "home", "#",
    ]);
    let pieces = prop::collection::vec(piece, 1..12);
    pieces.prop_map(|pieces| "x ".to_owned() + &pieces.concat())
}

/// Compares those lines of a batch that the parser accepts.
fn compare_accepted(lines: &[String]) -> Result<(), TestCaseError> {
    let Some(bash) = find_bash() else {
        return Ok(());
    };
    let is_accepted = |line: &&str| {
        is_harmless(line) && is_stable(line) && is_settled(line) && parse(line).is_ok()
    };
    let accepted: Vec<&str> = lines
        .iter()
        .map(String::as_str)
        .filter(is_accepted)
        .collect();
    compare(&bash, &accepted).map_err(TestCaseError::fail)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 16, ..ProptestConfig::default() })]

    #[test]
    fn random_lines_do_the_same_in_bash(lines in prop::collection::vec(line(), 300)) {
        compare_accepted(&lines)?;
    }

    #[test]
    fn random_paths_do_the_same_in_bash(lines in prop::collection::vec(path_line(), 200)) {
        compare_accepted(&lines)?;
    }

    /// Text that is quoted for a completed name stands for itself, also in bash.
    #[test]
    fn quoted_text_is_one_word(texts in prop::collection::vec("[ -~é]{1,12}", 50)) {
        for text in &texts {
            let line = format!("a {}", quote(text));
            let pipelines = parse(&line).unwrap();
            prop_assert_eq!(pipelines[0].commands[0].words[1].text(), Some(text.as_str()));
        }
        let lines: Vec<String> = texts.iter().map(|text| format!("x {}", quote(text))).collect();
        compare_accepted(&lines)?;
    }
}

/// The random lines must not all be refused, and have what is to be compared.
#[test]
fn many_random_lines_are_accepted() {
    use proptest::strategy::ValueTree as _;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let (mut accepted, mut pipes, mut failures, mut errors) = (0, 0, 0, 0);
    for _ in 0..1_000 {
        let line = line().new_tree(&mut runner).unwrap().current();
        let Ok(pipelines) = parse(&line) else {
            continue;
        };
        accepted += 1;
        if is_settled(&line) {
            pipes += usize::from(pipelines.iter().any(|one| one.commands.len() > 1));
            let is_failure = |one: &Pipeline| one.condition == Condition::Failure;
            failures += usize::from(pipelines.iter().any(is_failure));
            let mut all = commands(&pipelines).flat_map(|one| &one.redirections);
            errors += usize::from(all.any(|one| {
                matches!(
                    one.kind,
                    RedirectionKind::Replace(Output::Stderr)
                        | RedirectionKind::Append(Output::Stderr)
                )
            }));
        }
    }
    assert!(accepted > 200, "only {accepted} of 1,000");
    let counts = [pipes, failures, errors];
    assert!(counts.iter().all(|count| *count > 20), "only {counts:?}");
    assert_eq!(parse("a |& b"), Err(Refusal::PipeForBoth));
}
