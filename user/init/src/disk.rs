//! Finding the disk and starting its driver, also after a crash. `docs/spec/init.md` says how,
//! and [`search`](crate::search) decides which disk it is.
//!
//! **RAM that a device has used is dangerous.** The device can still write into it when its
//! driver has ended. So the root program keeps it, until `init` has seen that a reset has worked
//! and says that the device is off. With an IOMMU, the root program takes this RAM from the
//! device. Then the reset is only for the next driver, which must not get old answers. `init`
//! still says it, also after a failed reset, so that the root program can forget the driver.
//!
//! **If `pci` ends during the search, the search begins again.** First, the new `pci` helps to
//! reset the disk whose driver was stopped. [`Init::forget`] is the only place that ends a search
//! for this reason, so it does not matter what `init` does when it notices the end.
//!
//! **During the search, no end of a driver counts as a crash.** [`Init::run_driver`] waits for
//! it. As soon as a driver serves, it is a program like the others.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem;

use partitions::Id;
use protocol::memory::{DeviceAddress, DeviceRange, PAGE_SIZE};
use protocol::pci::{AREAS, Answer, Device, Place, Request};
use protocol::programs::Ending;
use protocol::{Error, Failure, ProgramNumber};
use runtime::root::RootCalls;
use settings::DiskPartition;

use crate::plan::{Driver, Program};
use crate::search::{End, Finder, How, NOT_FOR_HYLE, Search, Step};
use crate::{DISK_PATIENCE, Init, PATIENCE, PAUSE, Problem, System, describe};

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

/// A driver whose RAM the root program still keeps.
#[derive(Clone, Copy, Debug)]
struct Past {
    /// Where its disk is.
    place: Place,
    /// Its number.
    number: ProgramNumber,
    /// Whether the device could reach only its RAM. Then that is free as soon as it has ended.
    is_limited: bool,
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
    /// Whether `pci` has handed the disk over to the last driver, and not taken it back.
    is_handed_over: bool,
    /// All drivers whose RAM the root program still keeps, with the present one at the end.
    drivers: Vec<Past>,
    /// Whether `init` has said that a driver must be trusted.
    has_warned: bool,
    /// Whether [`Init::run_driver`] waits for the driver, and how that has ended.
    pub(crate) trial: Option<Option<Ending>>,
    /// How often `init` has tried to start `nvme` again since it has offered its service.
    failures: u32,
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
            is_handed_over: false,
            drivers: Vec::new(),
            has_warned: false,
            trial: None,
            failures: 0,
        }
    }

    /// Returns which driver is used or tried.
    pub(crate) fn driver(&self) -> Driver {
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

    /// Returns whether the last program that got a disk can only reach its own RAM with that.
    pub(crate) fn is_limited(&self) -> bool {
        self.drivers.last().is_some_and(|driver| driver.is_limited)
    }

    /// Returns whether an IOMMU limits the disk in this place, as far as its drivers show it.
    fn has_limit(&self, place: Place) -> bool {
        let mut drivers = self.drivers.iter();
        drivers.any(|driver| driver.place == place && driver.is_limited)
    }

    /// Returns whether the disk in this place has had a driver whose RAM is not free yet.
    fn had_driver(&self, place: Place) -> bool {
        self.drivers.iter().any(|driver| driver.place == place)
    }

    /// Forgets which disk was tried, because `pci` has ended. After the search, this changes
    /// nothing: the disk stays the same until the computer stops.
    pub(crate) fn pci_has_ended(&mut self) {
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
        let tried = tried.filter(|place| self.had_driver(*place));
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
                    let is_limited = self.disk.has_limit(place);
                    if let Some(search) = &mut self.disk.search {
                        search.run_ended(end, is_limited);
                    }
                    if end == End::Serves {
                        return Ok(());
                    }
                }
                Step::TakeBack { place, is_off } => {
                    // Without `pci`, the search begins again.
                    let _ = self.take_back_disk(place);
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
        let _ = self.take_back_disk(place);
        let end = self.try_disk(place, How::Reset);
        if !self.is_still_there(Program::Pci) {
            return false;
        }
        if end == End::Ended(0) || self.disk.has_limit(place) {
            self.free_drivers(place);
        }
        let _ = self.take_back_disk(place);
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

    /// Returns the first device from this place on.
    fn next_device(&self, from: Place) -> Result<Option<Device>, Failure> {
        match self.ask_pci(&Request::NextDevice { from })? {
            Answer::NextDevice(device) => Ok(device),
            _ => Err(Failure::Malformed),
        }
    }

    /// Runs `nvme` for a disk of the search, and notes what has come of it.
    fn try_disk(&mut self, place: Place, how: How) -> End {
        let before = self.disk.drivers.len();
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
        let end = result.unwrap_or(if self.disk.drivers.len() > before {
            End::Failed
        } else {
            End::NotStarted
        });
        if how == How::Reset && end != End::Ended(0) {
            self.note_failed_reset(place);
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

    /// Starts a driver for the present disk, and waits until it ends, for 30 seconds at most. If it
    /// serves, it also returns as soon as the service is there. In every other case, nothing is
    /// left of the driver but its RAM.
    ///
    /// # Errors
    /// If the driver cannot be started. Then the device knows nothing of it, and its RAM is free.
    /// Or if nobody would hear of its end. Then it was stopped, but can have used the device, so
    /// it stays in the list of drivers.
    fn run_driver(&mut self, how: How) -> Result<End, Problem> {
        let settings = match how {
            How::Look => {
                let mut settings = self.settings(Program::Disk)?;
                settings.push(String::from("look=yes"));
                settings
            }
            How::Serve => self.settings(Program::Disk)?,
            How::Reset => Vec::from([String::from("reset=yes")]),
        };
        let before = self.disk.drivers.len();
        let number = match self.launch(Program::Disk, &settings) {
            Ok(number) => number,
            Err(problem) => {
                if self.disk.is_handed_over
                    && let Some(place) = self.disk.found.as_ref().map(|found| found.place)
                {
                    let _ = self.take_back_disk(place);
                }
                for driver in self.disk.drivers.split_off(before) {
                    self.say_it_is_off(driver.number);
                }
                return Err(problem);
            }
        };
        if let Some(state) = self.state_mut(Program::Disk) {
            state.number = Some(number);
        }
        self.disk.trial = Some(None);
        let end = self.wait_for_trial(number, how);
        self.disk.trial = None;
        end.map_err(Problem::from)
    }

    /// Waits for the driver that [`run_driver`](Self::run_driver) has started.
    fn wait_for_trial(&mut self, number: ProgramNumber, how: How) -> Result<End, Failure> {
        if let Err(failure) = self.root.watch(number) {
            // It has ended already, or nobody would hear of its end.
            let _ = self.root.stop(number);
            let ending = self.root.wait(number);
            self.forget(Program::Disk, number);
            return match ending {
                Ok(Ending::Stopped) | Err(_) => Err(failure),
                Ok(ending) => Ok(self.end_of(ending)),
            };
        }
        self.settle_for(Program::Disk);
        let end = self.system.milliseconds().saturating_add(PATIENCE);
        loop {
            self.look_who_has_ended();
            if let Some(Some(ending)) = self.disk.trial {
                return Ok(self.end_of(ending));
            }
            if self.number(Program::Disk).is_none() {
                // It was stopped, because `pci` has ended.
                return Ok(End::Failed);
            }
            if how == How::Serve && self.answers(Program::Disk) {
                return Ok(End::Serves);
            }
            if self.system.milliseconds() >= end {
                self.stop(number);
                self.forget(Program::Disk, number);
                let name = self.name_of(Program::Disk);
                self.note(&format!("ERROR {name} does not answer, and was stopped"));
                return Ok(End::Failed);
            }
            let priority = self.priority(Program::Disk);
            self.system.pause(PAUSE, priority);
        }
    }

    /// Translates how a driver has ended, and notes a crash.
    fn end_of(&mut self, ending: Ending) -> End {
        if let Ending::Exited { code } = ending {
            return End::Ended(code);
        }
        let name = self.name_of(Program::Disk);
        self.note(&format!("{name} has {}", describe(ending)));
        End::Failed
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
        if self.disk.had_driver(place) {
            self.reset_disk(place)?;
        }
        self.start(Program::Disk)?;
        // `files` connects at once, or never.
        let patience = match driver {
            Driver::Virtio => DISK_PATIENCE,
            Driver::Nvme => PATIENCE,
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

    /// Returns the Pages with the registers of a device, in the order of their addresses. No two
    /// ranges have a Page in common.
    fn areas(&self, place: Place) -> Result<Vec<DeviceRange>, Failure> {
        let mut parts = Vec::new();
        for number in 0..AREAS {
            let Answer::Area { address, size } = self.ask_pci(&Request::Area { place, number })?
            else {
                return Err(Failure::Malformed);
            };
            if size > 0 {
                let end = address.checked_add(size).ok_or(Failure::Malformed)?;
                parts.push((address / PAGE_SIZE, end.div_ceil(PAGE_SIZE)));
            }
        }
        parts.sort_unstable();
        // Small areas can lie in one Page. The root program permits each Page only once.
        let mut joined: Vec<(u64, u64)> = Vec::new();
        for (first, end) in parts {
            match joined.last_mut() {
                Some((_, last)) if first < *last => *last = end.max(*last),
                _ => joined.push((first, end)),
            }
        }
        let range = |(first, end): (u64, u64)| {
            let address = DeviceAddress::new(first.checked_mul(PAGE_SIZE)?)?;
            DeviceRange::new(address, end.saturating_sub(first))
        };
        let ranges: Option<Vec<_>> = joined.into_iter().map(range).collect();
        ranges.ok_or(Failure::Malformed)
    }

    /// Resets the disk, so that the RAM of all its former drivers is free again. If the disk is
    /// limited, it has been free since their end. Then the root program only forgets them,
    /// whether or not the reset has worked. It knows at most 16 drivers at once.
    ///
    /// The program for that has 30 seconds. If it hangs, that is a reset that has failed.
    fn reset_disk(&mut self, place: Place) -> Result<(), Problem> {
        self.take_back_disk(place)?;
        let is_reset = self.run_driver(How::Reset)? == End::Ended(0);
        if self.number(Program::Pci).is_none() {
            // The program was stopped with `pci`, so the next round tries it again.
            return Err(Failure::Error(Error::Gone).into());
        }
        if !is_reset {
            self.note_failed_reset(place);
        }
        // Otherwise their RAM stays unused, until a later reset works.
        if is_reset || self.disk.has_limit(place) {
            self.free_drivers(place);
        }
        self.take_back_disk(place)?;
        Ok(())
    }

    /// Notes that a reset has failed.
    fn note_failed_reset(&mut self, place: Place) {
        self.note(if self.disk.has_limit(place) {
            "ERROR the disk cannot be reset"
        } else {
            "ERROR the disk cannot be reset, so the RAM of its last driver stays unused"
        });
    }

    /// Frees the RAM of all drivers that this disk has had.
    fn free_drivers(&mut self, place: Place) {
        let drivers = mem::take(&mut self.disk.drivers).into_iter();
        let (own, others) = drivers.partition(|driver| driver.place == place);
        self.disk.drivers = others;
        let own: Vec<_> = own;
        for driver in own {
            self.say_it_is_off(driver.number);
        }
    }

    /// Tells the root program that the device of this driver writes to no RAM any more.
    fn say_it_is_off(&self, driver: ProgramNumber) {
        // It fails only if the driver never had the device.
        let _ = self.root.device_is_off(driver);
    }

    /// Has the disk switched off.
    fn take_back_disk(&mut self, place: Place) -> Result<(), Failure> {
        self.disk.is_handed_over = false;
        self.ask_pci(&Request::TakeBack { place }).map(drop)
    }

    /// Gives the disk to a new driver.
    pub(crate) fn hand_over_disk(&mut self, driver: ProgramNumber) -> Result<(), Failure> {
        self.disk.is_handed_over = false;
        let found = self.disk.found.as_ref().ok_or(Failure::Malformed)?;
        let place = found.place;
        for area in &found.areas {
            self.root.give_memory(driver, *area)?;
        }
        let is_limited = self.root.give_device(driver, place)?;
        self.disk.drivers.push(Past {
            place,
            number: driver,
            is_limited,
        });
        if !is_limited && !self.disk.has_warned {
            self.disk.has_warned = true;
            self.note("WARN the disk can write to all RAM, so trust its driver like the kernel");
        }
        let request = Request::HandOver {
            place,
            program: driver,
        };
        self.ask_pci(&request)?;
        self.disk.is_handed_over = true;
        Ok(())
    }

    /// Sends a request to `pci`.
    fn ask_pci(&self, request: &Request) -> Result<Answer, Failure> {
        self.link(Program::Pci)?.ask(request)
    }
}
