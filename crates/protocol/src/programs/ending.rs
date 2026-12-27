//! How a program has ended.

use super::Signal;

/// The value of `how` for a program that has called `exit`.
const EXITED: u64 = 0;

/// The value of `how` for a program that somebody has stopped.
const STOPPED: u64 = 1;

/// The lowest 8 bits of `how` for a program that has crashed.
const CRASHED: u64 = 2;

/// The lowest 8 bits of `how` for a program that a signal has ended.
const SIGNALLED: u64 = 3;

/// Where the number of the fault or the signal starts in `how`.
const FAULT_SHIFT: u32 = 8;

/// How a program has ended, as the last three words of the answer to
/// [`Request::Wait`](super::Request::Wait) say it.
///
/// # Examples
/// ```
/// use protocol::programs::{Crash, Ending, Signal};
///
/// assert_eq!(Ending::Exited { code: 42 }.words(), [0, 42, 0]);
///
/// // The instruction at 0x1_2345 wanted to use the address 8.
/// let crash = Crash::new(Crash::FORBIDDEN_ACCESS, 8, 0x1_2345).unwrap();
/// let words = Ending::Crashed(crash).words();
/// assert_eq!(words, [2 + 256 * 14, 8, 0x1_2345]);
/// assert_eq!(Ending::from_words(words), Some(Ending::Crashed(crash)));
///
/// assert_eq!(Ending::Signalled(Signal::KILL).words(), [3 + 256 * 9, 0, 0]);
///
/// // Only `exit` has a code.
/// assert_eq!(Ending::from_words([1, 42, 0]), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ending {
    /// It has called `exit`.
    Exited {
        /// The code that it has chosen. 0 means success.
        code: u64,
    },
    /// Somebody has stopped it, or it never ran.
    Stopped,
    /// It has caused a fault.
    Crashed(Crash),
    /// It has got a signal that it does not handle.
    Signalled(Signal),
}

impl Ending {
    /// Returns `how` and the two words after it.
    #[must_use]
    pub fn words(self) -> [u64; 3] {
        match self {
            Self::Exited { code } => [EXITED, code, 0],
            Self::Stopped => [STOPPED, 0, 0],
            Self::Crashed(crash) => {
                let how = CRASHED | (u64::from(crash.fault) << FAULT_SHIFT);
                [how, crash.address, crash.instruction]
            }
            Self::Signalled(signal) => [SIGNALLED | (signal.get() << FAULT_SHIFT), 0, 0],
        }
    }

    /// Undoes [`Ending::words`]. Returns `None` if `how` has no meaning, or if a word is
    /// not 0 that has to be.
    #[must_use]
    pub fn from_words(words: [u64; 3]) -> Option<Self> {
        match words {
            [EXITED, code, 0] => Some(Self::Exited { code }),
            [STOPPED, 0, 0] => Some(Self::Stopped),
            [how, address, instruction] if how & 0xff == CRASHED => {
                let fault = u8::try_from(how >> FAULT_SHIFT).ok()?;
                Crash::new(fault, address, instruction).map(Self::Crashed)
            }
            [how, 0, 0] if how & 0xff == SIGNALLED => {
                // This one never ends a program.
                let signal =
                    Signal::new(how >> FAULT_SHIFT).filter(|signal| *signal != Signal::CHILD);
                signal.map(Self::Signalled)
            }
            _ => None,
        }
    }
}

/// The fault that has ended a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Crash {
    /// The number of the fault.
    fault: u8,
    /// The address that the program wanted, or 0 if this is another fault.
    address: u64,
    /// Word 4 of the kernel's message.
    instruction: u64,
}

impl Crash {
    /// The number of the fault for a forbidden access to memory.
    pub const FORBIDDEN_ACCESS: u8 = 14;

    /// Takes the words 1, 2 and 4 of the kernel's message about the fault. Returns `None`
    /// if `address` is not 0, but the fault is no forbidden access.
    ///
    /// Processors number their faults with 8 bits.
    #[must_use]
    pub const fn new(fault: u8, address: u64, instruction: u64) -> Option<Self> {
        if address == 0 || fault == Self::FORBIDDEN_ACCESS {
            Some(Self {
                fault,
                address,
                instruction,
            })
        } else {
            None
        }
    }

    /// Returns the number of the fault, as the processor defines it.
    #[must_use]
    pub const fn fault(self) -> u8 {
        self.fault
    }

    /// Returns the address that the program wanted to use, or `None` if the fault is no
    /// forbidden access.
    #[must_use]
    pub const fn address(self) -> Option<u64> {
        match self.fault {
            Self::FORBIDDEN_ACCESS => Some(self.address),
            _ => None,
        }
    }

    /// Returns where the program would have continued. For most faults, that is the
    /// instruction that has caused it.
    #[must_use]
    pub const fn instruction(self) -> u64 {
        self.instruction
    }
}
