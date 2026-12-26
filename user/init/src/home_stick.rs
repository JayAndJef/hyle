//! Looking for `/home` on a USB stick, if no other disk holds it. `docs/spec/init.md` says when, and
//! [`stick_setting`] decides that.
//!
//! **`stick-disk` looks, and `init` only waits.** It is [`Program::Disk`] then, as the drivers
//! `disk` and `nvme` are for other disks. But it has no device, so it does not depend on `pci`, and
//! no reset follows its end.
//!
//! ```text
//! start_disk:   stick-disk ──► offers usb-disks
//! start_usb:    each driver, the first time with disks=yes
//! before files: wait for `disk` ──► Serves, or no disk at all
//! ```
//!
//! **A driver for USB that ends meanwhile has to wait** until everything else runs, also if the
//! search is over by then. Its controller must be reset first, and that can take 10 seconds. It would
//! hold up `files` and the shells, which do not need this driver any more.
//!
//! **There is one search, and it is never repeated.** If anything goes wrong, `init` gives
//! [`Program::Disk`] up. So whatever happens later, `files` cannot get a stick.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use protocol::{Name, usb_devices};
use runtime::root::RootCalls;

use crate::plan::{Driver, Program, UsbNumber};
use crate::search::{Reason, stick_setting};
use crate::{Init, PAUSE, System};

/// How many thousandths of a second `init` waits until `stick-disk` offers `usb-disks`. It does so
/// before it does anything else.
const BEGIN_PATIENCE: u64 = 5_000;

/// How many thousandths of a second `init` waits for `disk` from `stick-disk`, from the start of the last
/// driver for USB on. It needs up to 30 seconds itself.
const SEARCH_PATIENCE: u64 = 35_000;

/// How far the search for a stick is.
#[derive(Debug, Default)]
pub(crate) enum HomeStick {
    /// Nobody has looked yet, or no stick is used.
    #[default]
    Unused,
    /// `stick-disk` runs, and has not offered `disk` yet.
    Looking {
        /// The setting that says which partition is meant.
        setting: String,
        /// When `init` stops waiting.
        end: u64,
    },
    /// `init` has seen that `stick-disk` offers `disk`.
    Serves,
}

impl HomeStick {
    /// Returns whether the search goes on.
    pub(crate) const fn is_looking(&self) -> bool {
        matches!(self, Self::Looking { .. })
    }

    /// Gives `stick-disk` the full time from now on.
    pub(crate) fn wait_from(&mut self, now: u64) {
        if let Self::Looking { end, .. } = self {
            *end = now.saturating_add(SEARCH_PATIENCE);
        }
    }
}

impl<S: System, C: RootCalls> Init<'_, S, C> {
    /// Returns whether this program is `stick-disk`.
    pub(crate) fn is_stick_disk(&self, program: Program) -> bool {
        program == Program::Disk && self.disk.driver() == Driver::Stick
    }

    /// Starts `stick-disk` if a stick can hold `/home`, now that the search among the other disks
    /// has ended for this reason. Returns whether [`start_disk`](Self::start_disk) is done for this
    /// round. Otherwise there is no disk.
    pub(crate) fn look_for_stick(&mut self, reason: Reason) -> bool {
        let has_file = self.archive.file(Driver::Stick.file()).is_some();
        // Without a screen, there are no drivers for USB.
        if !has_file || self.screen.is_none() {
            return false;
        }
        let Some(setting) = stick_setting(self.disk.partition(), self.disk.boot_disk(), reason)
        else {
            return false;
        };
        if !self.know_controllers() {
            // The next round asks again. But an end of `pci` ends every search for a stick.
            if self.number(Program::Pci).is_none() {
                self.use_no_stick();
            }
            return true;
        }
        if self.usb.leaves_others() {
            // A copy of the right stick could be at one of those.
            self.note(
                "no stick is used for /home, because Hyle does not look at all USB controllers",
            );
            return false;
        }
        if self.usb.count() == 0 {
            return false;
        }
        let older = self.usb.older();
        if older > 0 {
            // Without a copy at another port, this changes nothing.
            self.note(&format!(
                "Hyle cannot see sticks at the older USB controllers of this computer: {older}"
            ));
        }
        self.note("looking for /home on a USB stick");
        // The search can take a while, so nobody should have to wait for this line.
        self.write_messages();
        self.start_stick_disk(setting);
        true
    }

    /// Starts `stick-disk`, and waits until the drivers for USB can connect to it. If that takes too
    /// long, the search is over, and the drivers never hear of it.
    fn start_stick_disk(&mut self, setting: String) {
        let program = Program::Disk;
        self.disk.stick = HomeStick::Looking { setting, end: 0 };
        self.disk.is_stick_first = true;
        if let Err(problem) = self.start(program) {
            self.note(&format!("ERROR cannot start stick-disk: {problem}"));
            self.use_no_stick();
            return;
        }
        let is_ready = self.wait_until(program, BEGIN_PATIENCE, Self::offers_usb_disks);
        // Only the drivers are its clients.
        self.reset_usb_disks();
        if is_ready {
            let now = self.system.milliseconds();
            self.disk.stick.wait_from(now);
        } else if self.disk.stick.is_looking() {
            self.stop_stick_disk();
        }
    }

    /// Returns the settings on the start page of `stick-disk`.
    pub(crate) fn stick_disk_settings(&self) -> Vec<String> {
        let HomeStick::Looking { setting, .. } = &self.disk.stick else {
            // Nobody starts it after the search.
            return Vec::new();
        };
        Vec::from([setting.clone(), format!("drivers={}", self.usb.count())])
    }

    /// Waits until `stick-disk` offers `disk`. If it ends or takes too long, there is no disk.
    /// Returns `false` if a program has ended meanwhile, which must be started again first. The next
    /// call goes on, but the time does not begin again.
    pub(crate) fn await_stick(&mut self) -> bool {
        // The drivers for USB have the lowest priority of all that take part.
        let priority = self.priority(Program::Usb(UsbNumber::FIRST));
        self.system.settle(priority);
        loop {
            self.look_who_has_ended();
            let HomeStick::Looking { end, .. } = self.disk.stick else {
                return !self.has_lost;
            };
            if self.answers(Program::Disk) {
                self.disk.stick = HomeStick::Serves;
                return !self.has_lost;
            }
            if self.system.milliseconds() >= end {
                self.stop_stick_disk();
                return !self.has_lost;
            }
            if self.has_lost {
                return false;
            }
            self.system.pause(PAUSE, priority);
        }
    }

    /// Ends the search if `stick-disk` does not run any more, because it has ended by itself or was
    /// stopped with `pci`.
    pub(crate) fn check_search_for_stick(&mut self) {
        if self.disk.stick.is_looking() && self.number(Program::Disk).is_none() {
            self.use_no_stick();
        }
    }

    /// Stops `stick-disk`, because it takes too long.
    fn stop_stick_disk(&mut self) {
        let program = Program::Disk;
        if let Some(number) = self.number(program) {
            self.stop(number);
            self.forget(program, number);
            self.note("ERROR stick-disk does not answer, and was stopped");
        }
        self.use_no_stick();
    }

    /// Ends the search without a stick, for good.
    fn use_no_stick(&mut self) {
        self.disk.stick = HomeStick::Unused;
        self.note("no stick was found for /home, so files are in RAM and will be lost");
        self.give_up(Program::Disk);
    }

    /// Returns whether the drivers for USB can connect to `stick-disk`.
    fn offers_usb_disks(&self) -> bool {
        let link = usb_disks().map(|name| self.links.get(name));
        link.is_some_and(|link| {
            link.is_ok_and(|link| link.ask(&usb_devices::Request::Describe).is_ok())
        })
    }

    /// Gives up the connection of `init` to `usb-disks`.
    fn reset_usb_disks(&mut self) {
        if let Some(name) = usb_disks() {
            self.links.reset(name);
        }
    }
}

/// The name of the service for the drivers.
fn usb_disks() -> Option<Name> {
    Name::new(usb_devices::DISKS_SERVICE)
}
