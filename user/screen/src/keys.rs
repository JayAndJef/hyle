//! Where the keys come from, and which ones the server keeps for itself.

use abi::SlotName;
use protocol::keyboard::{Answer, Key, KeyCode, Request};
use protocol::{Error, Failure};
use runtime::calls::SystemCalls;
use runtime::links::Link;
use runtime::root::RootCalls;

/// The keyboard. The binary asks the keyboard server, and most tests have a list of keys.
pub trait Keyboard {
    /// Returns the key that was pressed first, or `None` if there is no other. The server calls
    /// it after each signal.
    fn next_key(&mut self) -> Option<Key>;
}

/// The keyboard server, as its client sees it.
#[derive(Debug)]
pub struct KeyboardLink<'a, C = SystemCalls> {
    /// The connection.
    link: &'a Link<C>,
    /// What the keyboard server shall signal.
    notification: SlotName,
}

impl<'a, C: RootCalls> KeyboardLink<'a, C> {
    /// Uses this link to the service `keyboard`. After [`listen`](Self::listen), the keyboard
    /// server signals `notification`, which must be the one that the server receives from.
    #[must_use]
    pub const fn new(link: &'a Link<C>, notification: SlotName) -> Self {
        Self { link, notification }
    }

    /// Asks the keyboard server for signals.
    ///
    /// # Errors
    /// Those of [`Link::ask`], and those of the page of the protocol.
    pub fn listen(&self) -> Result<(), Failure> {
        let notification = self.notification;
        self.link.ask(&Request::Listen { notification }).map(drop)
    }

    /// Asks for a key.
    fn ask(&self) -> Result<Option<Key>, Failure> {
        match self.link.ask(&Request::NextKey)? {
            Answer::NextKey { key } => Ok(key),
            _ => Err(Failure::Malformed),
        }
    }
}

impl<C: RootCalls> Keyboard for KeyboardLink<'_, C> {
    /// If the keyboard server does not know this program, there is a new one. Then it has to be
    /// asked for signals again. After any other error, there is no key.
    fn next_key(&mut self) -> Option<Key> {
        let mut result = self.ask();
        if result == Err(Failure::Error(Error::NotAllowed)) {
            result = self.listen().and_then(|()| self.ask());
        }
        result.ok().flatten()
    }
}

/// Returns the index of the terminal that a key makes visible, or `None` if the key goes to a
/// program.
pub(crate) const fn chosen_terminal(key: Key) -> Option<usize> {
    if !key.alt || key.ctrl {
        return None;
    }
    // Shift changes the character. The number block gives the digits in any case.
    match key.code {
        KeyCode::Character('1' | '!') => Some(0),
        KeyCode::Character('2' | '@') => Some(1),
        KeyCode::Character('3' | '#') => Some(2),
        KeyCode::Character('4' | '$') => Some(3),
        _ => None,
    }
}
