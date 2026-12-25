//! `find`.

use alloc::vec::Vec;

use protocol::files::EntryKind;
use runtime::command::Command;
use runtime::root::RootCalls;

use crate::output::{Output, Stop};
use crate::path::last_part;
use crate::tool::Tool;
use crate::tree::Tree;
use crate::walk::Walk;

/// Lists folders with everything below them.
pub fn find<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("find", command);
    let Some((mut paths, tests)) = read(&tool, words) else {
        return tool.result(false);
    };
    if paths.is_empty() {
        paths.push(".");
    }
    let tree = match tool.files() {
        Ok(files) => Tree::new(files),
        Err(failure) => {
            tool.report("files", failure);
            return tool.result(false);
        }
    };
    let mut finder = Finder {
        out: Output::new(&tool),
        tree: &tree,
        tests,
        is_done: true,
    };
    for path in paths {
        if finder.find(path).is_err() {
            return tool.result(false);
        }
    }
    finder.out.end(finder.is_done)
}

/// What is shown.
#[derive(Clone, Copy, Debug)]
enum Test<'w> {
    /// Only what has a name like this.
    Name(&'w str),
    /// Only files, or only folders.
    Kind(EntryKind),
}

/// Reads the paths, and then the options. Returns `None` after a message.
fn read<'w, C: RootCalls>(
    tool: &Tool<'_, C>,
    words: impl Iterator<Item = &'w str>,
) -> Option<(Vec<&'w str>, Vec<Test<'w>>)> {
    let (mut paths, mut tests) = (Vec::new(), Vec::new());
    let mut words = words.skip(1);
    while let Some(word) = words.next() {
        let is_option = word.len() > 1 && word.starts_with('-');
        // On Linux, these join options, so nobody means a file with this name.
        if matches!(word, "!" | "(" | ")" | ",")
            || (is_option && !matches!(word, "-name" | "-type"))
        {
            tool.say(word, "there is no such option");
            return None;
        }
        if !is_option {
            if !tests.is_empty() {
                tool.say(word, "a path must stand before all options");
                return None;
            }
            paths.push(word);
            continue;
        }
        let Some(value) = words.next() else {
            tool.say(word, "a value is missing");
            return None;
        };
        let test = match (word, value) {
            ("-type", "f") => Test::Kind(EntryKind::File),
            ("-type", "d") => Test::Kind(EntryKind::Folder),
            ("-type", _) => {
                tool.say(word, "the value must be f or d");
                return None;
            }
            (_, pattern) if pattern.contains(['[', '\\']) => {
                tool.say(
                    word,
                    "only * and ? have a meaning here, and [ and \\ are refused",
                );
                return None;
            }
            (_, pattern) => Test::Name(pattern),
        };
        tests.push(test);
    }
    Some((paths, tests))
}

/// What `find` needs for each path.
struct Finder<'t, 'a, 'w, C> {
    /// Where the paths go.
    out: Output<'t, 'a, C>,
    /// The files.
    tree: &'t Tree<'a, C>,
    /// What must fit.
    tests: Vec<Test<'w>>,
    /// Whether everything has worked so far.
    is_done: bool,
}

impl<C: RootCalls> Finder<'_, '_, '_, C> {
    /// Shows what a path leads to, and everything below it. Fails only if nothing more can be
    /// printed.
    fn find(&mut self, path: &str) -> Result<(), Stop> {
        let kind = match self.tree.look_up(path) {
            Ok(found) => found.kind,
            Err(failure) => return self.report(path, failure),
        };
        self.show(path, kind)?;
        if kind == EntryKind::File {
            return Ok(());
        }
        let mut walk = Walk::new(self.tree, path);
        loop {
            // Before the next folder is listed, which can take a while.
            if walk.is_at_folder() {
                self.out.send()?;
            }
            match walk.next() {
                Some(Ok(kind)) => self.show(walk.path(), kind)?,
                Some(Err(failure)) => self.report(walk.path(), failure)?,
                None => return Ok(()),
            }
        }
    }

    /// Prints a path if all tests fit.
    fn show(&mut self, path: &str, kind: EntryKind) -> Result<(), Stop> {
        // Only the top has no name.
        let name = last_part(path).unwrap_or("/");
        let fits = self.tests.iter().all(|test| match test {
            Test::Name(pattern) => is_like(name, pattern),
            Test::Kind(wanted) => *wanted == kind,
        });
        if fits {
            let path = self.out.path(path);
            self.out.add(path.as_bytes())?;
            self.out.add(b"\n")?;
        }
        Ok(())
    }

    /// Prints a message about a path.
    fn report(&mut self, path: &str, failure: protocol::Failure) -> Result<(), Stop> {
        self.is_done = false;
        match self.out.report(path, failure) {
            Stop::Failed => Ok(()),
            stop => Err(stop),
        }
    }
}

/// Returns whether a name is like a pattern, in which `*` stands for any characters and `?` for
/// one.
///
/// If something does not fit, only the last `*` can take one character more. So this takes at
/// most as many steps as the product of both lengths.
fn is_like(name: &str, pattern: &str) -> bool {
    let (mut name, mut pattern) = (name.chars(), pattern.chars());
    // What follows the last `*`, and the name from where it stands for one character more.
    let mut again = None;
    loop {
        let before = (name.clone(), pattern.clone());
        match (name.next(), pattern.next()) {
            (None, None) => return true,
            (_, Some('*')) => {
                name = before.0;
                again = Some((name.clone(), pattern.clone()));
                continue;
            }
            (Some(_), Some('?')) => continue,
            (Some(left), Some(right)) if left == right => continue,
            // The name is at its end, and a longer `*` would not help.
            (None, _) => return false,
            _ => {}
        }
        let Some((mut rest, behind)) = again else {
            return false;
        };
        if rest.next().is_none() {
            return false;
        }
        (name, pattern) = (rest.clone(), behind.clone());
        again = Some((rest, behind));
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use super::*;

    /// Does the same without any thought about time.
    fn is_like_slowly(name: &[char], pattern: &[char]) -> bool {
        match (name, pattern) {
            (_, []) => name.is_empty(),
            (_, ['*', behind @ ..]) => {
                (0..=name.len()).any(|taken| is_like_slowly(&name[taken..], behind))
            }
            ([first, rest @ ..], [wanted, behind @ ..]) => {
                (*wanted == '?' || first == wanted) && is_like_slowly(rest, behind)
            }
            ([], _) => false,
        }
    }

    /// Returns all texts of up to this length from these characters.
    fn all_texts(characters: &[char], length: usize) -> Vec<String> {
        let mut texts = Vec::from([String::new()]);
        let mut start = 0;
        for _ in 0..length {
            let end = texts.len();
            for index in start..end {
                for character in characters {
                    let mut text = texts[index].clone();
                    text.push(*character);
                    texts.push(text);
                }
            }
            start = end;
        }
        texts
    }

    #[test]
    fn all_short_patterns_are_right() {
        for pattern in all_texts(&['a', 'ü', '*', '?'], 5) {
            let wanted: Vec<char> = pattern.chars().collect();
            for name in all_texts(&['a', 'ü'], 5) {
                let letters: Vec<char> = name.chars().collect();
                let expected = is_like_slowly(&letters, &wanted);
                assert_eq!(is_like(&name, &pattern), expected, "{name} {pattern}");
            }
        }
    }

    #[test]
    fn a_pattern_with_many_stars_takes_no_time() {
        let (name, pattern) = ("a".repeat(252), "*a".repeat(500));
        assert!(!is_like(&name, &pattern));
        assert!(!is_like(&name, &("*a".repeat(200) + "b")));
        assert!(is_like(&name, &"*a".repeat(252)));
    }
}
