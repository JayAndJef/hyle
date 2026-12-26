//! `mv`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroU64;

use protocol::files::{EntryKind, IS_A_FOLDER, NOT_A_FOLDER, NOT_EMPTY, OTHER_PLACE, check_path};
use protocol::{Argument, Error, Failure};
use runtime::command::Command;
use runtime::files::Found;
use runtime::root::RootCalls;

use crate::copy::Target;
use crate::path::{has_no_name, last_part};
use crate::tool::{Tool, reason};
use crate::tree::Tree;

/// Gives files and folders another place.
pub fn mv<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("mv", command);
    let Some(arguments) = tool.read(words, "") else {
        return tool.result(false);
    };
    let tree = match tool.files() {
        Ok(files) => Tree::new(files),
        Err(failure) => {
            tool.report("files", failure);
            return tool.result(false);
        }
    };
    let Some((sources, target)) = Target::find(&tool, &tree, &arguments.values) else {
        return tool.result(false);
    };
    let mut moved = Vec::new();
    let mut is_done = true;
    for source in sources {
        match rename(&tree, source, &target.place_for(source), &moved) {
            Ok(number) => moved.extend(number),
            Err(text) => {
                tool.complain(&text);
                is_done = false;
            }
        }
    }
    tool.result(is_done)
}

/// Gives one file or folder the path `target`, and returns the number that it has there. `moved`
/// has the numbers of those before it. An error is a message.
///
/// In `/usb`, a file gets another number together with its path, and `a` and `A` are the same.
fn rename<C: RootCalls>(
    tree: &Tree<'_, C>,
    source: &str,
    target: &str,
    moved: &[NonZeroU64],
) -> Result<Option<NonZeroU64>, String> {
    let found = tree.look_up(source);
    let found = found.map_err(|failure| format!("{source}: {}", reason(failure)))?;
    if has_no_name(source) {
        // The server would do it. But then a folder in which somebody works is gone.
        return Err(format!("{source}: only a folder with a name can be moved"));
    }
    match tree.look_up(target) {
        Ok(there) if there.number == found.number && !differ_in_case(source, target) => {
            return Err(format!("{source}: is the same as {target}"));
        }
        // Nobody wants to lose one of two files that have the same name.
        Ok(there) if there.kind == EntryKind::File && moved.contains(&there.number) => {
            return Err(format!(
                "{source}: would replace {target}, which was moved there just now"
            ));
        }
        // Whatever else is wrong with the target shows in the next step.
        _ => {}
    }
    tree.rename(source, target).map_err(|failure| {
        let why = explain(failure, &found, target);
        format!("{source}: cannot become {target}: {why}")
    })?;
    // Without an answer, only the check for the next ones is missing.
    Ok(tree.look_up(target).ok().map(|found| found.number))
}

/// Returns whether the last names of two paths are the same apart from upper and lower case. Then
/// `mv` can change the case of a file in `/usb`. Everywhere else, these are two files.
fn differ_in_case(source: &str, target: &str) -> bool {
    let (source, target) = (last_part(source), last_part(target));
    let in_upper_case =
        |name: &str| -> String { name.chars().flat_map(char::to_uppercase).collect() };
    source != target && source.map(in_upper_case) == target.map(in_upper_case)
}

/// Says in words why the server has refused to rename something.
fn explain(failure: Failure, found: &Found, target: &str) -> &'static str {
    let is_folder = found.kind == EntryKind::Folder;
    match failure {
        Failure::Error(Error::InvalidArgument(Argument::Word2))
            if is_folder && check_path(target.as_bytes()).is_some() =>
        {
            "a folder cannot lie in itself"
        }
        Failure::Error(IS_A_FOLDER) => "a folder has this name, and no file can replace it",
        Failure::Error(NOT_A_FOLDER) if is_folder => {
            "a file has this name, and no folder can replace it"
        }
        Failure::Error(NOT_EMPTY) => "the folder there is not empty",
        Failure::Error(OTHER_PLACE) if is_folder => {
            "that is another place, so the folder must be copied with cp -r"
        }
        Failure::Error(OTHER_PLACE) => "that is another place, so the file must be copied with cp",
        failure => reason(failure),
    }
}
