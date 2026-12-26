//! When the driver has looked at everything that was there at the start, and says so to `usb-disks`
//! ("looked" in `docs/spec/usb-devices.md`).
//!
//! `stick-disk` chooses the stick with `/home` only when it knows all of them. So the driver must not
//! say this too early, and rather never than wrongly. It goes through these steps:
//!
//! 1. It waits until the power of the last port is on for 1 second. Every hub that it finds has
//!    ports too, so this can begin anew.
//! 2. It looks at every port, also of the hubs. They answer with a request each.
//! 3. If something is there about which it does not know enough yet, it waits for that, and goes
//!    back to step 2. So the last look comes right before the call.

use protocol::usb_devices::Request;

use crate::device::{Device, State, Stick};
use crate::driver::Usb;
use crate::hardware::{Hardware, Service};
use crate::timer::Timer;
use crate::trouble::Trouble;

/// How long a port has power before the driver believes that nothing is connected there, in
/// thousandths of a second.
const POWER_TIME: u32 = 1_000;

/// How far the driver has looked.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Looking {
    /// The last port has got its power, and this time is not over yet.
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

    /// Notes that a port has got its power now.
    pub(crate) fn note_power(&mut self) {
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
        // Among others, one for which there is no room, or whose endpoint has never stopped.
        State::Ignored(_) => !device.is_settled,
        State::New(_) | State::Waiting | State::Preparing(_) => true,
    }
}

/// Says that the driver has looked, although it cannot use its controller and ends now. Otherwise
/// `stick-disk` would count it as one that has crashed.
pub(crate) fn say_without_controller(hardware: &mut impl Hardware) {
    // If the server is not there, nobody waits for this.
    if hardware.connect_devices(Service::Disks).is_ok() {
        let _ = hardware.ask_devices(Service::Disks, Request::Looked);
    }
}
