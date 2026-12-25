//! Replacing `~`, `$?` and `*`, with folders on paper.

use std::collections::BTreeSet;

use shell::language::parse;
use shell::replace::{Folders, Item, TooLong, replace, replace_name};

/// All paths, written from the top. Those with a `/` at the end are folders.
pub struct Paths(pub BTreeSet<String>);

impl Paths {
    pub fn new(paths: &[&str]) -> Self {
        Self(paths.iter().map(|path| (*path).into()).collect())
    }

    /// Returns a path from the top without `.`, `..` and empty names, with `/` at the end. The
    /// current folder is `/home`.
    fn full(&self, path: &str) -> Option<String> {
        let whole = match path.strip_prefix('/') {
            Some(path) => path.to_owned(),
            None => format!("home/{path}"),
        };
        let mut names: Vec<&str> = Vec::new();
        for name in whole.split('/') {
            let here: String = names.iter().map(|name| format!("{name}/")).collect();
            if !here.is_empty() && !self.0.contains(&here) {
                return None;
            }
            match name {
                "" | "." => {}
                ".." => drop(names.pop()),
                name => names.push(name),
            }
        }
        Some(names.iter().map(|name| format!("{name}/")).collect())
    }
}

impl Folders for Paths {
    fn list(&self, path: &str) -> Option<Vec<Item>> {
        let full = self.full(path)?;
        if !full.is_empty() && !self.0.contains(&full) {
            return None;
        }
        let names = self.0.iter().filter_map(|path| path.strip_prefix(&full));
        let item = |name: &str| {
            let (name, is_folder) = match name.strip_suffix('/') {
                Some(name) => (name, true),
                None => (name, false),
            };
            (!name.is_empty() && !name.contains('/')).then(|| Item {
                name: name.into(),
                is_folder,
            })
        };
        // The order must not matter.
        Some(names.filter_map(item).rev().collect())
    }

    fn exists(&self, path: &str) -> bool {
        self.full(path).is_some_and(|full| {
            let is_file = self.0.contains(full.trim_end_matches('/')) && !path.ends_with('/');
            full.is_empty() || self.0.contains(&full) || is_file
        })
    }
}

fn paths() -> Paths {
    Paths::new(&[
        "bin/",
        "bin/ls",
        "home/",
        "home/a.txt",
        "home/b c.txt",
        "home/.hidden",
        "home/a/",
        "home/a/x",
        "home/a/deep/",
        "home/a/deep/x",
        "home/a-b/",
        "home/a-b/x",
        "home/*",
    ])
}

/// Replaces everything in the only command of a line, after a command with the result 42.
fn replaced(line: &str) -> Vec<String> {
    let pipelines = parse(line).unwrap();
    replace(&pipelines[0].commands[0].words, 42, &paths()).unwrap()
}

#[test]
fn the_rules_on_the_page() {
    assert_eq!(replaced("$? a$?b \"$?\" '$?'"), ["42", "a42b", "42", "$?"]);
    assert_eq!(
        replaced("~ ~/a ~/'b c' a~ '~'"),
        ["/home", "/home/a", "/home/b c", "a~", "~"]
    );
    assert_eq!(replaced("*.txt"), ["a.txt", "b c.txt"]);
    // Names with a `.` at the start only if the pattern has it.
    assert_eq!(replaced("*"), ["*", "a", "a-b", "a.txt", "b c.txt"]);
    assert_eq!(replaced(".*"), [".hidden"]);
    assert_eq!(replaced("*hidden"), ["*hidden"]);
    // It never stands for `/`, and by the bytes `-` comes before `/`.
    assert_eq!(replaced("*x"), ["*x"]);
    assert_eq!(replaced("*/x"), ["a-b/x", "a/x"]);
    assert_eq!(replaced("*/*/x"), ["a/deep/x"]);
    // With a `/` at the end, only folders.
    assert_eq!(replaced("a*/"), ["a-b/", "a/"]);
    assert_eq!(replaced("*.txt/"), ["*.txt/"]);
    assert_eq!(replaced("*/x/"), ["*/x/"]);
    assert_eq!(replaced("/*"), ["/bin", "/home"]);
    assert_eq!(replaced("~/a*t"), ["/home/a.txt"]);
    assert_eq!(replaced("a.txt/* none/*"), ["a.txt/*", "none/*"]);
    // If none fits, the quotes are gone all the same.
    assert_eq!(replaced("'n o'*\\*"), ["n o**"]);
    assert_eq!(replaced("'*' \\*"), ["*", "*"]);
    assert_eq!(replaced("\"b \"*"), ["b c.txt"]);
    // Several `*`, which have to try more than once.
    assert_eq!(replaced("b*c*t"), ["b c.txt"]);
    assert_eq!(replaced("***t"), ["a.txt", "b c.txt"]);
    assert_eq!(replaced("*t*t*t*"), ["*t*t*t*"]);
}

#[test]
fn a_star_in_the_name_of_a_file_stays() {
    let pipelines = parse("a > '*'$?").unwrap();
    assert_eq!(
        replace_name(&pipelines[0].commands[0].redirections[0].name, 0),
        "*0"
    );
}

#[test]
fn too_many_names_are_refused() {
    let mut paths = Paths(BTreeSet::from(["home/".into()]));
    // 1,000 names with 204 bytes each fit once, but not twice.
    for number in 0..1_000 {
        paths.0.insert(format!("home/{number:0200}"));
    }
    let words = |line| replace(&parse(line).unwrap()[0].commands[0].words, 0, &paths);
    assert_eq!(words("*").unwrap().len(), 1_000);
    assert_eq!(words("* *"), Err(TooLong));
}

#[test]
fn a_pattern_with_many_stars_takes_no_time() {
    let name = "a".repeat(200);
    let paths = Paths(BTreeSet::from(["home/".into(), format!("home/{name}")]));
    let pattern = "*a".repeat(100) + "b";
    let words = replace(&parse(&pattern).unwrap()[0].commands[0].words, 0, &paths);
    assert_eq!(words, Ok(vec![pattern]));
}
