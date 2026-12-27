//! Replaces `~`, `$?` and `*` in the words of a command, right before it runs.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use protocol::files::{EntryKind, Thing};
use protocol::start_page::{HEADER_SIZE, MAX_SIZE};
use runtime::files::Files;
use runtime::root::RootCalls;

use crate::HOME;
use crate::language::{Piece, Word};

/// The most bytes that the words of a command can have, each with the 4 bytes for its length.
const MAX_WORDS: usize = MAX_SIZE.saturating_sub(HEADER_SIZE);

/// Something in a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Its name.
    pub name: String,
    /// Whether it is a folder, or a link to one.
    pub is_folder: bool,
}

/// Where the names for a `*` come from.
pub trait Folders {
    /// Returns what is in a folder, in any order. Returns `None` if the path leads to no folder.
    fn list(&self, path: &str) -> Option<Vec<Item>>;

    /// Returns whether the path leads to something. With a `/` at the end, it must be a folder.
    fn exists(&self, path: &str) -> bool;
}

/// For a `*`, an error is the same as a folder that does not exist, as in bash.
impl<C: RootCalls> Folders for Files<'_, C> {
    fn list(&self, path: &str) -> Option<Vec<Item>> {
        let members = self.entries(path).ok()?;
        let item = |member: runtime::files::Member| Item {
            is_folder: match member.thing {
                Thing::Folder => true,
                Thing::File => false,
                Thing::Link => {
                    let target = self.look_up(&format!("{path}/{}", member.name));
                    target.is_ok_and(|found| found.kind == EntryKind::Folder)
                }
            },
            name: member.name,
        };
        Some(members.into_iter().map(item).collect())
    }

    fn exists(&self, path: &str) -> bool {
        // A link to nothing counts too, but it is no folder.
        self.look_at(path, path.ends_with('/')).is_ok()
    }
}

/// The command does not fit into a start page any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong;

/// Counts how much room the words of a command still have.
struct Room(usize);

impl Room {
    /// Takes the room for one word.
    fn take(&mut self, word: &str) -> Result<(), TooLong> {
        let size = word.len().saturating_add(4);
        self.0 = self.0.checked_sub(size).ok_or(TooLong)?;
        Ok(())
    }
}

/// Returns the words of a command as the command gets them. One with a `*` becomes all the names
/// that fit. If none fits, it stays as it is.
///
/// # Errors
/// [`TooLong`] if they do not fit into a start page.
pub fn replace(
    words: &[Word],
    last_result: u8,
    folders: &impl Folders,
) -> Result<Vec<String>, TooLong> {
    let mut room = Room(MAX_WORDS);
    let mut replaced = Vec::new();
    for word in words {
        let mut found = if word.has_star() {
            find(&symbols(word, last_result), folders, &mut room)?
        } else {
            Vec::new()
        };
        if found.is_empty() {
            let text = replace_name(word, last_result);
            room.take(&text)?;
            found.push(text);
        }
        replaced.append(&mut found);
    }
    Ok(replaced)
}

/// Returns a word in which a `*` stays as it is, such as the name of a redirection.
#[must_use]
pub fn replace_name(word: &Word, last_result: u8) -> String {
    symbols(word, last_result)
        .iter()
        .map(|symbol| symbol.character())
        .collect()
}

/// A character of a pattern.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Symbol {
    /// The character itself.
    Exactly(char),
    /// Any row of characters.
    Star,
}

impl Symbol {
    /// Returns how it is written.
    const fn character(self) -> char {
        match self {
            Self::Exactly(character) => character,
            Self::Star => '*',
        }
    }

    /// Returns whether it separates two names.
    fn is_slash(&self) -> bool {
        *self == Self::Exactly('/')
    }
}

/// Replaces everything but `*`.
fn symbols(word: &Word, last_result: u8) -> Vec<Symbol> {
    let mut symbols = Vec::new();
    for piece in &word.pieces {
        match piece {
            Piece::Text(text) => symbols.extend(text.chars().map(Symbol::Exactly)),
            Piece::Star => symbols.push(Symbol::Star),
            Piece::LastResult => {
                symbols.extend(last_result.to_string().chars().map(Symbol::Exactly));
            }
            Piece::Home => symbols.extend(HOME.chars().map(Symbol::Exactly)),
        }
    }
    symbols
}

/// Returns all paths that fit a pattern, in the order of their bytes.
///
/// As in bash, each `/` before the first name with a `*` stays, and a row of them after it
/// becomes one.
fn find(
    pattern: &[Symbol],
    folders: &impl Folders,
    room: &mut Room,
) -> Result<Vec<String>, TooLong> {
    let star = pattern.iter().position(|symbol| *symbol == Symbol::Star);
    let (before, _) = pattern.split_at(star.unwrap_or(pattern.len()));
    // Where the name with the first `*` starts.
    let start = before.iter().rposition(Symbol::is_slash);
    let start = start.map_or(0, |slash| slash.saturating_add(1));
    let (path, rest) = pattern.split_at(start);
    let path: String = path.iter().map(|symbol| symbol.character()).collect();
    let names: Vec<&[Symbol]> = rest
        .split(Symbol::is_slash)
        .filter(|name| !name.is_empty())
        .collect();
    let only_folders = rest.last().is_some_and(Symbol::is_slash);

    let mut found = Vec::new();
    // Paths whose first names fit, and the names that are still to be looked at. This is no
    // recursion, because the stack of a program is small.
    let mut open = vec![(path, names.as_slice())];
    while let Some((path, names)) = open.pop() {
        let Some((name, rest)) = names.split_first() else {
            room.take(&path)?;
            found.push(path);
            continue;
        };
        let end = if rest.is_empty() && !only_folders {
            ""
        } else {
            "/"
        };
        if name.contains(&Symbol::Star) {
            let folder = if path.is_empty() { "." } else { path.as_str() };
            for item in folders.list(folder).unwrap_or_default() {
                if fits(name, &item.name) && (end.is_empty() || item.is_folder) {
                    open.push((format!("{path}{}{end}", item.name), rest));
                }
            }
        } else {
            let mut path = path;
            path.extend(name.iter().map(|symbol| symbol.character()));
            path.push_str(end);
            // Names before a `*` are checked by the list that follows.
            if !rest.is_empty() || folders.exists(&path) {
                open.push((path, rest));
            }
        }
    }
    found.sort_unstable();
    Ok(found)
}

/// Returns whether a name fits a pattern without `/`. One that starts with `.` fits only if the
/// pattern does too.
fn fits(pattern: &[Symbol], name: &str) -> bool {
    if name.starts_with('.') && pattern.first() != Some(&Symbol::Exactly('.')) {
        return false;
    }
    let mut pattern = pattern;
    let mut name = name.chars();
    // After the last `*` so far: the pattern behind it, and the name from where that is tried.
    let mut retry: Option<(&[Symbol], core::str::Chars<'_>)> = None;
    loop {
        let next = name.clone().next();
        match (pattern.split_first(), next) {
            (Some((Symbol::Star, rest)), _) => {
                pattern = rest;
                retry = Some((rest, name.clone()));
            }
            (Some((Symbol::Exactly(wanted), rest)), Some(character)) if *wanted == character => {
                pattern = rest;
                name.next();
            }
            (None, None) => return true,
            _ => {
                // The last `*` takes one character more.
                let Some((after, from)) = &mut retry else {
                    return false;
                };
                if from.next().is_none() {
                    return false;
                }
                pattern = after;
                name = from.clone();
            }
        }
    }
}
