//! Places of the boot where a test can make the kernel stop, to see what it says then.
//!
//! The word `stop=` with a name on the kernel's command line chooses one. In `limine.conf`,
//! that is a line such as `cmdline: stop=early`. Without the feature `testing`, the kernel
//! does not look at its command line, and never stops here.

use core::arch::asm;

use crate::arch::x86_64::halt_forever;
use crate::cell::KernelCell;
use crate::text::{SCREEN, stop};

/// An address that is never mapped: the page before the screen.
const NOWHERE: u64 = SCREEN - 4096;

/// A place, and what goes wrong there.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// `early`: the kernel gives up before the switch to its own page tables. The screen is
    /// in use already.
    Early,
    /// `switched`: it gives up directly after the switch.
    Switched,
    /// `panic`: a panic, when all hardware is set up.
    Panic,
    /// `fault`: a page fault in the kernel, after the rules were checked.
    Fault,
    /// `still`: it sleeps for ever after the last line of the start, and says nothing about it.
    /// So a test can look at the text of the start.
    Still,
    /// `end`: it gives up at the same place.
    End,
}

/// Where the kernel stops, if a test has asked for it.
static CHOSEN: KernelCell<Option<Place>> = KernelCell::new(None);

/// Looks for a place on the command line.
///
/// # Errors
/// If there is no place with this name.
#[cfg(feature = "testing")]
pub fn choose(command_line: &[u8]) -> Result<(), &'static str> {
    for word in command_line.split(u8::is_ascii_whitespace) {
        if let Some(name) = word.strip_prefix(b"stop=") {
            let place = match name {
                b"early" => Place::Early,
                b"switched" => Place::Switched,
                b"panic" => Place::Panic,
                b"fault" => Place::Fault,
                b"still" => Place::Still,
                b"end" => Place::End,
                _ => return Err("the command line names an unknown place to stop"),
            };
            // SAFETY: this runs once, during boot, and nobody keeps a reference.
            unsafe { CHOSEN.get().write(Some(place)) };
        }
    }
    Ok(())
}

impl Place {
    /// Stops the computer if a test has chosen this place. The boot calls this there.
    ///
    /// # Panics
    /// At [`Place::Panic`], if it was chosen.
    pub fn reached(self) {
        // SAFETY: only `choose` writes this, and nobody keeps a reference.
        let chosen = unsafe { CHOSEN.get().read() };
        if !cfg!(feature = "testing") || chosen != Some(self) {
            return;
        }
        assert!(self != Self::Panic, "a test has asked for a panic");
        if self == Self::Fault {
            // SAFETY: this is a fault, which does not return. It reads nothing.
            unsafe { asm!("mov {0}, [{0}]", inout(reg) NOWHERE => _, options(nostack)) };
        }
        if self == Self::Still {
            halt_forever();
        }
        let place = match self {
            Self::Early => "before the switch of page tables",
            Self::Switched => "after the switch of page tables",
            Self::End => "at the end of the boot",
            Self::Panic | Self::Fault | Self::Still => "but nothing has gone wrong",
        };
        stop!("ERROR a test has asked for a stop, {place}");
    }
}
