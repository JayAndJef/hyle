//! The ports of USB 3 of the controller ("Ports of USB 3" in `docs/spec/usb.md`). All sections named
//! here are of xHCI 1.2.
//!
//! Such a port trains its connection by itself. If that has failed, it says that nothing is
//! connected, and not always is there an event. So the driver looks at the state of the connection
//! from time to time.

use alloc::vec::Vec;

use crate::controller::Look;
use crate::device::{Doubt, State};
use crate::driver::Usb;
use crate::hardware::Hardware;
use crate::path::Path;
use crate::timer::Timer;
use crate::trouble::Trouble;

/// How long after an event the driver looks at the connections, in thousandths of a second.
const LOOK_TIME: u32 = 1_000;
/// How long the other half of a hub has to come, in thousandths of a second. As long as this, a port
/// that is on again has for its device.
const HALF_TIME: u32 = 1_000;
/// How often a port is reset at once, if nothing is connected there afterwards.
const QUICK_RESETS: u8 = 3;
/// How many looks the driver leaves out before each further reset. With the one that comes next,
/// that is 10 seconds.
const LOOKS_BETWEEN: u8 = 9;

/// What the driver knows about the port of USB 2 at the same hole in the case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OtherHalf {
    /// Nothing was connected there since something came to this port.
    Empty,
    /// Something is connected there. Only [`Usb::has_half`] knows whether it is a hub.
    There,
    /// It was there, and is gone.
    Gone,
}

/// A port of USB 3.
#[derive(Clone, Copy, Debug)]
struct Link {
    /// The number of the port.
    port: u8,
    /// The number of the port of USB 2 at the same hole, if that is known.
    other: Option<u8>,
    /// What is there.
    half: OtherHalf,
    /// How often it was reset because its connection has failed, since something was connected the
    /// last time.
    resets: u8,
    /// How many looks the driver leaves out before the next reset.
    rest: u8,
    /// Whether the driver has switched it off, because a hub is there.
    is_off: bool,
    /// Whether its connection has failed, and one of the resets that come at once can still help.
    is_open: bool,
    /// Whether its connection was being trained at the last look.
    is_training: bool,
    /// Whether its connection had failed at the last look.
    has_failed: bool,
    /// How long the driver waits after it has switched the port off or on: for the other half of the
    /// hub, or for a device.
    wait: Option<Timer>,
    /// Whether the log says already that the other half of the hub here has not come.
    is_told: bool,
}

/// All ports of USB 3.
#[derive(Debug)]
pub(crate) struct Links {
    /// The ports.
    links: Vec<Link>,
    /// When the driver looks at them, if it does.
    pub(crate) timer: Option<Timer>,
    /// Whether something has happened since this time has begun. Then it begins once more, so that
    /// each event has a look that comes late enough.
    is_due_again: bool,
}

impl Links {
    /// Makes them from the numbers of the ports. Each comes with the port of USB 2 at the same hole.
    pub(crate) fn new(ports: impl Iterator<Item = (u8, Option<u8>)>) -> Self {
        let links = ports.map(|(port, other)| Link {
            port,
            other,
            half: OtherHalf::Empty,
            resets: 0,
            rest: 0,
            is_off: false,
            is_open: false,
            is_training: false,
            has_failed: false,
            wait: None,
            is_told: false,
        });
        Self {
            links: links.collect(),
            timer: None,
            is_due_again: false,
        }
    }

    /// Returns all times that are running.
    pub(crate) fn timers_mut(&mut self) -> impl Iterator<Item = &mut Timer> {
        let waits = self.links.iter_mut().filter_map(|link| link.wait.as_mut());
        self.timer.as_mut().into_iter().chain(waits)
    }

    /// Returns whether the log says already that the other half of the hub at this port has not come.
    pub(crate) fn is_told(&self, path: Path) -> bool {
        let mut links = self.links.iter();
        links.any(|link| link.port == path.root() && link.is_told)
    }

    /// Returns the port with this number.
    fn find(&mut self, port: u8) -> Option<&mut Link> {
        self.links.iter_mut().find(|link| link.port == port)
    }
}

impl<H: Hardware, C> Usb<H, C> {
    /// Notes that something has happened at a port. The driver looks at all connections later.
    pub(crate) fn look_at_links_later(&mut self) {
        if self.links.links.is_empty() {
            return;
        }
        if self.links.timer.is_some() {
            self.links.is_due_again = true;
        } else {
            self.links.timer = Some(self.begin(LOOK_TIME));
        }
    }

    /// Looks at the connections of all ports, if it is time for that. Returns whether it was.
    pub(crate) fn tend_links(&mut self, now: u64) -> Result<bool, Trouble> {
        let has_waited = self.end_waits(now)?;
        let is_time = |timer| self.is_over(timer, now);
        if !self.links.timer.is_some_and(is_time) {
            return Ok(has_waited);
        }
        self.links.timer = None;
        for number in 0..self.links.links.len() {
            let Some(link) = self.links.links.get(number).copied() else {
                break;
            };
            self.look_at_port(link.port)?;
            // This look can have changed something.
            let Some(link) = self.links.links.get(number).copied() else {
                break;
            };
            if link.is_off {
                // The controller was not ready for that before.
                if link.wait.is_none() && link.other.is_some() && self.is_half_missing(&link) {
                    self.switch_link_on(link.port);
                }
                continue;
            }
            if !self.controller.has_failed(link.port) {
                if !self.controller.is_in_reset(link.port) {
                    self.close_link(link.port);
                    if let Some(link) = self.links.find(link.port)
                        && !link.is_training
                    {
                        // Nothing is there any more. The next device gets all of its quick resets.
                        link.resets = 0;
                        link.rest = 0;
                    }
                }
                continue;
            }
            self.links.is_due_again = true;
            let is_resting = link.rest > 0;
            if is_resting {
                self.close_link(link.port);
            } else {
                self.controller.reset_link(link.port);
            }
            if let Some(link) = self.links.find(link.port) {
                if is_resting {
                    link.rest -= 1;
                } else {
                    link.resets = link.resets.saturating_add(1);
                    link.rest = if link.resets < QUICK_RESETS {
                        0
                    } else {
                        LOOKS_BETWEEN
                    };
                    // Only the next look shows whether the last one has helped.
                    link.is_open = link.resets <= QUICK_RESETS;
                }
            }
        }
        if core::mem::take(&mut self.links.is_due_again) {
            self.look_at_links_later();
        }
        Ok(true)
    }

    /// Goes on with the ports whose time to wait is over. Returns whether there were any.
    fn end_waits(&mut self, now: u64) -> Result<bool, Trouble> {
        let mut has_waited = false;
        for number in 0..self.links.links.len() {
            let Some(link) = self.links.links.get(number).copied() else {
                break;
            };
            if !link.wait.is_some_and(|timer| self.is_over(timer, now)) {
                continue;
            }
            has_waited = true;
            if let Some(link) = self.links.find(link.port) {
                link.wait = None;
            }
            self.look_at_port(link.port)?;
            // This look can have changed something.
            let Some(link) = self.links.links.get(number).copied() else {
                break;
            };
            if link.is_off && self.is_half_undecided(&link) {
                let wait = self.begin(HALF_TIME);
                if let Some(link) = self.links.find(link.port) {
                    link.wait = Some(wait);
                }
                continue;
            }
            if !self.is_half_missing(&link) {
                continue;
            }
            if !link.is_told {
                let text = format_args!("a hub of USB 3, but its half for USB 2 does not come");
                let path = Path::new(link.port);
                let is_told = self.log.device(&mut self.hardware, true, path, text);
                if let Some(link) = self.links.find(link.port) {
                    link.is_told = is_told;
                }
            }
            if link.other.is_some() {
                self.switch_link_on(link.port);
            }
        }
        Ok(has_waited)
    }

    /// Returns whether the other half of a hub is at the port of USB 2 at the same hole. `None` if
    /// something is there that has not said what it is.
    ///
    /// Another hub counts too. The number of ports says nothing, because the halves of one hub can have
    /// different ones.
    fn has_half(&self, link: &Link) -> Option<bool> {
        if link.half != OtherHalf::There {
            return Some(false);
        }
        let device = self.device(Path::new(link.other?))?;
        let is_hub = device.names.is_hub();
        (is_hub || device.doubt != Some(Doubt::Silent)).then_some(is_hub)
    }

    /// Returns whether the device at the port of USB 2 at the same hole will still say what it is. If it
    /// has failed three times, it never does, and keeps the driver from calling `looked` itself.
    fn is_half_undecided(&self, link: &Link) -> bool {
        let device = link.other.and_then(|port| self.device(Path::new(port)));
        let has_failed = device.is_some_and(|device| matches!(device.state, State::Ignored(_)));
        link.other.is_some() && self.has_half(link).is_none() && !has_failed
    }

    /// Returns whether a port is off because of a hub whose other half is not there.
    fn is_half_missing(&self, link: &Link) -> bool {
        if !link.is_off {
            return false;
        }
        if link.other.is_some() {
            return self.has_half(link) == Some(false);
        }
        // Nobody knows which half belongs to which. So there must be as many as ports that are off.
        let links = self.links.links.iter();
        let halves = self.devices.iter().filter(|device| {
            let root = device.path.root();
            let is_inner = device.path.hub().is_none() && self.controller.has_inner_hub(root);
            device.names.is_hub() && !self.controller.is_usb3(root) && !is_inner
        });
        halves.count() < links.filter(|link| link.is_off).count()
    }

    /// Notes that no quick reset of this port can help any more. If its connection has failed until
    /// now, the device moves to the half for USB 2, and needs time for that.
    fn close_link(&mut self, port: u8) {
        let link = self.links.find(port);
        if link.is_some_and(|link| core::mem::take(&mut link.is_open)) {
            self.look_anew();
        }
    }

    /// Notes whether something is connected to a port of USB 3 or USB 2. Returns whether the driver
    /// has switched it off, and it still is.
    pub(crate) fn see_link(&mut self, port: u8, look: &Look) -> bool {
        self.see_other_half(port, look);
        let Some(link) = self.links.find(port) else {
            return false;
        };
        let was_open = link.is_training || link.has_failed && link.resets == 0;
        link.is_training = look.is_training;
        link.has_failed = look.has_failed;
        let is_empty = !look.is_connected && !look.is_training && !look.has_failed;
        // Right after the port is on again, the same hub can still be on its way.
        if is_empty && !link.is_off && link.wait.is_none() {
            link.is_told = false;
        }
        let is_new = !look.is_connected || look.has_changed;
        if is_new && !link.is_off && link.half == OtherHalf::Gone {
            link.half = OtherHalf::Empty;
        }
        if look.is_connected {
            link.resets = 0;
            link.rest = 0;
            link.is_open = false;
            // It is on again, such as after it has lost its power.
            link.is_off = false;
        }
        let is_off = link.is_off;
        if was_open && is_empty {
            // The device can come back at once, also at the other half.
            self.look_anew();
        }
        if look.is_training || look.has_failed {
            // No event tells how that goes on, whoever has asked for this look.
            self.look_at_links_later();
        }
        is_off
    }

    /// If this is a port of USB 2, notes what is there for the port of USB 3 at the same hole. If
    /// that is off because of a hub, and the hub is gone, it is switched on again.
    fn see_other_half(&mut self, port: u8, look: &Look) {
        let mut links = self.links.links.iter_mut();
        let Some(link) = links.find(|link| link.other == Some(port)) else {
            return;
        };
        let was_there = link.half == OtherHalf::There;
        let is_gone = was_there && (look.has_changed || !look.is_connected);
        link.half = match (look.is_connected, is_gone) {
            (true, _) => OtherHalf::There,
            (false, true) => OtherHalf::Gone,
            (false, false) => link.half,
        };
        if is_gone && link.is_off {
            let port = link.port;
            self.switch_link_on(port);
        }
    }

    /// Notes that a hub is at this port of USB 2. If its other half goes later, the log says so again.
    pub(crate) fn see_hub(&mut self, port: u8) {
        let mut links = self.links.links.iter_mut();
        if let Some(link) = links.find(|link| link.other == Some(port)) {
            link.is_told = false;
        }
    }

    /// Switches a port off to which a hub is connected. The hub then works with USB 2.
    ///
    /// If its other half is gone already, no event would tell that again. So the port is switched on
    /// again at once. If the other half has not come yet, it has 1 second for that.
    pub(crate) fn switch_link_off(&mut self, port: u8) {
        self.forget(Path::new(port));
        self.controller.switch_power_off(port);
        self.look_at_links_later();
        let wait = self.begin(HALF_TIME);
        let Some(link) = self.links.find(port) else {
            return;
        };
        link.is_off = true;
        link.is_training = false;
        link.has_failed = false;
        link.wait = Some(wait);
        let is_gone = link.half == OtherHalf::Gone;
        // Only now do the devices behind the hub move to its other half, also if that has been there
        // for long.
        self.look_anew();
        if is_gone {
            self.switch_link_on(port);
        }
    }

    /// Returns the ports of USB 3 at which a device can still appear that was there at the start: the
    /// connection was being trained at the last look, or has failed and not all resets that come at
    /// once are over, or a hub there has not come with its other half. Each comes with whether the log
    /// says that already.
    ///
    /// This does not look at the ports. If a device has connected since the last look, the driver
    /// does not know it yet, and the port must count as open until then.
    pub(crate) fn open_links(&self) -> impl Iterator<Item = (u8, bool)> {
        let links = self.links.links.iter();
        let open = links.filter(|link| {
            // Not every failure has an event, so the driver may not have acted on it yet.
            link.is_open
                || link.has_failed && link.resets == 0
                || link.is_training
                || self.is_half_missing(link)
        });
        open.map(|link| (link.port, link.is_told))
    }

    /// Switches a port on again. If the controller is not ready for that, the driver tries it again
    /// at the next look.
    fn switch_link_on(&mut self, port: u8) {
        let is_on = self.controller.switch_power_on(port);
        let wait = self.begin(HALF_TIME);
        if let Some(link) = self.links.find(port) {
            link.is_off = !is_on;
            link.wait = is_on.then_some(wait);
            link.half = OtherHalf::Empty;
        }
        self.look_anew();
        self.look_at_links_later();
    }

    /// Switches on all ports that are off and whose other half is not known, after a hub of USB 2 is
    /// gone. If a hub is still there, it is found again, and its port is switched off again.
    pub(crate) fn switch_lone_links_on(&mut self) {
        let links = self.links.links.iter();
        let lone = links.filter(|link| link.is_off && link.other.is_none());
        for port in lone.map(|link| link.port).collect::<Vec<_>>() {
            self.switch_link_on(port);
        }
    }
}
