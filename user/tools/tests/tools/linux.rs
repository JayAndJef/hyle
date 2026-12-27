//! The same lines with our tools and with those of this computer. Both must have the same
//! result, and leave the same files behind.
//!
//! The tools of this computer work in a new folder for each line, and no path in a line may
//! lead out of it. Without the GNU tools, these tests do nothing.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::world::{Line, World};

/// What is there before each line. A name with `/` at its end is a folder, and each file holds
/// its own path.
const FILES: [&str; 12] = [
    ".h",
    "a",
    "b",
    "d/x",
    "d/sub/y",
    "d/sub/deep/z",
    "e/",
    "p/f",
    "p/s/f",
    "q/f",
    "q/s/f",
    // Here, `a` is a folder and `d` a file.
    "full/a/",
];

/// Where our tools work. A link that leads here leads to a [`Folder`] for the tools of this computer.
const HOME: &str = "/home/";

/// A new folder, which disappears with this value.
pub struct Folder(pub PathBuf);

impl Folder {
    /// Has nothing in it.
    pub fn empty() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("hyle-tools-{}-{count}", std::process::id());
        let folder = Self(std::env::temp_dir().join(name));
        // It fails if there is one already. So nothing is lost at the end.
        fs::create_dir(&folder.0).unwrap();
        folder
    }

    fn new() -> Self {
        let folder = Self::with(&FILES);
        fs::write(folder.0.join("full/d"), "full/d").unwrap();
        folder
    }

    /// Makes files and folders as `World::with` does.
    pub fn with(paths: &[&str]) -> Self {
        let folder = Self::empty();
        for path in paths {
            let whole = folder.0.join(path);
            if path.ends_with('/') {
                fs::create_dir_all(whole).unwrap();
            } else {
                fs::create_dir_all(whole.parent().unwrap()).unwrap();
                fs::write(whole, path).unwrap();
            }
        }
        folder
    }

    /// Makes a link. A target in `/home` lies in this folder instead.
    pub fn link(&self, path: &str, target: &str) {
        let target = match target.strip_prefix(HOME) {
            Some(rest) => self.0.join(rest),
            None => target.into(),
        };
        symlink(target, self.0.join(path)).unwrap();
    }

    /// Runs a tool of this computer. Returns its result, its output and whether it has printed
    /// a message.
    pub fn run(&self, line: &str) -> (u64, String, bool) {
        let (result, out, has_message) = self.run_line(&Line::read(line));
        (result, String::from_utf8(out).unwrap(), has_message)
    }

    /// Does the same, and the output need not be text.
    pub fn run_line(&self, line: &Line<'_>) -> (u64, Vec<u8>, bool) {
        let Line {
            words,
            input,
            output,
        } = line;
        for path in words
            .iter()
            .chain(input)
            .chain(output.iter().map(|(path, _)| path))
        {
            assert!(stays_inside(path), "{path} leads out of the folder");
        }
        let mut command = Command::new(&gnu_tools().unwrap()[words[0]]);
        command.args(&words[1..]).current_dir(&self.0);
        command.env("LC_ALL", "C").stdin(Stdio::null());
        if let Some(path) = input {
            command.stdin(File::open(self.0.join(path)).unwrap());
        }
        if let Some((path, append)) = output {
            let mut options = File::options();
            options
                .create(true)
                .append(*append)
                .write(true)
                .truncate(!*append);
            command.stdout(options.open(self.0.join(path)).unwrap());
        }
        let done = command.output().unwrap();
        let result = done.status.code().unwrap();
        let has_message = !done.stderr.is_empty();
        (result.try_into().unwrap(), done.stdout, has_message)
    }

    /// Returns the same as `World::tree`.
    pub fn tree(&self) -> Vec<(String, String)> {
        fn add(folder: &Path, before: &str, tree: &mut Vec<(String, String)>) {
            for entry in fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                let path = format!("{before}{}", entry.file_name().to_str().unwrap());
                let kind = entry.file_type().unwrap();
                if kind.is_symlink() {
                    let target = fs::read_link(entry.path()).unwrap();
                    let target = target.into_os_string().into_string().unwrap();
                    tree.push((format!("{path}@"), target));
                } else if kind.is_dir() {
                    let path = format!("{path}/");
                    add(&entry.path(), &path, tree);
                    tree.push((path, String::new()));
                } else {
                    tree.push((path, fs::read_to_string(entry.path()).unwrap()));
                }
            }
        }
        let mut tree = Vec::new();
        add(&self.0, "", &mut tree);
        let here = format!("{}/", self.0.display());
        for (_, contents) in &mut tree {
            if let Some(rest) = contents.strip_prefix(&here) {
                *contents = format!("{HOME}{rest}");
            }
        }
        tree.sort();
        tree
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // It is the one that `new` has made. If this fails, a few small files stay.
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Returns whether no part of a path leads above the folder in which it begins.
fn stays_inside(path: &str) -> bool {
    let mut depth = 0_i32;
    for part in path.split('/') {
        depth += match part {
            "" | "." => 0,
            ".." => -1,
            _ => 1,
        };
        if depth < 0 {
            return false;
        }
    }
    !path.starts_with('/')
}

/// The tools that the tests compare, and the GNU package of each.
const COMPARED: [(&str, &str); 13] = [
    ("cat", "coreutils"),
    ("cp", "coreutils"),
    ("echo", "coreutils"),
    ("find", "findutils"),
    ("grep", "grep"),
    ("head", "coreutils"),
    ("ls", "coreutils"),
    ("mkdir", "coreutils"),
    ("mv", "coreutils"),
    ("rm", "coreutils"),
    ("sort", "coreutils"),
    ("tail", "coreutils"),
    ("wc", "coreutils"),
];

/// Returns the program to start for each tool, if this computer has all of them from GNU.
///
/// Ubuntu 26.04 has tools of another project under most of these names, which differ in rare
/// cases. It has those of GNU too, with `gnu` before the name.
fn gnu_tools() -> Option<&'static BTreeMap<&'static str, String>> {
    static TOOLS: OnceLock<Option<BTreeMap<&str, String>>> = OnceLock::new();
    let find = |(name, package): (&'static str, &str)| {
        let start = format!("{name} (GNU {package})");
        let is_gnu = |program: &String| {
            let version = Command::new(program).arg("--version").output();
            version.is_ok_and(|done| done.stdout.starts_with(start.as_bytes()))
        };
        let program = [name.to_owned(), format!("gnu{name}")]
            .into_iter()
            .find(is_gnu);
        if program.is_none() {
            eprintln!("not compared: this computer has no `{name}` of GNU");
        }
        Some((name, program?))
    };
    TOOLS
        .get_or_init(|| COMPARED.into_iter().map(find).collect())
        .as_ref()
}

/// Returns whether this computer has the tools that nearly everybody has on Linux.
pub fn has_gnu_tools() -> bool {
    gnu_tools().is_some()
}

/// Without the tools, all comparisons pass and say nothing. On GitHub, nobody would notice.
#[test]
fn github_has_the_tools() {
    // GitHub sets this for everything that it runs.
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        assert!(has_gnu_tools());
    }
}

fn compare(lines: &[&str]) {
    if !has_gnu_tools() {
        return;
    }
    for line in lines {
        let theirs = Folder::new();
        let ours = World::with(&FILES);
        ours.add("full/d");
        assert_eq!(theirs.tree(), ours.tree("/home"));
        let (result, out, has_message) = theirs.run(line);
        let ran = ours.run(line);
        assert_eq!(ran.result, result, "{line}: {ran:?}");
        assert_eq!(ran.out, out, "{line}");
        assert_eq!(!ran.errors.is_empty(), has_message, "{line}: {ran:?}");
        assert_eq!(ours.tree("/home"), theirs.tree(), "{line}");
    }
}

#[test]
fn paths_that_lead_out_of_the_folder_are_noticed() {
    for path in ["a", "", "-", "a/..", "a/../b/./..", "...", "-r"] {
        assert!(stays_inside(path), "{path}");
    }
    for path in ["/", "/a", "..", "../a", "a/../..", "./..", "a/../../b"] {
        assert!(!stays_inside(path), "{path}");
    }
}

#[test]
fn cp_does_what_it_does_on_linux() {
    compare(&[
        "cp",
        "cp a",
        "cp a new",
        "cp a b",
        "cp a a",
        "cp a ./a",
        "cp a d/../a",
        "cp a e",
        "cp a e/",
        "cp a e/.",
        "cp a e/..",
        "cp a d/sub/..",
        "cp a new/",
        "cp a b/",
        "cp a/ new",
        "cp a none/new",
        "cp a b/new",
        "cp a full",
        "cp a b full",
        "cp a b e",
        "cp a b e/new",
        "cp a b new",
        "cp a b a",
        "cp a b b/",
        "cp none new",
        "cp none a e",
        "cp a none b e",
        "cp '' new",
        "cp a ''",
        "cp '' a e",
        "cp d new",
        "cp d a e",
        "cp . new",
        "cp a a e",
        "cp a ./a e",
        "cp p/f q/f e",
        "cp d/x a d",
        "cp -r a new",
        "cp -r a new/",
        "cp -r d new",
        "cp -r d new/",
        "cp -r d/ new",
        "cp -r d/. new",
        "cp -r d e",
        "cp -r d/ e/",
        "cp -r d/. e",
        "cp -r d/sub/.. e",
        "cp -r d/sub/../ e",
        "cp -r d e/new/",
        "cp -r d none/new",
        "cp -r d a",
        "cp -r d a/",
        "cp -r d a/new",
        "cp -r d full",
        "cp -r full/. d",
        "cp -r full/. p",
        "cp -r d/. full",
        "cp -r p/s q",
        "cp -r p/. q",
        "cp -r p/s q/s e",
        "cp -r p/s p/s e",
        "cp -r d/sub d",
        "cp -r d/. d",
        "cp -r d d/sub/../../new",
        "cp -r d/sub/deep d",
        "cp -r d/sub/deep/. d",
        "cp -r none d e",
        "cp -rr d new",
        "cp a -r d e",
        "cp a d e -r",
        "cp -- a new",
        "cp a d e -- -r",
        "cp -- -r new",
        "cp a -",
        "cp -r",
        "cp -r d",
        "cp -9 a new",
        "cp -r9 d new",
    ]);
}

/// `cp` on Linux notices this only in the middle, and leaves a part of the copy behind. Ours
/// begins nothing.
#[test]
fn cp_refuses_what_it_refuses_on_linux_without_leaving_anything() {
    if !has_gnu_tools() {
        return;
    }
    for line in [
        "cp -r d d",
        "cp -r d d/",
        "cp -r d d/.",
        "cp -r d d/new",
        "cp -r d d/sub",
        "cp -r d d/sub/deep/new",
        "cp -r d/sub/.. d/sub",
        "cp -r . e",
        "cp -r . new",
        "cp -r d/.. e",
    ] {
        let ours = World::with(&FILES);
        let before = ours.tree("/home");
        let (result, out, has_message) = Folder::new().run(line);
        let ran = ours.run(line);
        assert_eq!((ran.result, &ran.out), (result, &out), "{line}");
        assert_eq!((result, has_message), (1, true), "{line}");
        assert!(
            ran.errors.contains("cannot be copied into itself"),
            "{line}: {ran:?}"
        );
        assert_eq!(ours.tree("/home"), before, "{line}");
    }
}

#[test]
fn mv_does_what_it_does_on_linux() {
    compare(&[
        "mv",
        "mv a",
        "mv a new",
        "mv a b",
        "mv a a",
        "mv a ./a",
        "mv a d/../a",
        "mv a e",
        "mv a e/",
        "mv a e/.",
        "mv a d/sub/..",
        "mv a new/",
        "mv a b/",
        "mv a/ new",
        "mv a none/new",
        "mv a b/new",
        "mv a full",
        "mv a b full",
        "mv a b e",
        "mv a b new",
        "mv a b b",
        "mv none new",
        "mv none a e",
        "mv '' new",
        "mv a ''",
        "mv a a e",
        "mv p/f q/f e",
        "mv p/s q/s e",
        "mv d/x a d",
        "mv d new",
        "mv d new/",
        "mv d/ new",
        "mv d e",
        "mv d e/new",
        "mv d a",
        "mv d a/",
        "mv d full",
        "mv p/s q",
        "mv e full/a",
        "mv full/a d/sub/..",
        "mv d d",
        "mv d d/new",
        "mv d d/sub",
        "mv d d/sub/deep/new",
        "mv d/sub d",
        "mv d/. e",
        "mv d/sub/.. e",
        "mv d/. new",
        "mv . e",
        "mv d a e",
        "mv -- a new",
        "mv -9 a new",
        "mv a -",
    ]);
}

#[test]
fn rm_does_what_it_does_on_linux() {
    compare(&[
        "rm",
        "rm -f",
        "rm -r",
        "rm -rf",
        "rm a",
        "rm a b",
        "rm a a",
        "rm none",
        "rm none a",
        "rm a none b",
        "rm ''",
        "rm d",
        "rm d a",
        "rm d/",
        "rm e",
        "rm .",
        "rm a/",
        "rm a/x",
        "rm none/x",
        "rm d/sub/../x",
        "rm -f a",
        "rm -f none",
        "rm -f none a",
        "rm -f ''",
        "rm -f d",
        "rm -f a/",
        "rm -f a/x",
        "rm -f none/x",
        "rm -r a",
        "rm -r a/",
        "rm -r d",
        "rm -r d/",
        "rm -r d a e",
        "rm -r d d",
        "rm -r d d/sub",
        "rm -r d/sub d",
        "rm -r none d",
        "rm -r d/. a",
        "rm -r d/./ a",
        "rm -r d/sub/.. a",
        "rm -r d/sub/../ a",
        "rm -r d/sub/../../e a",
        "rm -r . a",
        "rm -r ./ a",
        "rm -rf d/. a",
        "rm -rf none/x d",
        "rm -r -f none d",
        "rm -fr none d",
        "rm a -f none",
        "rm -- -f a",
        "rm -9 a",
        "rm -r9 d",
        "rm a -9",
    ]);
}

#[test]
fn mkdir_does_what_it_does_on_linux() {
    compare(&[
        "mkdir",
        "mkdir -p",
        "mkdir new",
        "mkdir new/",
        "mkdir new other",
        "mkdir new new",
        "mkdir a",
        "mkdir a/",
        "mkdir a/x",
        "mkdir d",
        "mkdir d/new",
        "mkdir none/x new",
        "mkdir ''",
        "mkdir .",
        "mkdir new/.",
        "mkdir -p new",
        "mkdir -p new/x/y",
        "mkdir -p new//x/",
        "mkdir -p new/.",
        "mkdir -p new/../other",
        "mkdir -p new/./x",
        "mkdir -p d",
        "mkdir -p d/",
        "mkdir -p d/sub/new",
        "mkdir -p .",
        "mkdir -p d/..",
        "mkdir -p a",
        "mkdir -p a/",
        "mkdir -p a/x new",
        "mkdir -p a/..",
        "mkdir -p a/../new",
        "mkdir -p ''",
        "mkdir new -p other/x",
        "mkdir -- -p",
        "mkdir -9 new",
        "mkdir -p9 new",
    ]);
}

#[test]
fn ls_does_what_it_does_on_linux() {
    compare(&[
        "ls",
        "ls -a",
        "ls -a -a",
        "ls -aa",
        "ls .",
        "ls d",
        "ls d/",
        "ls d/.",
        "ls d/..",
        "ls d/x",
        "ls d/x/",
        "ls e",
        "ls -a e",
        "ls -a d",
        "ls a",
        "ls -a a",
        "ls .h",
        "ls .h a d/x",
        "ls b a",
        "ls e d",
        "ls d d",
        "ls d e full b a",
        "ls -a d e .h",
        "ls none",
        "ls none a",
        "ls none d",
        "ls d none",
        "ls ''",
        "ls -- -a",
        "ls d -a",
        "ls -9 d",
        "ls -a9 d",
    ]);
}

#[test]
fn cat_does_what_it_does_on_linux() {
    compare(&[
        "cat a",
        "cat a b",
        "cat a a",
        "cat d",
        "cat d a",
        "cat none a",
        "cat a none b",
        "cat a/ b",
        "cat ''",
        "cat -- a",
        "cat -9 a",
        "cat < a",
        "cat - < a",
        "cat b - d/x < a",
        "cat - - < a",
        "cat a > b",
        "cat a >> b",
        "cat a b > new",
        "cat a >> a",
        "cat a b >> a",
        "cat b a >> a",
        "cat < a >> a",
        "cat a > a",
        "cat a b > a",
        "cat b a > a",
        "cat - a > a < b",
        "cat d/../a >> a",
    ]);
}

#[test]
fn echo_does_what_it_does_on_linux() {
    // Not with `-e`, which we do not have.
    compare(&[
        "echo",
        "echo a b",
        "echo -n a b",
        "echo -nn a",
        "echo -n -n a",
        "echo -n",
        "echo a -n",
        "echo -",
        "echo -- a",
        "echo -x a",
        "echo -nx a",
        "echo '' a",
        "echo a > new",
    ]);
}

/// `ls -C -T0 -w` prints for a terminal of this width, without colours and tabs.
#[test]
fn columns_are_those_of_linux() {
    if !has_gnu_tools() {
        return;
    }
    let names: Vec<_> = (0..37_usize)
        .map(|n| "name-of-file"[..n * 7 % 12 + 1].repeat(1 + n % 2) + &n.to_string())
        .collect();
    let (theirs, ours) = (Folder::new(), World::new());
    ours.add("e/");
    for name in &names {
        fs::write(theirs.0.join("e").join(name), "").unwrap();
        ours.write(&format!("e/{name}"), b"");
    }
    for width in [1, 20, 26, 40, 57, 80, 100, 101, 102, 103, 160, 400, 2_000] {
        let (result, out, _) = theirs.run(&format!("ls -C -T0 -w {width} e"));
        ours.set_columns(width);
        let ran = ours.run("ls e");
        assert_eq!((ran.result, ran.out), (result, out), "{width}");
    }
}
