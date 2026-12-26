//! When the driver has looked at everything that was there at the start, and says so to `usb-disks`
//! ("looked" in `docs/spec/usb-devices.md`).
//!
//! `stick-disk` chooses the stick with `/home` only when it knows all of them. So the driver must not
//! say this too early, and rather never than wrongly. It goes through these steps:
//!
//! 1. It waits until the power of the last port is on for 1 second. This begins anew with every hub
//!    that it finds, because that has ports too. It also does when a port of USB 3 is switched off or
//!    gives up, because its devices then move to another port.
//! 2. It looks at every port, also of the hubs. They answer with a request each.
//! 3. If something is there about which it does not know enough yet, it waits for that, and goes
//!    back to step 2. So the last look comes right before the call.

use crate::device::{Device, State, Stick};
use crate::driver::Usb;
use crate::hardware::Hardware;
use crate::timer::Timer;
use crate::trouble::Trouble;

/// How long a port has power before the driver believes that nothing is connected there, in
/// thousandths of a second. A device that moves to another port gets the same time.
const POWER_TIME: u32 = 1_000;

/// How far the driver has looked.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Looking {
    /// The last port has got its power, or a device can have moved, and this time is not over yet.
    Power(Timer),
    /// The hubs say how all of their ports are.
    Ports,
    /// Something is still open about a device or a port.
    Devices,
}

impl<H: Hardware, C> Usb<H, C> {
    /// Begins with that. All ports of the controller have power.
    pub(crate) fn begin_looking(&mut self) {
        self.looking = Some(Looking::Power(self.begin(POWER_TIME)));
    }

    /// Begins anew, because a port has got its power now, or a device can move to another port.
    pub(crate) fn look_anew(&mut self) {
        if self.looking.is_some() {
            self.begin_looking();
        }
    }

    /// Goes one step further, if that is possible now. Returns whether it was.
    pub(crate) fn tend_looking(&mut self, now: u64) -> Result<bool, Trouble> {
        match self.looking {
            None => return Ok(false),
            Some(Looking::Power(timer)) => {
                if !self.is_over(timer, now) {
                    return Ok(false);
                }
                self.look_everywhere()?;
            }
            Some(Looking::Ports) => {
                let is_busy = |device: &Device| match device.state {
                    State::Hub(hub) => hub.is_busy(),
                    _ => false,
                };
                if self.devices.iter().any(is_busy) {
                    return Ok(false);
                }
                if self.is_something_open() {
                    self.looking = Some(Looking::Devices);
                } else {
                    self.looking = None;
                    self.say_looked(now);
                }
            }
            Some(Looking::Devices) => {
                if self.is_something_open() {
                    return Ok(false);
                }
                self.look_everywhere()?;
            }
        }
        Ok(true)
    }

    /// Looks at all ports of the controller, and lets every hub say how its ports are.
    fn look_everywhere(&mut self) -> Result<(), Trouble> {
        // A port that gets its power again begins with step 1 once more.
        self.looking = Some(Looking::Ports);
        self.look_at_all_ports()?;
        for device in &mut self.devices {
            if let State::Hub(hub) = &mut device.state {
                hub.unseen |= hub.ports;
            }
        }
        Ok(())
    }

    /// Returns whether there is still a device or a port of which `usb-disks` has to hear perhaps.
    fn is_something_open(&self) -> bool {
        self.devices.iter().any(is_open) || self.has_open_link()
    }
}

/// Returns whether `usb-disks` perhaps still has to hear of a device, or of one behind it.
fn is_open(device: &Device) -> bool {
    match device.state {
        State::Hub(hub) => hub.is_busy(),
        State::Keyboard(_) => false,
        // It was offered, whatever happens with it now.
        _ if device.skips_disks => false,
        State::Stick(Stick { owner }) => owner.is_none(),
        // It has failed three times, there is no room for it, or its endpoint has never stopped. It
        // can be the right stick, or a hub before that, while a copy is at another port.
        State::Ignored(_) => !device.is_settled,
        State::New(_) | State::Waiting | State::Preparing(_) => true,
    }
}
