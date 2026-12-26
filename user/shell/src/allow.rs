//! The word `allow`, which gives one program permissions for the network.
//!
//! **Only what stands in the line counts.** `allow` and its permissions are read before anything
//! in the line is replaced. So no file with a clever name can give a program more through a `*`.

use alloc::vec::Vec;

use crate::language::{Refusal, Word};
use crate::names::{ALLOW, is_program};

/// What a line lets a program do with the network.
///
/// # Examples
/// ```
/// use shell::language::parse;
///
/// let pipelines = parse("allow listen ./a b | cat").unwrap();
/// let [a, cat] = pipelines[0].commands.as_slice() else { panic!() };
/// assert!(a.permissions.listen && !a.permissions.network);
/// assert_eq!(a.words[0].text(), Some("./a"));
/// assert!(cat.permissions.are_none());
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Permissions {
    /// Open connections to others.
    pub network: bool,
    /// Accept connections from others.
    pub listen: bool,
}

impl Permissions {
    /// Returns whether the line allows nothing.
    #[must_use]
    pub const fn are_none(self) -> bool {
        !self.network && !self.listen
    }

    /// Reads the word behind `allow`.
    ///
    /// # Errors
    /// - [`Refusal::WrongPermission`] if a part of it is no permission, or is not known yet.
    /// - [`Refusal::PermissionTwice`].
    fn read(word: &Word) -> Result<Self, Refusal> {
        let mut permissions = Self::default();
        let text = word.text().ok_or(Refusal::WrongPermission)?;
        for part in text.split(',') {
            let (place, name) = match part {
                "network" => (&mut permissions.network, "network"),
                "listen" => (&mut permissions.listen, "listen"),
                _ => return Err(Refusal::WrongPermission),
            };
            if core::mem::replace(place, true) {
                return Err(Refusal::PermissionTwice(name));
            }
        }
        Ok(permissions)
    }
}

/// Returns whether the next word after these is the name of a command: the first one, or the one
/// after `allow` and its permissions.
pub(crate) fn expect_name(words: &[Word]) -> bool {
    match words {
        [] => true,
        [first, _] => is_allow(first),
        _ => false,
    }
}

/// Returns whether this first word is `allow`. As for all commands, quotes change nothing.
fn is_allow(word: &Word) -> bool {
    word.text() == Some(ALLOW)
}

/// Takes `allow` and its permissions away from the words of a command. Without `allow`, nothing
/// happens.
///
/// # Errors
/// - Those of [`Permissions::read`], and [`Refusal::NoPermissions`] if they are missing.
/// - [`Refusal::NothingAllowed`] if no command follows.
/// - [`Refusal::OnlyPrograms`] if the command is built into the shell.
pub(crate) fn take(words: &mut Vec<Word>) -> Result<Permissions, Refusal> {
    if !words.first().is_some_and(is_allow) {
        return Ok(Permissions::default());
    }
    let permissions = words.get(1).ok_or(Refusal::NoPermissions)?;
    let permissions = Permissions::read(permissions)?;
    let command = words.get(2).ok_or(Refusal::NothingAllowed)?;
    if let Some(name) = command.text().filter(|name| !is_program(name)) {
        return Err(Refusal::OnlyPrograms(name.into()));
    }
    words.drain(..2);
    Ok(permissions)
}
