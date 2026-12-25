//! `mkdir`.

use protocol::files::{EntryKind, NOT_A_FOLDER};
use protocol::{Error, Failure};
use runtime::command::Command;
use runtime::root::RootCalls;

use crate::path::has_no_name;
use crate::tool::Tool;
use crate::tree::Tree;

/// Makes folders.
pub fn mkdir<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("mkdir", command);
    let Some(arguments) = tool.read(words, "p") else {
        return tool.result(false);
    };
    if arguments.values.is_empty() {
        tool.complain("it needs a path");
        return tool.result(false);
    }
    let tree = match tool.files() {
        Ok(files) => Tree::new(files),
        Err(failure) => {
            tool.report("files", failure);
            return tool.result(false);
        }
    };
    let mut is_done = true;
    for path in &arguments.values {
        let made = if arguments.has('p') {
            make_all(&tree, path)
        } else {
            tree.make_folder(path).map_err(|failure| (*path, failure))
        };
        if let Err((path, failure)) = made {
            tool.report(path, failure);
            is_done = false;
        }
    }
    tool.result(is_done)
}

/// Makes a folder and all on the way to it. Those that exist are no error. An error comes with
/// the path of the folder that could not be made.
fn make_all<'p, C: RootCalls>(tree: &Tree<'_, C>, path: &'p str) -> Result<(), (&'p str, Failure)> {
    let ends = path.match_indices('/').map(|(end, _)| end);
    for end in ends.chain([path.len()]) {
        let part = path.get(..end).unwrap_or(path);
        // Nobody can make `.` or `..`, and a part that ends with `/` was there before.
        if part.ends_with('/') || has_no_name(part) {
            continue;
        }
        match tree.make_folder(part) {
            Err(Failure::Error(Error::AlreadyExists)) => match tree.look_up(part) {
                Ok(found) if found.kind == EntryKind::Folder => {}
                Ok(_) if end == path.trim_end_matches('/').len() => {
                    return Err((part, Error::AlreadyExists.into()));
                }
                Ok(_) => return Err((part, NOT_A_FOLDER.into())),
                Err(failure) => return Err((part, failure)),
            },
            made => made.map_err(|failure| (part, failure))?,
        }
    }
    if has_no_name(path) {
        // Such as `a/..`, which exists if everything before it does.
        tree.look_up(path).map_err(|failure| (path, failure))?;
    }
    Ok(())
}
