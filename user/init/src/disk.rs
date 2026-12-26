//! Finding the disk and starting its driver, also after a crash. `docs/spec/init.md` says how,
//! and [`search`](crate::search) decides which disk it is. What is the same for a USB controller is
//! in [`devices`](crate::devices).
//!
//! **If `pci` ends during the search, the search begins again.** First, the new `pci` helps to
//! reset the disk whose driver was stopped. [`Init::forget`] is the only place that ends a search
//! for this reason, so it does not matter what `init` does when it notices the end.
//!
//! **During the search, no end of a driver counts as a crash.** [`Init::try_driver`] waits for
//! it. As soon as a driver serves, it is a program like the others.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use partitions::Id;
use protocol::memory::DeviceRange;
use protocol::pci::Place;
use protocol::programs::Ending;
use protocol::{Error, Failure, ProgramNumber};
use runtime::root::RootCalls;
use settings::DiskPartition;

use crate::devices::Devices;
use crate::home_stick::HomeStick;
use crate::plan::{Driver, Program};
use crate::search::{End, Finder, How, NOT_FOR_HYLE, Search, Step};
use crate::{DISK_PATIENCE, Init, PATIENCE, Problem, System};

/// How often in a row `init` tries to start `nvme` again until its service is there.
///
/// It looks at the disk first, for up to 25 seconds. So it could fail for ever without 5 crashes
/// within a minute, and nothing else would be started meanwhile.
const MOST_FAILURES: u32 = 5;

/// How often the search begins again because `pci` has ended. After that, no disk is used.
///
/// Each search can take a minute for each disk. So a `pci` that ends each time would never have 5
/// crashes within a minute, and nothing else would ever be started.
const MOST_SEARCHES: u32 = 5;

/// The disk that is used or tried.
#[derive(Debug)]
struct Found {
    /// Where it is.
    place: Place,
    /// The memory with its registers.
    areas: Vec<DeviceRange>,
}

/// What `init` knows about the disk.
#[derive(Debug)]
pub(crate) struct Disk {
    /// `disk.partition` in `system.conf`.
    partition: DiskPartition,
    /// The number of the disk from which Hyle has started.
    boot_disk: Option<Id>,
    /// Which disk is used, as soon as `pci` has named all devices.
    search: Option<Search>,
    /// The disk that is used or tried.
    found: Option<Found>,
    /// The NVMe disk that must be reset before the search begins again.
    to_reset: Option<Place>,
    /// How often the search has begun again.
    searches: u32,
    /// Whether `init` has said that a driver must be trusted.
    has_warned: bool,
    /// How often `init` has tried to start `nvme` again since it has offered its service.
    failures: u32,
    /// The search for a stick, if no other disk is used.
    pub(crate) stick: HomeStick,
    /// Whether `init` has begun to look for a stick, and not started everything else since. Until
    /// then, it resets no USB controller.
    pub(crate) is_stick_first: bool,
}

impl Disk {
    /// Knows no disk yet.
    pub(crate) const fn new(partition: DiskPartition, boot_disk: Option<Id>) -> Self {
        Self {
            partition,
            boot_disk,
            search: None,
            found: None,
            to_reset: None,
            searches: 0,
            has_warned: false,
            failures: 0,
            stick: HomeStick::Unused,
            is_stick_first: false,
        }
    }

    /// Returns what `disk.partition` in `system.conf` says.
    pub(crate) const fn partition(&self) -> DiskPartition {
        self.partition
    }

    /// Returns the number of the disk from which Hyle has started.
    pub(crate) const fn boot_disk(&self) -> Option<Id> {
        self.boot_disk
    }

    /// Returns which driver is used or tried.
    pub(crate) fn driver(&self) -> Driver {
        if !matches!(self.stick, HomeStick::Unused) {
            return Driver::Stick;
        }
        match self.search.as_ref().map(Search::step) {
            Some(Step::Run { .. } | Step::TakeBack { .. }) => Driver::Nvme,
            Some(Step::Use { driver, .. }) => driver,
            None if self.to_reset.is_some() => Driver::Nvme,
            Some(Step::Nothing(_)) | None => Driver::Virtio,
        }
    }

    /// Returns the setting that says which partition is meant.
    pub(crate) fn setting(&self) -> Option<&str> {
        self.search.as_ref()?.setting()
    }

    /// Forgets which disk was tried, because `pci` has ended. After the search, this changes
    /// nothing: the disk stays the same until the computer stops.
    pub(crate) fn pci_has_ended(&mut self, devices: &Devices) {
        let is_over = matches!(
            self.search.as_ref().map(Search::step),
            Some(Step::Use { .. } | Step::Nothing(_))
        );
        let is_idle = self.search.is_none() && self.to_reset.is_none();
        if is_over || is_idle {
            return;
        }
        self.search = None;
        self.searches = self.searches.saturating_add(1);
        // If a reset is still due, it stays so, whether or not it has begun.
        let tried = self.found.take().map(|found| found.place);
        let tried = tried.filter(|place| devices.drivers_of(*place) > 0);
        self.to_reset = self.to_reset.or(tried);
    }
}

impl<S: System, C: RootCalls> Init<'_, S, C> {
    /// Finds the disk, or goes on with that, and starts its driver. If there was one before, the
    /// disk is reset first. Without a disk, it only notes that.
    ///
    /// If another program ends during the search, it returns early. Then that one starts again
    /// first, and the next call goes on. After the end of `pci`, that is a new search.
    pub(crate) fn start_disk(&mut self) -> Result<(), Problem> {
        if self.disk.search.is_none() {
            if self.disk.searches > MOST_SEARCHES {
                self.note("ERROR pci ends again and again, so files are in RAM and will be lost");
                self.give_up(Program::Disk);
                return Ok(());
            }
            if !self.reset_after_pci() {
                return Ok(());
            }
            self.disk.search = Some(self.find_disks()?);
        }
        while let Some(search) = &self.disk.search {
            match search.step() {
                Step::Use { place, driver } => return self.start_used_disk(place, driver),
                Step::Nothing(reason) => {
                    if self.look_for_stick(reason) {
                        return Ok(());
                    }
                    self.note(&format!("{reason}, so files are in RAM and will be lost"));
                    self.give_up(Program::Disk);
                    return Ok(());
                }
                Step::Run { place, how } => {
                    let end = self.try_disk(place, how);
                    // If `pci` has ended, this is no answer to anything, and the search is gone
                    // then. Only an offer counts all the same, and comes before a later look.
                    if end != End::Serves {
                        self.look_who_has_ended();
                    }
                    let is_limited = self.devices.has_limit(place);
                    if let Some(search) = &mut self.disk.search {
                        search.run_ended(end, is_limited);
                    }
                    if end == End::Serves {
                        return Ok(());
                    }
                }
                Step::TakeBack { place, is_off } => {
                    // Without `pci`, the search begins again.
                    let _ = self.take_back(place);
                    if is_off {
                        self.free_drivers(place);
                    }
                    self.look_who_has_ended();
                    if let Some(search) = &mut self.disk.search {
                        search.taken_back();
                    }
                }
            }
            if self.has_lost {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Resets the disk whose driver was stopped with `pci` during the search. Whether that works
    /// changes nothing for the new search. Returns `false` if something has ended meanwhile.
    fn reset_after_pci(&mut self) -> bool {
        let Some(place) = self.disk.to_reset else {
            return true;
        };
        let _ = self.take_back(place);
        let end = self.try_disk(place, How::Reset);
        if !self.is_still_there(Program::Pci) {
            return false;
        }
        if end == End::Ended(0) || self.devices.has_limit(place) {
            self.free_drivers(place);
        }
        let _ = self.take_back(place);
        self.disk.to_reset = None;
        !self.has_lost
    }

    /// Asks `pci` for the devices, as far as they matter.
    fn find_disks(&self) -> Result<Search, Failure> {
        let has_nvme = self.archive.file(Driver::Nvme.file()).is_some();
        let mut finder = Finder::new(self.disk.partition, self.disk.boot_disk, has_nvme);
        let mut from = Some(Place(0));
        while let Some(place) = from.filter(|_| !finder.is_done()) {
            let Some(device) = self.next_device(place)? else {
                break;
            };
            finder.add(&device);
            from = device.place.0.checked_add(1).map(Place);
        }
        Ok(finder.finish())
    }

    /// Runs `nvme` for a disk of the search, and notes what has come of it.
    fn try_disk(&mut self, place: Place, how: How) -> End {
        let before = self.devices.count();
        let result = self.choose_disk(place).map_err(Problem::from);
        let result = result.and_then(|()| self.run_driver(how));
        match result {
            Ok(End::Ended(0) | End::Serves) => {}
            Ok(End::Ended(code)) => {
                self.note(&format!("nvme has ended with {code} at the disk {place}"));
            }
            // `run_driver` has said why.
            Ok(End::Failed | End::NotStarted) => {}
            Err(ref problem) => {
                self.note(&format!(
                    "ERROR cannot start nvme for the disk {place}: {problem}"
                ));
            }
        }
        let end = result.unwrap_or(if self.devices.count() > before {
            End::Failed
        } else {
            End::NotStarted
        });
        if how == How::Reset && end != End::Ended(0) {
            self.note_failed_reset(self.devices.has_limit(place));
        }
        end
    }

    /// Makes this the present disk, and finds out where its registers are.
    fn choose_disk(&mut self, place: Place) -> Result<(), Failure> {
        let found = self.disk.found.as_ref();
        if found.is_none_or(|found| found.place != place) {
            let areas = self.areas(place)?;
            self.disk.found = Some(Found { place, areas });
        }
        Ok(())
    }

    /// Starts a driver for the present disk, and waits for it as [`try_driver`](Self::try_driver)
    /// does, for 30 seconds at most.
    fn run_driver(&mut self, how: How) -> Result<End, Problem> {
        let settings = match how {
            How::Look => {
                let mut settings = self.settings(Program::Disk)?;
                settings.push(String::from("look=yes"));
                settings
            }
            How::Serve => self.settings(Program::Disk)?,
            How::Reset => reset_settings(),
        };
        self.try_driver(Program::Disk, &settings, how == How::Serve, PATIENCE)
    }

    /// Starts the driver of the disk that is used, after the first start or after a crash.
    fn start_used_disk(&mut self, place: Place, driver: Driver) -> Result<(), Problem> {
        if driver == Driver::Nvme {
            if self.disk.failures >= MOST_FAILURES {
                self.note("ERROR the disk does not work any more, so nvme is not started again");
                self.give_up(Program::Disk);
                return Ok(());
            }
            self.disk.failures = self.disk.failures.saturating_add(1);
        }
        self.choose_disk(place)?;
        if self.devices.drivers_of(place) > 0 {
            self.reset_disk(place)?;
        }
        self.start(Program::Disk)?;
        // `files` connects at once, or never.
        let patience = match driver {
            Driver::Virtio => DISK_PATIENCE,
            Driver::Nvme | Driver::Stick => PATIENCE,
        };
        if self.wait_for(Program::Disk, patience) {
            self.disk.failures = 0;
        } else if self.number(Program::Disk).is_some() {
            let name = self.name_of(Program::Disk);
            self.note(&format!("ERROR {name} does not answer"));
        }
        Ok(())
    }

    /// Returns whether the driver of the used disk has ended because there is another disk now, or
    /// other partitions. Then it stays stopped.
    pub(crate) fn has_disk_changed(&self, ending: Ending) -> bool {
        let code = NOT_FOR_HYLE;
        self.disk.driver() == Driver::Nvme && ending == (Ending::Exited { code })
    }

    /// Resets the disk, so that the RAM of all its former drivers is free again.
    ///
    /// The program for that has 30 seconds. If it hangs, that is a reset that has failed.
    fn reset_disk(&mut self, place: Place) -> Result<(), Problem> {
        let is_limited = self.devices.has_limit(place);
        let is_reset = self.reset_device(Program::Disk, place, &reset_settings(), PATIENCE)?;
        // Otherwise the program was stopped with `pci`, and the next round tries it again.
        if !is_reset.ok_or(Failure::Error(Error::Gone))? {
            self.note_failed_reset(is_limited);
        }
        self.take_back(place)?;
        Ok(())
    }

    /// Notes that a reset has failed. The RAM of a disk that is limited is free all the same.
    fn note_failed_reset(&mut self, is_limited: bool) {
        self.note(if is_limited {
            "ERROR the disk cannot be reset"
        } else {
            "ERROR the disk cannot be reset, so the RAM of its last driver stays unused"
        });
    }

    /// Gives the disk to a new driver.
    pub(crate) fn hand_over_disk(&mut self, driver: ProgramNumber) -> Result<(), Failure> {
        let found = self.disk.found.as_ref().ok_or(Failure::Malformed)?;
        let (place, areas) = (found.place, found.areas.clone());
        let is_limited = self.hand_over(driver, place, &areas)?;
        if !is_limited && !self.disk.has_warned {
            self.disk.has_warned = true;
            self.note("WARN the disk can write to all RAM, so trust its driver like the kernel");
        }
        Ok(())
    }
}

/// The settings of a driver that only resets its disk.
fn reset_settings() -> Vec<String> {
    Vec::from([String::from("reset=yes")])
}
