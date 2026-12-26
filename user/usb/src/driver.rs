//! The driver as a whole.

use runtime::calls::SystemCalls;
use runtime::root::{Root, RootCalls};

use crate::hardware::{Hardware, Signals};
use crate::outcome::End;
use crate::settings::Settings;

/// The driver of one controller, and of all devices behind it.
///
/// [`start`] makes one. After that, the program sleeps until something signals, and calls
/// [`handle`](Self::handle) each time.
#[derive(Debug)]
pub struct Usb<H, C = SystemCalls> {
    /// Gives RAM.
    root: Root<C>,
    /// The controller, and everything else from outside.
    hardware: H,
}

/// Gets the controller ready, as "Getting the controller ready" in `docs/spec/usb.md` says. Only
/// this may wait, for up to 6 seconds. With `reset=yes`, it only takes the controller from the
/// firmware, stops it and resets it.
///
/// It also looks at each port, and sets the alarm for the devices that are there already. After
/// that, the program must call [`Usb::handle`] after each signal.
///
/// # Errors
/// How the program must end: [`End::Done`] after `reset=yes`, and all others. The log has the
/// reason already.
pub fn start<H: Hardware, C: RootCalls>(
    root: Root<C>,
    hardware: H,
    settings: &Settings,
) -> Result<Usb<H, C>, End> {
    let _ = (Usb { root, hardware }, settings);
    Err(End::CannotStart)
}

impl<H: Hardware, C: RootCalls> Usb<H, C> {
    /// Does everything that can be done now, sets the alarm for the rest, and returns without
    /// waiting for any device. `signals` says why the program was woken. A call without a reason
    /// does no harm.
    ///
    /// # Errors
    /// [`End::Broken`], and the log has the reason already. After that, the program must end.
    pub fn handle(&mut self, signals: Signals) -> Result<(), End> {
        let _ = signals;
        Ok(())
    }

    /// Returns whether something has to happen later, but there is no clock. Then the program must
    /// call [`handle`](Self::handle) again after a while, also without a signal. Each call looks
    /// for a clock.
    #[must_use]
    pub fn misses_clock(&self) -> bool {
        false
    }
}
