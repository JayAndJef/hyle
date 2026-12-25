//! The rule for the language: every line that the shell accepts does the same in bash.
//!
//! The real bash runs whole batches of lines, and so does a small model here, which uses the
//! parser and the replacing of the shell. Both write down each command with its words and what
//! it reads, and really carry out the redirections, each in a folder of its own.
//!
//! **Nothing outside of these folders can be touched.** Bash gets only lines that the parser
//! accepts, finds no program, and every command is a function that writes itself down. Its own
//! commands, such as `cd`, are switched off, apart from four that the functions need. Lines
//! with a `/` or a `~` have no redirection and only one command, see [`is_harmless`].

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use proptest::prelude::*;
use shell::language::{Command, RedirectionKind, Refusal, parse, quote};
use shell::names::{BUILT_IN, KEYWORDS, ONLY_IN_BASH, belongs_to_bash};
use shell::replace::{Folders, Item, replace, replace_name};

/// How long bash may take for one batch.
const TIME_LIMIT: Duration = Duration::from_secs(20);

/// What comes before the lines of a batch. `$1` is the file for the notes.
///
/// Expanding the history is switched on, as at a prompt, because it looks at a line before
/// everything else and has rules of its own for quotes.
const PRELUDE: &str = r#"
exec 9>"$1"
shift
HISTFILE=
set -o history -o histexpand
[[ $- == *H* ]] && printf 'history\n' >&9
__note() {
    local word
    printf 'command %d\n' $# >&9
    for word; do printf '%d:%s\n' ${#word} "$word" >&9; done
    if [[ ! /dev/fd/0 -ef /dev/null ]]; then
        word=
        IFS= read -r -d '' word
        printf 'reads %d:%s\n' ${#word} "$word" >&9
    fi
    printf '%d;' $#
    return $(($# % 3))
}
__line() { local last=$?; printf 'line %d\n' "$1" >&9; return $last; }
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

/// A folder for one test, which is removed at the end.
struct Playground(PathBuf);

impl Playground {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("shell-{}-{count}", std::process::id());
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        fs::create_dir_all(path.join("nothing")).unwrap();
        // One folder more, so that `..` shows nothing that others change.
        for place in ["bash/in", "model/in"] {
            let place = path.join(place);
            fs::create_dir_all(place.join("d/e")).unwrap();
            fs::create_dir(place.join("d-f")).unwrap();
            for file in ["a", "b", "a b", ".h", "d/x", "d/.y", "d/e/x", "d-f/x"] {
                fs::write(place.join(file), file).unwrap();
            }
        }
        Self(path)
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.0.join(name).join("in")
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

/// Runs fixed lines in bash itself, with its own commands. Each one starts in a new folder
/// `/home` with the files of the example on the page and a folder `work`. Returns what each one
/// prints, and its result in `[]`. Returns `None` without bash.
///
/// The lines come from the tests, and stay in their folder.
pub fn run_lines(lines: &[&str]) -> Option<Vec<String>> {
    let bash = find_bash()?;
    let playground = Playground::new();
    let results = lines.iter().map(|line| {
        let top = playground.0.join("own");
        fs::create_dir_all(top.join("home/work")).unwrap();
        for (file, text) in [("a.txt", "one\n"), ("b c.txt", "two\n"), ("work/x", "")] {
            fs::write(top.join("home").join(file), text).unwrap();
        }
        // The end of a subshell is that of the line, also after `exit`.
        let script = format!(
            "HOME=$1/home; cd; unset OLDPWD\n(eval {})\nprintf '[%d]' $?",
            quote(line)
        );
        let printed = playground.bash(&bash, &script, &[&top]);
        fs::remove_dir_all(&top).unwrap();
        // Bash writes the whole path of the folder.
        printed.replace(top.to_str().unwrap(), "")
    });
    Some(results.collect())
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
/// would.
fn is_stable(line: &str) -> bool {
    let commands = parse(line).unwrap_or_default();
    let mut words = commands.iter().flat_map(|command| &command.words);
    words.all(|word| {
        let text = replace_name(word, 0);
        let is_outside = text.starts_with('/') || text.contains("..");
        !is_outside || text.matches('*').count() <= 1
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
}

impl Model {
    /// Returns whether a `*` at the start of a command could become a name that belongs to bash,
    /// such as that of a file `%`. The shell refuses this only when the line runs, see
    /// `a_name_from_a_star_can_belong_to_bash`, so there is nothing to compare.
    fn may_refuse(&self, line: &str) -> bool {
        let commands = parse(line).unwrap();
        let starts_with_star = |command: &Command| command.words[0].has_star();
        let mut new = commands.iter().flat_map(|command| &command.redirections);
        commands.iter().any(starts_with_star)
            && (new.any(|new| belongs_to_bash(&replace_name(&new.name, self.last)))
                || self
                    .folder
                    .list("")
                    .unwrap()
                    .iter()
                    .any(|item| belongs_to_bash(&item.name)))
    }

    /// Returns the notes for one line.
    fn run(&mut self, line: &str) -> String {
        let mut notes = String::new();
        for command in parse(line).unwrap() {
            if command.needs_success && self.last != 0 {
                continue;
            }
            let words = replace(&command.words, self.last, &self.folder).unwrap();
            let (mut stdin, mut stdout) = (None, None);
            let is_open = command.redirections.iter().all(|one| {
                let name = replace_name(&one.name, self.last);
                if name.is_empty() {
                    // Otherwise this would be the folder itself.
                    return false;
                }
                let name = self.folder.0.join(name);
                let mut how = OpenOptions::new();
                let (file, place) = match one.kind {
                    RedirectionKind::Read => (File::open(name), &mut stdin),
                    RedirectionKind::Replace => (File::create(name), &mut stdout),
                    RedirectionKind::Append => {
                        (how.append(true).create(true).open(name), &mut stdout)
                    }
                };
                *place = file.ok();
                place.is_some()
            });
            if !is_open {
                self.last = 1;
                continue;
            }
            writeln!(notes, "command {}", words.len()).unwrap();
            for word in &words {
                writeln!(notes, "{}:{word}", word.len()).unwrap();
            }
            if let Some(mut file) = stdin {
                let mut text = String::new();
                // This fails for a folder. Bash opens one, and then cannot read it either.
                let _ = file.read_to_string(&mut text);
                writeln!(notes, "reads {}:{text}", text.len()).unwrap();
            }
            if let Some(mut file) = stdout {
                write!(file, "{};", words.len()).unwrap();
            }
            self.last = (words.len() % 3) as u8;
        }
        notes
    }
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

/// Lets bash and the model run the same lines, all of which the parser accepts. Returns the
/// first difference.
fn compare(bash: &Path, lines: &[&str]) -> Result<(), String> {
    let playground = Playground::new();
    let mut model = Model {
        folder: Real(playground.folder("model")),
        last: 0,
    };
    let mut script = String::from(PRELUDE);
    let mut from_model = Vec::new();
    for line in lines {
        assert!(is_harmless(line), "{line}");
        if !model.may_refuse(line) {
            let number = from_model.len();
            write!(script, "__line {number}\n{line}\n").unwrap();
            from_model.push((line, format!("{number}\n{}", model.run(line))));
        }
    }
    script += "__line end\n";
    let notes = playground.0.join("notes");
    playground.bash(bash, &script, &[&notes]);
    let notes = read(&notes);
    let mut notes = notes.split("line ");
    assert_eq!(
        notes.next(),
        Some("history\n"),
        "the history is not expanded"
    );
    for (line, from_model) in from_model {
        let from_bash = notes.next().unwrap_or("nothing: it has stopped before");
        if from_bash != from_model {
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
    "x ../../bash*/in",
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
        read(&notes)
    };
    assert_eq!(run("a 'b c'"), "history\ncommand 2\n1:a\n3:b c\nline 0\n");
    // Its own commands are off, so this changes no folder.
    assert_eq!(
        run("cd d; true"),
        "history\ncommand 2\n2:cd\n1:d\ncommand 1\n4:true\nline 0\n"
    );
    // Bash finds no such line in the history, and does nothing.
    assert_eq!(run("a !zz"), "history\nline 0\n");
    // Here bash loses the `\x01`.
    let expected = "history\ncommand 2\n1:a\n3:\\\\a\nline 0\n";
    assert_eq!(run("a \"\\\x01\\a\"''"), expected);
    // Why these are refused: they do something else than their characters say.
    assert_eq!(run("a b=~"), "history\ncommand 2\n1:a\n7:b=/home\nline 0\n");
    assert_eq!(run("'%1'; a $?"), "history\ncommand 2\n1:a\n1:1\nline 0\n");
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
    (start, pieces).prop_map(|(start, pieces)| start.to_owned() + &pieces.concat())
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
    let is_accepted = |line: &&str| is_harmless(line) && is_stable(line) && parse(line).is_ok();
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
            let commands = parse(&line).unwrap();
            prop_assert_eq!(commands[0].words[1].text(), Some(text.as_str()));
        }
        let lines: Vec<String> = texts.iter().map(|text| format!("x {}", quote(text))).collect();
        compare_accepted(&lines)?;
    }
}

/// The random lines must not all be refused.
#[test]
fn many_random_lines_are_accepted() {
    use proptest::strategy::ValueTree as _;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let mut accepted = 0;
    for _ in 0..1_000 {
        let line = line().new_tree(&mut runner).unwrap().current();
        accepted += usize::from(parse(&line).is_ok());
    }
    assert!(accepted > 200, "only {accepted} of 1,000");
    assert_eq!(parse("a|b"), Err(Refusal::Pipe));
}
