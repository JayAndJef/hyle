//! Paths, before a server sees them.
//!
//! The file server knows nothing of `/dev`, so the layer looks for it first. This part only works
//! with the text. [`needs_links`] says when that is not enough.

use alloc::string::String;
use alloc::vec::Vec;

use protocol::files::MAX_PATH;

use crate::errno::Errno;

/// The longest name in bytes.
pub const MAX_NAME: usize = 252;

/// A file that the layer itself supplies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Own {
    /// The folder `/dev`.
    Folder,
    /// `/dev/null`.
    Null,
    /// `/dev/zero`.
    Zero,
    /// `/dev/random` and `/dev/urandom`.
    Random,
    /// `/dev/tty`.
    Terminal,
    /// `/dev/stdin` and its relatives: a descriptor of the program.
    Descriptor(u32),
}

/// Where a path leads, as far as its text says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// To something of the layer.
    Own(Own),
    /// To a name in `/dev` that does not exist.
    Nothing,
    /// To the file server, with this path.
    File(String),
}

/// Puts a path behind the folder at which it begins. A path from the top stays as it is.
#[must_use]
pub fn join(folder: &str, path: &str) -> String {
    let mut all = String::new();
    if !path.starts_with('/') {
        all.push_str(folder);
        if !folder.ends_with('/') {
            all.push('/');
        }
    }
    all.push_str(path);
    all
}

/// Returns the parts of a path, without `.` and with `..` carried out on the text.
fn parts(path: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts
}

/// Returns whether the text of a path alone cannot say if it leads to `/dev`: what is before `..`
/// can be a link.
#[must_use]
pub fn needs_links(folder: Option<&str>, path: &str) -> bool {
    let has = |name| {
        let names = folder.unwrap_or_default().split('/').chain(path.split('/'));
        names.into_iter().any(|one| one == name)
    };
    has("..") && has("dev")
}

/// Checks the text of a path from a program.
///
/// # Errors
/// - `ENOENT` for an empty path, or one that is not UTF-8, because no such name exists.
/// - `ENAMETOOLONG` if it or one of its names is too long.
pub fn check(path: &[u8]) -> Result<&str, Errno> {
    if path.is_empty() {
        return Err(Errno::ENOENT);
    }
    let mut names = path.split(|byte| *byte == b'/');
    if path.len() > MAX_PATH || names.any(|name| name.len() > MAX_NAME) {
        return Err(Errno::ENAMETOOLONG);
    }
    str::from_utf8(path).map_err(|_| Errno::ENOENT)
}

/// Finds out where a path leads. `folder` is where it begins, from the top. `None` means the
/// current folder, which is never in `/dev`, and which the file server knows.
///
/// # Errors
/// - Those of [`check`].
/// - `ENOTDIR` if it leads through a file of the layer.
/// - `ENOSYS` for what the library would use as shared memory, or as the end of another terminal.
pub fn find(folder: Option<&str>, path: &[u8]) -> Result<Target, Errno> {
    let path = check(path)?;
    let whole = match folder {
        Some(folder) => join(folder, path),
        None => String::from(path),
    };
    if whole.starts_with('/')
        && let ["dev", rest @ ..] = parts(&whole).as_slice()
    {
        return match rest {
            ["shm", _, ..] | ["ptmx"] => Err(Errno::ENOSYS),
            [first, _, ..] if own(&[first]).is_some() => Err(Errno::ENOTDIR),
            _ => Ok(own(rest).map_or(Target::Nothing, Target::Own)),
        };
    }
    if whole.len() > MAX_PATH {
        return Err(Errno::ENAMETOOLONG);
    }
    // The file server allows no `:`, so nothing has such a name.
    if whole.contains(':') {
        return Err(Errno::ENOENT);
    }
    Ok(Target::File(whole))
}

/// Returns what is behind these names in `/dev`.
fn own(names: &[&str]) -> Option<Own> {
    Some(match names {
        [] => Own::Folder,
        ["null"] => Own::Null,
        ["zero"] => Own::Zero,
        ["random" | "urandom"] => Own::Random,
        ["tty"] => Own::Terminal,
        ["stdin"] => Own::Descriptor(0),
        ["stdout"] => Own::Descriptor(1),
        ["stderr"] => Own::Descriptor(2),
        ["fd", number] => Own::Descriptor(decimal(number)?),
        _ => return None,
    })
}

/// Reads a number as `/dev/fd` has them: without a sign, and without a 0 in front.
fn decimal(text: &str) -> Option<u32> {
    let is_right =
        text.bytes().all(|byte| byte.is_ascii_digit()) && (text == "0" || !text.starts_with('0'));
    if is_right { text.parse().ok() } else { None }
}

/// Returns the descriptor that `/proc/self/fd/N` names. The library asks for the name of a
/// terminal in this way.
#[must_use]
pub fn descriptor_link(path: &[u8]) -> Option<u32> {
    let number = path.strip_prefix(b"/proc/self/fd/")?;
    decimal(str::from_utf8(number).ok()?)
}

/// Checks a path at which something new is made.
///
/// # Errors
/// `EILSEQ` if the last name has bytes that no name can have.
pub fn check_new_name(path: &[u8]) -> Result<(), Errno> {
    if str::from_utf8(path).is_err() || path.contains(&b':') {
        return Err(Errno::EILSEQ);
    }
    Ok(())
}

/// Returns whether a path from the top leads into `/bin` or `/usr`, which nobody can change.
#[must_use]
pub fn is_fixed(path: &str) -> bool {
    matches!(parts(path).as_slice(), ["bin" | "usr", ..])
}
