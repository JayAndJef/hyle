//! What Tab does with the word before the cursor.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use protocol::files::MAX_PATH;
use protocol::terminal;

use crate::language::{Piece, WordAtEnd, quote, word_at_end};
use crate::names::{ALLOW, BUILT_IN, belongs_to_bash};
use crate::replace::{Folders, Item};
use crate::{FOLDERS, HOME};

/// What can stand in the place of a word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// The byte of the line at which the word starts.
    pub start: usize,
    /// What to write from there up to the cursor. `None` if nobody knows more than is there.
    pub text: Option<String>,
    /// All names that fit, in the order of their bytes.
    pub names: Vec<String>,
}

/// Looks for names that begin like the word at the end of `line`, which is the line up to the
/// cursor. Returns `None` if there is no such name.
///
/// The first word of a command is the name of a command, unless it has a `/`. All others are
/// paths. If only one name fits, a space follows it, or a `/` after a folder. Names that start
/// with a `.` are left out if the word does not start so, and so are those with control
/// characters.
#[must_use]
pub fn complete(line: &str, folders: &impl Folders) -> Option<Completion> {
    let WordAtEnd {
        start,
        is_command,
        word,
    } = word_at_end(line)?;
    let (is_home, text) = match word.pieces.as_slice() {
        [] => (false, ""),
        [Piece::Text(text)] => (false, text.as_str()),
        [Piece::Home, Piece::Text(text)] => (true, text.as_str()),
        // Nobody knows yet what the others will become.
        _ => return None,
    };
    let (path, beginning) = match text.rfind('/') {
        Some(slash) => text.split_at_checked(slash.saturating_add(1))?,
        None => ("", text),
    };
    let items = if is_command && !is_home && path.is_empty() {
        commands(folders)
    } else {
        let folder = match (is_home, path) {
            (true, _) => format!("{HOME}{path}"),
            (false, "") => ".".into(),
            (false, _) => path.into(),
        };
        if folder.len() > MAX_PATH {
            return None;
        }
        folders.list(&folder)?
    };

    let is_offered = |item: &Item| {
        item.name.starts_with(beginning)
            && (beginning.starts_with('.') || !item.name.starts_with('.'))
            && !item.name.contains(char::is_control)
    };
    let mut items: Vec<Item> = items.into_iter().filter(is_offered).collect();
    items.sort_unstable_by(|one, other| one.name.cmp(&other.name));
    items.dedup_by(|one, other| one.name == other.name);

    let (first, others) = items.split_first()?;
    let mut shared = first.name.as_str();
    for other in others {
        shared = common_start(shared, &other.name);
    }
    let end = match (others.is_empty(), first.is_folder) {
        (false, _) => "",
        (true, true) => "/",
        (true, false) => " ",
    };
    let is_longer = shared.len() > beginning.len() || !end.is_empty();
    let text = is_longer.then(|| {
        let home = if is_home { "~" } else { "" };
        format!("{home}{}{}{end}", quote(path), quote(shared))
    });
    Some(Completion {
        start,
        text,
        names: items.into_iter().map(|item| item.name).collect(),
    })
}

/// Returns all commands that can be called without a `/`.
fn commands(folders: &impl Folders) -> Vec<Item> {
    let listed = FOLDERS.into_iter().filter_map(|path| folders.list(path));
    let mut items: Vec<Item> = listed.flatten().collect();
    items.retain(|item| !item.is_folder && !belongs_to_bash(&item.name));
    let built_in = BUILT_IN.into_iter().chain([ALLOW]);
    items.extend(built_in.map(|name| Item {
        name: name.into(),
        is_folder: false,
    }));
    items
}

/// Returns with what both names begin.
fn common_start<'a>(one: &'a str, other: &str) -> &'a str {
    let pairs = one.char_indices().zip(other.chars());
    let end = pairs
        .take_while(|((_, one), other)| one == other)
        .last()
        .map_or(0, |((place, last), _)| {
            place.saturating_add(last.len_utf8())
        });
    one.get(..end).unwrap_or_default()
}

/// Returns the names in columns, as a list for a terminal with `width` columns.
#[must_use]
pub fn in_columns(names: &[String], width: usize) -> String {
    let width_of = |name: &String| name.chars().map(terminal::width).sum::<usize>();
    let longest = names.iter().map(width_of).max();
    let column = longest.unwrap_or(0).saturating_add(2);
    // The last column of a row needs no spaces behind it.
    let columns = width.saturating_add(2).checked_div(column).unwrap_or(1);
    let columns = columns.max(1);
    let mut list = String::new();
    for row in names.chunks(columns) {
        let mut missing = 0;
        for name in row {
            list.extend(core::iter::repeat_n(' ', missing));
            list.push_str(name);
            missing = column.saturating_sub(width_of(name));
        }
        list.push('\n');
    }
    list
}
