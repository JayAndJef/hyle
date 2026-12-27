//! What the drivers of the disk and of the USB controllers have in common: how they get their
//! devices, and what must happen after their end. `docs/spec/init.md` says what is different, and
//! that is in [`disk`](crate::disk) and [`usb`](crate::usb).
//!
//! **RAM that a device has used is dangerous.** The device can still write into it when its
//! driver has ended. So the root program keeps it, until `init` has seen that a reset has worked
//! and says that the device is off. With an IOMMU, the root program takes this RAM from the
//! device. Then the reset is only for the next driver, which must not get old answers. `init`
//! still says it, also after a failed reset, so that the root program can forget the driver. It
//! knows at most 32 at once.
//!
//! **Some drivers run only for a while,** to look at a device or to reset it. `init` waits for
//! them in [`Init::try_driver`]. Their ends do not count as crashes.

use alloc::string::String;
use alloc::vec::Vec;
use core::mem;

use protocol::memory::{DeviceAddress, DeviceRange, PAGE_SIZE};
use protocol::pci::{AREAS, Answer, Device, Place, Request};
use protocol::programs::Ending;
use protocol::{Failure, ProgramNumber};
use runtime::root::RootCalls;

use crate::plan::Program;
use crate::search::End;
use crate::{Init, PAUSE, Problem, System, describe};

/// A driver that the root program still knows, because it may keep its RAM.
#[derive(Clone, Copy, Debug)]
struct Past {
    /// Where its device is.
    place: Place,
    /// Its number.
    number: ProgramNumber,
    /// Whether the device could reach only its RAM. Then that is free as soon as it has ended.
    is_limited: bool,
    /// Whether `pci` has handed the device over to it, and not taken it back.
    is_handed_over: bool,
}

/// A driver for which [`Init::try_driver`] waits.
#[derive(Debug)]
struct Trial {
    /// Which one it is.
    program: Program,
    /// How it has ended, as soon as `init` has heard of that.
    ending: Option<Ending>,
}

/// What `init` knows about all drivers of devices.
#[derive(Debug, Default)]
pub(crate) struct Devices {
    /// All drivers that the root program still knows, in the order in which they were started.
    drivers: Vec<Past>,
    /// The driver that runs only for a while.
    trial: Option<Trial>,
    /// Whether the last one of these was stopped early, so that `pci` or the disk comes first.
    is_interrupted: bool,
    /// The devices that nobody uses any more, but that `pci` could not switch off, because it had
    /// ended.
    left_on: Vec<Place>,
}

impl Devices {
    /// Returns whether the last program that got a device can only reach its own RAM with that.
    pub(crate) fn is_limited(&self) -> bool {
        self.drivers.last().is_some_and(|driver| driver.is_limited)
    }

    /// Returns all drivers of the device in this place.
    fn of(&self, place: Place) -> impl Iterator<Item = &Past> {
        let drivers = self.drivers.iter();
        drivers.filter(move |driver| driver.place == place)
    }

    /// Returns whether an IOMMU limits the device in this place, as far as its drivers show it.
    pub(crate) fn has_limit(&self, place: Place) -> bool {
        self.of(place).any(|driver| driver.is_limited)
    }

    /// Returns how many drivers of this device the root program still knows.
    pub(crate) fn drivers_of(&self, place: Place) -> usize {
        self.of(place).count()
    }

    /// Returns how many drivers it knows in all.
    pub(crate) const fn count(&self) -> usize {
        self.drivers.len()
    }

    /// Notes how a program has ended, if [`Init::try_driver`] waits for it. Returns whether that
    /// is so.
    pub(crate) fn note_trial(&mut self, program: Program, ending: Ending) -> bool {
        let trial = self.trial.as_mut().filter(|trial| trial.program == program);
        let is_trial = trial.is_some();
        if let Some(trial) = trial {
            trial.ending = Some(ending);
        }
        is_trial
    }
}

impl<S: System, C: RootCalls> Init<'_, S, C> {
    /// Returns the first device from this place on.
    pub(crate) fn next_device(&self, from: Place) -> Result<Option<Device>, Failure> {
        match self.ask_pci(&Request::NextDevice { from })? {
            Answer::NextDevice(device) => Ok(device),
            _ => Err(Failure::Malformed),
        }
    }

    /// Returns the Pages with the registers of a device, in the order of their addresses. No two
    /// ranges have a Page in common. Nobody may use the device meanwhile.
    pub(crate) fn areas(&self, place: Place) -> Result<Vec<DeviceRange>, Failure> {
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

    /// Gives a device with these registers to a new driver. Returns whether the device can reach
    /// only the RAM of this driver.
    pub(crate) fn hand_over(
        &mut self,
        driver: ProgramNumber,
        place: Place,
        areas: &[DeviceRange],
    ) -> Result<bool, Failure> {
        for area in areas {
            self.root.give_memory(driver, *area)?;
        }
        let is_limited = self.root.give_device(driver, place)?;
        self.devices.drivers.push(Past {
            place,
            number: driver,
            is_limited,
            is_handed_over: false,
        });
        let request = Request::HandOver {
            place,
            program: driver,
        };
        self.ask_pci(&request)?;
        if let Some(driver) = self.devices.drivers.last_mut() {
            driver.is_handed_over = true;
        }
        Ok(is_limited)
    }

    /// Has a device switched off.
    pub(crate) fn take_back(&mut self, place: Place) -> Result<(), Failure> {
        for driver in &mut self.devices.drivers {
            driver.is_handed_over &= driver.place != place;
        }
        self.ask_pci(&Request::TakeBack { place }).map(drop)
    }

    /// Has a device switched off that Hyle does not use any more. If `pci` has ended, the next one
    /// does it.
    pub(crate) fn take_back_for_good(&mut self, place: Place) {
        if self.take_back(place).is_err() {
            self.devices.left_on.push(place);
        }
    }

    /// Lets a new `pci` switch off what the old one could not. If it does not answer yet, the next
    /// step tries it again.
    pub(crate) fn take_back_rest(&mut self) {
        if self.devices.left_on.is_empty() || self.number(Program::Pci).is_none() {
            return;
        }
        self.settle_for(Program::Pci);
        for place in mem::take(&mut self.devices.left_on) {
            self.take_back_for_good(place);
        }
    }

    /// Frees the RAM of all drivers that this device has had.
    pub(crate) fn free_drivers(&mut self, place: Place) {
        let drivers = mem::take(&mut self.devices.drivers).into_iter();
        let (own, others) = drivers.partition(|driver| driver.place == place);
        self.devices.drivers = others;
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

    /// Lets a driver begin with these settings. If that is not possible, the device knows nothing
    /// of it, so its RAM is free at once.
    pub(crate) fn launch_driver(
        &mut self,
        program: Program,
        settings: &[String],
    ) -> Result<ProgramNumber, Problem> {
        let before = self.devices.count();
        let number = self.launch(program, settings);
        if number.is_err() {
            for driver in self.devices.drivers.split_off(before) {
                if driver.is_handed_over {
                    let place = driver.place;
                    let _ = self.ask_pci(&Request::TakeBack { place });
                }
                self.say_it_is_off(driver.number);
            }
        }
        number
    }

    /// Asks to hear of the end of a new driver. If it has ended already, this returns how. Then
    /// nothing is left of it but its RAM.
    ///
    /// # Errors
    /// If nobody would hear of its end. Then it was stopped, but can have used the device.
    pub(crate) fn watch_driver(
        &mut self,
        program: Program,
        number: ProgramNumber,
    ) -> Result<Option<Ending>, Failure> {
        let Err(failure) = self.root.watch(number) else {
            return Ok(None);
        };
        let _ = self.root.stop(number);
        let ending = self.root.wait(number);
        self.forget(program, number);
        match ending {
            Ok(Ending::Stopped) | Err(_) => Err(failure),
            Ok(ending) => Ok(Some(ending)),
        }
    }

    /// Starts a driver, and waits until it ends, for so many thousandths of a second at most. With
    /// `may_serve`, it also returns as soon as the service is there. In every other case, nothing
    /// is left of the driver but its RAM.
    ///
    /// # Errors
    /// If the driver cannot be started. Then the device knows nothing of it, and its RAM is free.
    /// Or if nobody would hear of its end. Then it was stopped, but can have used the device, so
    /// it stays in the list of drivers.
    pub(crate) fn try_driver(
        &mut self,
        program: Program,
        settings: &[String],
        may_serve: bool,
        patience: u64,
    ) -> Result<End, Problem> {
        let number = self.launch_driver(program, settings)?;
        if let Some(state) = self.state_mut(program) {
            state.number = Some(number);
        }
        self.devices.is_interrupted = false;
        self.devices.trial = Some(Trial {
            program,
            ending: None,
        });
        let end = self.wait_for_trial(program, number, may_serve, patience);
        self.devices.trial = None;
        end.map_err(Problem::from)
    }

    /// Waits for the driver that [`try_driver`](Self::try_driver) has started.
    fn wait_for_trial(
        &mut self,
        program: Program,
        number: ProgramNumber,
        may_serve: bool,
        patience: u64,
    ) -> Result<End, Failure> {
        if let Some(ending) = self.watch_driver(program, number)? {
            return Ok(self.end_of(program, ending));
        }
        self.settle_for(program);
        let end = self.system.milliseconds().saturating_add(patience);
        loop {
            self.look_who_has_ended();
            if let Some(ending) = self.devices.trial.as_ref().and_then(|trial| trial.ending) {
                return Ok(self.end_of(program, ending));
            }
            if self.number(program).is_none() {
                // It was stopped, because `pci` has ended.
                self.devices.is_interrupted = true;
                return Ok(End::Failed);
            }
            if may_serve && self.answers(program) {
                return Ok(End::Serves);
            }
            let is_late = self.system.milliseconds() >= end;
            if is_late || self.must_wait_for_disk(program) {
                self.stop(number);
                self.forget(program, number);
                self.devices.is_interrupted = !is_late;
                if is_late {
                    let name = self.name_of(program);
                    self.note(&alloc::format!(
                        "ERROR {name} does not answer, and was stopped"
                    ));
                }
                return Ok(End::Failed);
            }
            let priority = self.priority(program);
            self.system.pause(PAUSE, priority);
        }
    }

    /// Returns whether the driver of the disk has ended and must be started again first.
    pub(crate) fn must_wait_for_disk(&self, program: Program) -> bool {
        let disk = Program::Disk;
        program != disk && self.number(disk).is_none() && !self.is_given_up(disk)
    }

    /// Translates how a driver has ended, and notes a crash.
    fn end_of(&mut self, program: Program, ending: Ending) -> End {
        if let Ending::Exited { code } = ending {
            return End::Ended(code);
        }
        let name = self.name_of(program);
        self.note(&alloc::format!("{name} has {}", describe(ending)));
        End::Failed
    }

    /// Resets a device after the end of its driver, and frees the RAM of all its former drivers.
    /// If the device is limited, that has been free since their end, and the root program only
    /// forgets them, whether or not the reset has worked.
    ///
    /// Returns whether it has worked, or `None` if a server has ended that comes first. Then the
    /// reset is still due. In the other cases, the device must be [taken back](Self::take_back)
    /// once more.
    ///
    /// If `pci` ends right after the reset, only a failure at a USB controller counts, because that
    /// is the end of its driver. Another reset does no harm in the other cases.
    pub(crate) fn reset_device(
        &mut self,
        program: Program,
        place: Place,
        settings: &[String],
        patience: u64,
    ) -> Result<Option<bool>, Problem> {
        self.take_back(place)?;
        let is_reset = self.try_driver(program, settings, false, patience)? == End::Ended(0);
        let is_final = !is_reset && program != Program::Disk;
        let is_lost = !is_final && self.number(Program::Pci).is_none();
        if self.devices.is_interrupted || is_lost {
            return Ok(None);
        }
        // Otherwise their RAM stays unused, until a later reset works.
        if is_reset || self.devices.has_limit(place) {
            self.free_drivers(place);
        }
        Ok(Some(is_reset))
    }

    /// Sends a request to `pci`.
    fn ask_pci(&self, request: &Request) -> Result<Answer, Failure> {
        self.link(Program::Pci)?.ask(request)
    }
}
