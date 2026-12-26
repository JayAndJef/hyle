//! The ports of USB 3 of the controller ("Ports of USB 3" in `docs/spec/usb.md`). All sections named
//! here are of xHCI 1.2.
//!
//! Such a port trains its connection by itself. If that has failed, it says that nothing is
//! connected, and not always is there an event. So the driver looks at the state of the connection
//! from time to time.

use alloc::vec::Vec;

use crate::driver::Usb;
use crate::hardware::Hardware;
use crate::path::Path;
use crate::timer::Timer;
use crate::trouble::Trouble;

/// How long after an event the driver looks at the connections, in thousandths of a second.
const LOOK_TIME: u32 = 1_000;
/// How often a port is reset until something is connected there.
const MOST_RESETS: u8 = 3;

/// A port of USB 3.
#[derive(Clone, Copy, Debug)]
struct Link {
    /// The number of the port.
    port: u8,
    /// How often it was reset because its connection has failed, since something was connected the
    /// last time.
    resets: u8,
    /// Whether the driver has switched it off, because a hub is there.
    is_off: bool,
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
    /// Makes them from the numbers of the ports.
    pub(crate) fn new(ports: impl Iterator<Item = u8>) -> Self {
        let links = ports.map(|port| Link {
            port,
            resets: 0,
            is_off: false,
        });
        Self {
            links: links.collect(),
            timer: None,
            is_due_again: false,
        }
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
        let is_time = |timer| self.is_over(timer, now);
        if !self.links.timer.is_some_and(is_time) {
            return Ok(false);
        }
        self.links.timer = None;
        for number in 0..self.links.links.len() {
            let Some(link) = self.links.links.get(number).copied() else {
                break;
            };
            self.look_at_port(link.port)?;
            if link.is_off || link.resets >= MOST_RESETS || !self.controller.has_failed(link.port) {
                continue;
            }
            self.controller.reset_link(link.port);
            if let Some(link) = self.links.find(link.port) {
                link.resets += 1;
            }
            self.links.is_due_again = true;
        }
        if core::mem::take(&mut self.links.is_due_again) {
            self.look_at_links_later();
        }
        Ok(true)
    }

    /// Notes whether something is connected to a port. Returns whether the driver has switched it
    /// off, and it still is.
    pub(crate) fn see_link(&mut self, port: u8, is_connected: bool) -> bool {
        let Some(link) = self.links.find(port) else {
            return false;
        };
        if is_connected {
            link.resets = 0;
            // It is on again, such as after it has lost its power.
            link.is_off = false;
        }
        link.is_off
    }

    /// Switches a port off to which a hub is connected. The hub then works with USB 2.
    pub(crate) fn switch_link_off(&mut self, port: u8) {
        self.forget(Path::new(port));
        self.controller.disable_port(port);
        if let Some(link) = self.links.find(port) {
            link.is_off = true;
        }
    }

    /// Switches on again what [`switch_link_off`](Self::switch_link_off) has switched off, after a
    /// hub of USB 2 is gone.
    ///
    /// The controller does not say which two ports belong together. So all of them get another
    /// attempt. If a hub is still there, it is found again, and its port is switched off again.
    pub(crate) fn switch_links_on(&mut self) {
        let mut has_changed = false;
        for link in &mut self.links.links {
            if core::mem::take(&mut link.is_off) {
                self.controller.switch_link_on(link.port);
                has_changed = true;
            }
        }
        if has_changed {
            self.look_at_links_later();
        }
    }
}
