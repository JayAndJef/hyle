//! What the end of a program means, and why one has not been started.

use core::fmt;

use protocol::Failure;
use protocol::programs::{Crash, Ending};
use protocol::terminal::Stop;

use crate::reason;

/// The result of a command that is there, but cannot be started.
pub const NOT_STARTED: u8 = 126;

/// The result after Ctrl+C.
pub const INTERRUPTED: u8 = 130;

/// The result after Ctrl+\.
const QUIT: u8 = 131;

/// Returns the result of a program that has ended like this. `stop` says whether the shell has
/// stopped it, and why.
///
/// # Examples
/// ```
/// use protocol::programs::{Crash, Ending, Signal};
/// use protocol::terminal::Stop;
/// use shell::meaning;
///
/// assert_eq!(meaning(Ending::Exited { code: 258 }, None), 2);
/// assert_eq!(meaning(Ending::Stopped, Some(Stop::CtrlC)), 130);
/// // It has divided by zero.
/// let crash = Crash::new(0, 0, 0x40_0000).unwrap();
/// assert_eq!(meaning(Ending::Crashed(crash), None), 136);
/// assert_eq!(meaning(Ending::Signalled(Signal::KILL), None), 137);
/// ```
#[must_use]
pub fn meaning(ending: Ending, stop: Option<Stop>) -> u8 {
    match (ending, stop) {
        (Ending::Exited { code }, _) => {
            let [lowest, ..] = code.to_le_bytes();
            lowest
        }
        (Ending::Crashed(crash), _) => match crash.fault() {
            6 => 128 + 4,
            0 | 16 | 19 => 128 + 8,
            _ => 128 + 11,
        },
        (Ending::Signalled(signal), _) => {
            let [number, ..] = signal.get().to_le_bytes();
            number.saturating_add(128)
        }
        (Ending::Stopped, Some(Stop::CtrlC)) => INTERRUPTED,
        (Ending::Stopped, Some(Stop::CtrlBackslash)) => QUIT,
        // The shell has stopped it because it could not wait for it.
        (Ending::Stopped, None) => NOT_STARTED,
    }
}

/// Says what has happened in a crash: the kind of the fault, the address of the instruction, and
/// for a forbidden access the address that the program wanted.
#[derive(Clone, Copy, Debug)]
pub struct CrashText(pub Crash);

impl fmt::Display for CrashText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fault = self.0.fault();
        let kind = match fault {
            0 => "a division by zero, or one with a result that is too large",
            6 => "an instruction that does not exist",
            13 => "a forbidden instruction or address",
            14 => "a forbidden access to memory",
            16 | 19 => "a wrong calculation with floating-point numbers",
            _ => "a fault",
        };
        write!(f, "crashed: {kind} (number {fault})")?;
        if let Some(address) = self.0.address() {
            write!(f, ", at the address {address:#x}")?;
        }
        write!(f, ", by the instruction at {:#x}", self.0.instruction())
    }
}

/// Why a program has not been started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// There is no such command.
    NoCommand,
    /// There is no file with this path.
    NoFile,
    /// The path leads to something that is no program.
    NoProgram(&'static str),
    /// It is untrusted, and the kernel cannot protect others from it on this processor.
    NoProtection,
    /// It should get this permission for the network, but the shell does not have it either.
    NothingToGive(&'static str),
    /// A request has failed.
    Failed(&'static str, Failure),
}

impl Problem {
    /// Returns the result of the command.
    pub const fn result(&self) -> u8 {
        match self {
            Self::NoCommand | Self::NoFile => 127,
            Self::NoProgram(_) | Self::NoProtection | Self::NothingToGive(_) | Self::Failed(..) => {
                NOT_STARTED
            }
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCommand => f.write_str("there is no such command"),
            Self::NoFile => f.write_str("not found"),
            Self::NoProgram(why) => f.write_str(why),
            Self::NoProtection => f.write_str("untrusted, and this processor offers no protection"),
            Self::NothingToGive(permission) => write!(
                f,
                "cannot be started: it needs the permission {permission}, which the shell does not \
                 have itself"
            ),
            Self::Failed(step, failure) => write!(f, "{step}: {}", reason(*failure)),
        }
    }
}
