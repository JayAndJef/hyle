//! Finding the USB controllers and starting their drivers, also after a crash, and the server for
//! sticks if there is a controller. `docs/spec/init.md` says how.
//!
//! **Nothing waits for these drivers,** and none of them can keep the others or the shells from
//! starting. Only a reset holds `init` up, for 10 seconds at most. If the driver of the disk ends
//! meanwhile, `init` stops the reset, and begins with it again later. While `init` looks for `/home`
//! on a stick, it resets nothing, see [`home_stick`](crate::home_stick).
//!
//! **The list of controllers never changes** after `pci` has named all of them. So each driver
//! keeps its number and its interrupt.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use protocol::ProgramNumber;
use protocol::memory::DeviceRange;
use protocol::pci::Place;
use protocol::programs::Ending;
use protocol::{Error, Failure};
use runtime::root::RootCalls;

use crate::network::is_card;
use crate::plan::{Program, UsbNumber};
use crate::{Init, Problem, System};

/// The class of a USB controller with xHCI.
const CONTROLLER: u32 = 0x0c_0330;

/// The classes of the older USB controllers: UHCI, OHCI and EHCI.
const OLDER_CONTROLLERS: [u32; 3] = [0x0c_0300, 0x0c_0310, 0x0c_0320];

/// How many thousandths of a second a reset can take.
const RESET_PATIENCE: u64 = 10_000;

/// The code of a driver that cannot use its controller, and has never switched it on.
const NOT_USABLE: u64 = 2;

/// A controller that Hyle uses.
#[derive(Debug)]
struct Controller {
    /// Where it is.
    place: Place,
    /// The memory with its registers, as soon as `init` has asked for it.
    areas: Option<Vec<DeviceRange>>,
    /// Whether its driver has said that it cannot use it.
    is_useless: bool,
    /// Whether `init` has said that its driver must be trusted.
    has_warned: bool,
    /// Whether `init` has tried to start a driver for it.
    had_driver: bool,
    /// Whether its present driver offers sticks to `stick-disk` first.
    asks_stick_disk: bool,
}

/// What `init` knows about the USB controllers.
#[derive(Debug, Default)]
pub(crate) struct Usb {
    /// Those that Hyle uses, in the order of their places. `None` until `pci` has named all
    /// devices.
    controllers: Option<Vec<Controller>>,
    /// There are more, and nobody looks at those.
    leaves_others: bool,
    /// How many there are of a kind for which Hyle has no driver.
    older: u32,
}

impl Usb {
    /// Returns whether `pci` has named all devices. From then on, `init` also knows the network card.
    pub(crate) const fn is_known(&self) -> bool {
        self.controllers.is_some()
    }

    /// Returns how many controllers Hyle uses.
    pub(crate) fn count(&self) -> usize {
        self.controllers.as_ref().map_or(0, Vec::len)
    }

    /// Returns whether there are controllers that Hyle does not use.
    pub(crate) const fn leaves_others(&self) -> bool {
        self.leaves_others
    }

    /// Returns how many controllers there are of a kind for which Hyle has no driver.
    pub(crate) const fn older(&self) -> u32 {
        self.older
    }

    /// Returns whether this driver offers sticks to `stick-disk` first.
    pub(crate) fn asks_stick_disk(&self, number: UsbNumber) -> bool {
        let controllers = self.controllers.as_deref().unwrap_or_default();
        let controller = controllers.get(number.index());
        controller.is_some_and(|controller| controller.asks_stick_disk)
    }

    /// Returns the controller of a driver.
    fn controller(&mut self, number: UsbNumber) -> Option<&mut Controller> {
        self.controllers.as_mut()?.get_mut(number.index())
    }

    /// Notes how a driver has ended. Returns whether it counts as a crash.
    pub(crate) fn note_end(&mut self, number: UsbNumber, ending: Ending) -> bool {
        let code = NOT_USABLE;
        let is_useless = ending == (Ending::Exited { code });
        if let Some(controller) = self.controller(number) {
            controller.is_useless |= is_useless;
        }
        !is_useless
    }
}

impl<S: System, C: RootCalls> Init<'_, S, C> {
    /// Finds out which controllers there are, and which network card, if `init` does not know it yet.
    /// Returns `false` if the next round must try it again.
    pub(crate) fn know_controllers(&mut self) -> bool {
        let first = Program::Usb(UsbNumber::FIRST);
        // Otherwise `pci` or the first driver is given up, and there never is a list.
        let can_look = self.number(Program::Pci).is_some() && !self.is_given_up(first);
        if self.usb.controllers.is_none() && can_look {
            if !self.await_all(&[Program::Pci]) {
                return false;
            }
            match self.find_controllers() {
                Ok(controllers) => self.usb.controllers = Some(controllers),
                Err(failure) => {
                    // `stick` has no part in this.
                    let name = self.name_of(first);
                    self.note(&format!(
                        "ERROR cannot start {name}: {}",
                        Problem::from(failure)
                    ));
                    self.look_who_has_ended();
                    if self.number(Program::Pci).is_some() {
                        self.count_crash(first);
                    }
                    self.has_lost = true;
                    return false;
                }
            }
        }
        true
    }

    /// Starts the server for sticks, if Hyle uses a USB controller. It comes before their drivers,
    /// so `init` looks for the controllers here, unless it has done so for `/home`.
    ///
    /// If that is not possible, it returns early, and the next round tries it again.
    pub(crate) fn start_stick(&mut self) -> Result<(), Problem> {
        if !self.know_controllers() {
            return Ok(());
        }
        let program = Program::Stick;
        if self.usb.count() == 0 {
            self.give_up(program);
            return Ok(());
        }
        if self.archive.file(program.file()).is_none() {
            self.note(&format!("ERROR cannot start stick: {}", Problem::NoFile));
            self.give_up(program);
            return Ok(());
        }
        self.start(program)
    }

    /// Returns whether this driver must wait until everything else runs, because `init` looks for a
    /// stick or did so a moment ago.
    ///
    /// During the search, no driver is started a second time. After it, `files` comes before every
    /// reset. A driver that has never begun needs none.
    pub(crate) fn postpones(&self, program: Program) -> bool {
        let Program::Usb(number) = program else {
            return false;
        };
        let controllers = self.usb.controllers.as_deref().unwrap_or_default();
        let Some(controller) = controllers.get(number.index()) else {
            return false;
        };
        let needs_reset = self.devices.drivers_of(controller.place) > 0;
        let is_looking = self.disk.stick.is_looking();
        (is_looking && controller.had_driver) || (self.disk.is_stick_first && needs_reset)
    }

    /// Starts the driver of a USB controller. If there was one before, the controller is reset
    /// first. Without a controller for this number, it only notes that.
    ///
    /// If another program ends meanwhile that comes first, it returns early, and the next call
    /// goes on.
    pub(crate) fn start_usb(&mut self, number: UsbNumber) -> Result<(), Problem> {
        let program = Program::Usb(number);
        let is_looking = self.disk.stick.is_looking();
        // There is no list if the first driver was given up before that.
        let Some(controller) = self.usb.controller(number) else {
            self.give_up(program);
            return Ok(());
        };
        // Only the first one: `stick-disk` does not count on a second one.
        controller.asks_stick_disk = is_looking && !controller.had_driver;
        controller.had_driver = true;
        let (place, is_useless) = (controller.place, controller.is_useless);
        let name = self.name_of(program);
        let drivers = self.devices.drivers_of(place);
        if is_useless && drivers == 1 {
            // This driver has never switched the controller on, and no other one was there since
            // the last reset.
            self.take_back(place)?;
            self.free_drivers(place);
        } else if drivers > 0 && !self.reset_controller(program, place)? {
            return Ok(());
        }
        if is_useless {
            self.note(&format!(
                "ERROR {name} cannot use the USB controller {place}, and is not started again"
            ));
            self.give_up(program);
            return Ok(());
        }
        if self.has_lost {
            // Somebody has ended during a reset that has worked all the same. The disk comes
            // first, and this driver follows without another reset.
            return Ok(());
        }

        if let Some(controller) = self.usb.controller(number)
            && controller.areas.is_none()
        {
            let areas = self.areas(place)?;
            if let Some(controller) = self.usb.controller(number) {
                controller.areas = Some(areas);
            }
        }
        let settings = self.settings(program)?;
        let driver = self.launch_driver(program, &settings)?;
        if self.usb.asks_stick_disk(number) {
            // Giving it the device can have taken a while.
            let now = self.system.milliseconds();
            self.disk.stick.wait_from(now);
        }
        if let Some(state) = self.state_mut(program) {
            state.number = Some(driver);
        }
        if let Some(ending) = self.watch_driver(program, driver)? {
            self.has_lost = true;
            self.note_end(program, ending);
        }
        Ok(())
    }

    /// Returns how many controllers Hyle can use, because it has an interrupt for each.
    fn most_controllers(&self) -> usize {
        let entry = self.resources(Program::Usb(UsbNumber::FIRST));
        entry.map_or(0, |entry| entry.interrupts.numbers().count())
    }

    /// Returns whether Hyle would use a USB controller, if there is one.
    pub(crate) fn can_use_usb(&self) -> bool {
        let file = Program::Usb(UsbNumber::FIRST).file();
        self.most_controllers() > 0 && self.archive.file(file).is_some()
    }

    /// Asks `pci` for all USB controllers, and returns those that Hyle uses. The log says if there
    /// are others. Without a driver in the archive, Hyle uses none, and they stay as they are.
    ///
    /// It also chooses the network card, so that nobody has to ask `pci` again.
    fn find_controllers(&mut self) -> Result<Vec<Controller>, Failure> {
        let most = self.most_controllers();
        let mut controllers = Vec::new();
        let mut others: u32 = 0;
        let mut older: u32 = 0;
        let mut cards = Vec::new();
        let mut from = Some(Place(0));
        while let Some(place) = from {
            let Some(device) = self.next_device(place)? else {
                break;
            };
            if is_card(&device) {
                cards.push(device.place);
            } else if OLDER_CONTROLLERS.contains(&device.class) {
                older = older.saturating_add(1);
            } else if device.class != CONTROLLER {
                // Nothing that `init` starts here.
            } else if controllers.len() < most {
                controllers.push(Controller {
                    place: device.place,
                    areas: None,
                    is_useless: false,
                    has_warned: false,
                    had_driver: false,
                    asks_stick_disk: false,
                });
            } else {
                others = others.saturating_add(1);
            }
            from = device.place.0.checked_add(1).map(Place);
        }
        self.choose_card(&cards);
        self.usb.leaves_others = others > 0;
        self.usb.older = older;
        if others > 0 {
            self.note(&format!(
                "USB controllers without a driver, because usb.interrupts has no number for them: \
                 {others}"
            ));
        }
        if !controllers.is_empty() && !self.can_use_usb() {
            self.note(&format!(
                "ERROR cannot start a driver for USB: {}",
                Problem::NoFile
            ));
            controllers.clear();
        }
        Ok(controllers)
    }

    /// Resets a controller after the end of its driver. Returns whether that has worked. If not,
    /// its driver stays stopped until the computer restarts. If something has ended that comes
    /// first, the reset is still due.
    fn reset_controller(&mut self, program: Program, place: Place) -> Result<bool, Problem> {
        let is_limited = self.devices.has_limit(place);
        let mut settings = self.settings(program)?;
        settings.push(String::from("reset=yes"));
        let is_reset = self.reset_device(program, place, &settings, RESET_PATIENCE)?;
        let Some(is_reset) = is_reset else {
            return Ok(false);
        };
        if !is_reset {
            let name = self.name_of(program);
            let ram = if is_limited {
                ""
            } else {
                ", and the RAM of its driver stays unused"
            };
            self.note(&format!(
                "ERROR the USB controller {place} cannot be reset, so {name} is not started \
                 again{ram}"
            ));
            self.give_up(program);
            // Only so that it is off. Nothing else can be done if this fails.
            let _ = self.take_back(place);
            return Ok(false);
        }
        self.take_back(place)?;
        Ok(true)
    }

    /// Gives a controller to its new driver.
    pub(crate) fn hand_over_controller(
        &mut self,
        number: UsbNumber,
        driver: ProgramNumber,
    ) -> Result<(), Failure> {
        let controller = self.usb.controller(number).ok_or(Error::NotFound)?;
        let place = controller.place;
        let areas = controller.areas.clone().ok_or(Error::NotFound)?;
        let is_limited = self.hand_over(driver, place, &areas)?;
        if !is_limited
            && let Some(controller) = self.usb.controller(number)
            && !controller.has_warned
        {
            controller.has_warned = true;
            self.note(&format!(
                "WARN the USB controller {place} can write to all RAM, so trust its driver like \
                 the kernel"
            ));
        }
        Ok(())
    }
}
