//! What a client does with a [terminal](protocol::terminal), besides reading and writing.

use abi::SlotName;
use protocol::keyboard::Key;
use protocol::terminal::{Answer, Mode, Request, Size, Stop, Way};
use protocol::{Failure, ProgramNumber};

use crate::calls::SystemCalls;
use crate::links::Link;
use crate::root::RootCalls;

/// A terminal, as one of its clients sees it.
///
/// # Errors
/// Every function can fail with the errors of [`Link::ask`], and with those that
/// `docs/spec/terminal.md` lists for the request.
#[derive(Debug)]
pub struct Terminal<'a, C = SystemCalls> {
    /// The server.
    link: &'a Link<C>,
}

impl<C> Clone for Terminal<'_, C> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<C> Copy for Terminal<'_, C> {}

impl<'a, C: RootCalls> Terminal<'a, C> {
    /// Uses the terminal behind this link.
    #[must_use]
    pub const fn new(link: &'a Link<C>) -> Self {
        Self { link }
    }

    /// Names the controller. Only `init` may do this.
    ///
    /// # Errors
    /// `NotAllowed` if this program is not `init`.
    pub fn control(&self, program: ProgramNumber) -> Result<(), Failure> {
        self.link.ask(&Request::Control { program }).map(drop)
    }

    /// Says where this program hears of keys, and of Ctrl+C if it is the controller.
    ///
    /// # Errors
    /// `NotAllowed` if this program does not read from the terminal.
    pub fn listen(&self, notification: SlotName) -> Result<(), Failure> {
        self.link.ask(&Request::Listen { notification }).map(drop)
    }

    /// Changes how the terminal reads.
    ///
    /// # Errors
    /// `NotAllowed` if this program does not read from the terminal, and `AlreadyExists` if
    /// another one reads by keys.
    pub fn set_way(&self, way: Way) -> Result<(), Failure> {
        self.link.ask(&Request::SetKeys { way }).map(drop)
    }

    /// Returns the key that was pressed first, or `None` if there is no other.
    ///
    /// # Errors
    /// `NotAllowed` if this program does not read by keys.
    pub fn next_key(&self) -> Result<Option<Key>, Failure> {
        match self.link.ask(&Request::NextKey)? {
            Answer::NextKey { key } => Ok(key),
            _ => Err(Failure::Malformed),
        }
    }

    /// Returns how somebody wants to stop the running program, or `None`.
    ///
    /// # Errors
    /// `NotAllowed` if this program is not the controller.
    pub fn next_stop(&self) -> Result<Option<Stop>, Failure> {
        match self.link.ask(&Request::NextStop)? {
            Answer::NextStop { stop } => Ok(stop),
            _ => Err(Failure::Malformed),
        }
    }

    /// Returns how many characters fit on the screen.
    ///
    /// # Errors
    /// `NotAllowed` if this program uses no stream of the terminal.
    pub fn size(&self) -> Result<Size, Failure> {
        match self.link.ask(&Request::Size)? {
            Answer::Size(size) => Ok(size),
            _ => Err(Failure::Malformed),
        }
    }

    /// Chooses lines or bytes, and more. The terminal only keeps `number`.
    ///
    /// # Errors
    /// `NotAllowed` if this program uses no stream of the terminal.
    pub fn set_mode(&self, mode: Mode, number: u64) -> Result<(), Failure> {
        self.link.ask(&Request::SetMode { mode, number }).map(drop)
    }

    /// Returns the mode, and the number that came with it.
    ///
    /// # Errors
    /// As for [`set_mode`](Self::set_mode).
    pub fn mode(&self) -> Result<(Mode, u64), Failure> {
        match self.link.ask(&Request::Mode)? {
            Answer::Mode { mode, number } => Ok((mode, number)),
            _ => Err(Failure::Malformed),
        }
    }

    /// Says which group of programs is in front, or `None`.
    ///
    /// # Errors
    /// As for [`set_mode`](Self::set_mode).
    pub fn set_front(&self, group: Option<ProgramNumber>) -> Result<(), Failure> {
        self.link.ask(&Request::SetFront { group }).map(drop)
    }

    /// Returns which group of programs is in front.
    ///
    /// # Errors
    /// As for [`set_mode`](Self::set_mode).
    pub fn front(&self) -> Result<Option<ProgramNumber>, Failure> {
        match self.link.ask(&Request::Front)? {
            Answer::Front { group } => Ok(group),
            _ => Err(Failure::Malformed),
        }
    }

    /// Throws away what was typed and that nobody has read.
    ///
    /// # Errors
    /// As for [`set_mode`](Self::set_mode).
    pub fn forget(&self) -> Result<(), Failure> {
        self.link.ask(&Request::Forget).map(drop)
    }
}
