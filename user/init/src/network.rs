//! Finding the network card, and starting the three programs for the network: `random`, `net` and
//! `virtio-net`. `docs/spec/init.md` says how. `random` also runs without a card if there are Unix
//! programs.
//!
//! **Nobody waits for the network.** The three come last, after the shells. What takes long here
//! is only waited for in [`Init::wait_for_network`], when everything else runs: a reset of the
//! card, and a `pci` that does not offer its service yet. As soon as another program ends, `init`
//! leaves that function, starts it again, and comes back. The reset goes on meanwhile. Only if `disk`
//! or `pci` has ended, `init` stops the reset and begins it again later, with the full time.
//!
//! ```text
//! virtio-net ends ──► take back ──► reset ──► take back ──► virtio-net again
//!                                     │ fails, or there are no random numbers
//!                                     └──► stays stopped until the computer restarts
//! ```
//!
//! **Which card is used never changes.** [`Init::know_controllers`] finds it together with the USB
//! controllers, before the first shell starts, because the time of a shell depends on it.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use protocol::memory::DeviceRange;
use protocol::pci::{Device, Place};
use protocol::programs::Ending;
use protocol::random::NO_SOURCE_CODE;
use protocol::{Error, Failure, ProgramNumber};
use runtime::root::RootCalls;

use crate::plan::Program;
use crate::{Init, PATIENCE, PAUSE, Problem, System};

/// The maker of all virtio devices.
const VIRTIO: u16 = 0x1af4;

/// The models that are network cards. The second one can also speak the older form of virtio.
const CARDS: [u16; 2] = [0x1041, 0x1000];

/// How many thousandths of a second a reset can take.
const RESET_PATIENCE: u64 = 10_000;

/// The code of a driver that cannot use its card, and has never switched it on.
const NOT_USABLE: u64 = 2;

/// The programs that the network needs.
const PROGRAMS: [Program; 3] = [Program::Random, Program::Net, Program::VirtioNet];

/// The class of all network cards, in the upper 8 of the 24 bits.
const CARD_CLASS: u32 = 2;

/// Which network cards the computer has, as `pci` names them one after the other.
#[derive(Debug, Default)]
pub(crate) struct Cards {
    /// Where those with a driver are.
    known: Vec<Place>,
    /// The first one without a driver.
    unknown: Option<Device>,
}

impl Cards {
    /// Notes a device if it is a network card. Returns whether Hyle has a driver for it.
    pub(crate) fn add(&mut self, device: &Device) -> bool {
        let is_known = device.maker == VIRTIO && CARDS.contains(&device.model);
        if is_known {
            self.known.push(device.place);
        } else if device.class >> 16 == CARD_CLASS {
            self.unknown.get_or_insert(*device);
        }
        is_known
    }
}

/// Returns whether a reset has worked that has ended like this.
fn has_worked(ending: Ending) -> bool {
    ending == (Ending::Exited { code: 0 })
}

/// A run of the driver that only resets the card.
#[derive(Debug)]
struct Reset {
    /// When it has taken too long.
    end: u64,
    /// How it has ended.
    ending: Option<Ending>,
}

/// The card that Hyle uses.
#[derive(Debug)]
struct Card {
    /// Where it is.
    place: Place,
    /// The memory with its registers, as soon as `init` has asked for it.
    areas: Option<Vec<DeviceRange>>,
    /// The reset that runs, or whose result nobody has looked at yet.
    reset: Option<Reset>,
    /// Whether the driver has said that it cannot use the card.
    is_useless: bool,
    /// Whether `init` has said that the driver must be trusted.
    has_warned: bool,
}

/// What `init` knows about the network.
#[derive(Debug, Default)]
pub(crate) struct Network {
    /// The card, if Hyle uses one.
    card: Option<Card>,
    /// Whether there are no random numbers, so that nothing for the network runs any more.
    is_over: bool,
    /// Until when the driver waits for the service of a new `pci`, if it does.
    pci_end: Option<u64>,
}

impl Network {
    /// Returns whether Hyle uses a network card. That stays the same from the first shell on.
    pub(crate) const fn has_card(&self) -> bool {
        self.card.is_some()
    }

    /// Notes how the driver has ended. Returns whether it counts as a crash.
    pub(crate) fn note_end(&mut self, ending: Ending) -> bool {
        let code = NOT_USABLE;
        let is_useless = ending == (Ending::Exited { code });
        if let Some(card) = &mut self.card {
            card.is_useless |= is_useless;
        }
        !is_useless
    }

    /// Notes how a reset has ended, if this is its program. Returns whether that is so. It is no
    /// crash then.
    pub(crate) fn note_reset(&mut self, program: Program, ending: Ending) -> bool {
        if program != Program::VirtioNet {
            return false;
        }
        let reset = self.card.as_mut().and_then(|card| card.reset.as_mut());
        let is_reset = reset.is_some();
        if let Some(reset) = reset {
            reset.ending = Some(ending);
        }
        is_reset
    }

    /// Forgets a reset, because `pci` has ended. It is due again as soon as there is a new one. Only
    /// one that has failed by itself stays, because that is the end of the driver.
    pub(crate) fn pci_has_ended(&mut self) {
        self.pci_end = None;
        if self.failed_reset().is_none()
            && let Some(card) = &mut self.card
        {
            card.reset = None;
        }
    }

    /// Returns where the card is, if its reset has failed and nobody has looked at that yet.
    fn failed_reset(&self) -> Option<Place> {
        let card = self.card.as_ref()?;
        let ending = card.reset.as_ref()?.ending?;
        (!has_worked(ending)).then_some(card.place)
    }

    /// Returns until when somebody has to wait, if that is so.
    fn end(&self) -> Option<u64> {
        let reset = self.card.as_ref().and_then(|card| card.reset.as_ref());
        reset.map(|reset| reset.end).or(self.pci_end)
    }

    /// Returns whether a reset runs, or has ended and nobody has looked at the result yet.
    fn is_resetting(&self) -> bool {
        self.card.as_ref().is_some_and(|card| card.reset.is_some())
    }

    /// Returns whether a reset has ended.
    fn is_reset_over(&self) -> bool {
        let reset = self.card.as_ref().and_then(|card| card.reset.as_ref());
        reset.is_some_and(|reset| reset.ending.is_some())
    }
}

impl<S: System, C: RootCalls> Init<'_, S, C> {
    /// Returns the first file that the archive lacks for the network.
    pub(crate) fn missing_network_file(&self) -> Option<&'static str> {
        let mut files = PROGRAMS.map(Program::file).into_iter();
        files.find(|file| self.archive.file(file).is_none())
    }

    /// Returns which of the programs for the network run, with a card or without one.
    pub(crate) fn network_programs(&self, has_card: bool) -> &'static [Program] {
        let has_random = self.archive.file(Program::Random.file()).is_some();
        if has_card {
            &PROGRAMS
        } else if self.has_unix_files() && has_random {
            &[Program::Random]
        } else {
            &[]
        }
    }

    /// Returns those that do not run. The shells get their time.
    pub(crate) fn missing_network_programs(&self) -> impl Iterator<Item = Program> {
        let running = self.network_programs(self.network.has_card());
        PROGRAMS.into_iter().filter(|one| !running.contains(one))
    }

    /// Chooses the first of these network cards with a driver. If there is none, the log says why.
    pub(crate) fn choose_card(&mut self, cards: &Cards) {
        if !self.uses_network {
            // The log says so already.
            return;
        }
        let [first, others @ ..] = &*cards.known else {
            self.note(&match cards.unknown {
                Some(card) => format!(
                    "there is no network, because Hyle has no driver for the network card \
                     {:04x}:{:04x} at {}",
                    card.maker, card.model, card.place
                ),
                None => String::from("there is no network card"),
            });
            return;
        };
        if let Some(missing) = self.missing_network_file() {
            self.note(&format!(
                "ERROR there is no network, because the archive has no file {missing}"
            ));
            return;
        }
        if !others.is_empty() {
            self.note(&format!(
                "network cards without a driver, because Hyle uses only one: {}",
                others.len()
            ));
        }
        self.network.card = Some(Card {
            place: *first,
            areas: None,
            reset: None,
            is_useless: false,
            has_warned: false,
        });
    }

    /// Starts `random` or `net`. If nobody needs it, this only notes that.
    pub(crate) fn start_for_network(&mut self, program: Program) -> Result<(), Problem> {
        let running = self.network_programs(self.network.has_card());
        if !running.contains(&program) {
            self.give_up(program);
            return Ok(());
        }
        let settings = self.settings(program)?;
        // `random` can end at once, and its code matters.
        if let Some(ending) = self.launch_and_watch(program, &settings)? {
            self.has_lost = true;
            self.note_end(program, ending);
        }
        Ok(())
    }

    /// Starts the driver of the card, or the next step on the way there. It never waits. If there is
    /// something to wait for, [`wait_for_network`](Self::wait_for_network) does so.
    pub(crate) fn start_card_driver(&mut self) -> Result<(), Problem> {
        let program = Program::VirtioNet;
        let Some(place) = self.network.card.as_ref().map(|card| card.place) else {
            self.give_up(program);
            return Ok(());
        };
        // `init` can have heard of a failed reset in this very round.
        self.end_card();
        if self.is_given_up(program) || !self.can_ask_pci() {
            return Ok(());
        }
        let card = self.network.card.as_mut();
        let ending = card.and_then(|card| card.reset.take()?.ending);
        let is_reset = ending.is_some_and(has_worked);
        let is_useless = self.network.card.as_ref().is_some_and(|one| one.is_useless);
        let drivers = self.devices.drivers_of(place);
        if is_reset {
            self.free_drivers(place);
            self.take_back(place)?;
        } else if is_useless && drivers == 1 {
            // This driver has never switched the card on, and no other one was there since the last
            // reset.
            self.take_back(place)?;
            self.free_drivers(place);
        } else if drivers > 0 {
            return self.begin_reset(place);
        }
        if is_useless {
            self.note(&format!(
                "ERROR virtio-net cannot use the network card {place}, and is not started again"
            ));
        }
        if is_useless || self.network.is_over {
            self.give_up(program);
            return Ok(());
        }

        let has_areas = |card: &Card| card.areas.is_some();
        if !self.network.card.as_ref().is_some_and(has_areas) {
            let areas = self.areas(place)?;
            if let Some(card) = &mut self.network.card {
                card.areas = Some(areas);
            }
        }
        let settings = self.settings(program)?;
        if let Some(ending) = self.launch_and_watch(program, &settings)? {
            self.has_lost = true;
            self.note_end(program, ending);
        }
        Ok(())
    }

    /// Returns whether `pci` offers its service. If it takes too long, `init` goes on all the same, as
    /// for every other server.
    fn can_ask_pci(&mut self) -> bool {
        let program = Program::Pci;
        let was_awaited = |init: &Self| init.state(program).is_some_and(|one| one.was_awaited);
        if !was_awaited(self) && !self.answers(program) {
            let now = self.system.milliseconds();
            let end = now.saturating_add(PATIENCE);
            if now < *self.network.pci_end.get_or_insert(end) {
                return false;
            }
            self.note("ERROR pci does not answer");
        }
        self.network.pci_end = None;
        if let Some(state) = self.state_mut(program) {
            state.was_awaited = true;
        }
        true
    }

    /// Starts a program with these settings. If it has ended already, this returns how.
    fn launch_and_watch(
        &mut self,
        program: Program,
        settings: &[String],
    ) -> Result<Option<Ending>, Problem> {
        let number = self.launch_driver(program, settings)?;
        if let Some(state) = self.state_mut(program) {
            state.number = Some(number);
        }
        Ok(self.watch_driver(program, number)?)
    }

    /// Lets the driver reset the card, without waiting for it.
    fn begin_reset(&mut self, place: Place) -> Result<(), Problem> {
        self.take_back(place)?;
        let program = Program::VirtioNet;
        let mut settings = self.settings(program)?;
        settings.push(String::from("reset=yes"));
        let ending = self.launch_and_watch(program, &settings)?;
        let end = self.system.milliseconds().saturating_add(RESET_PATIENCE);
        if let Some(card) = &mut self.network.card {
            card.reset = Some(Reset { end, ending });
        }
        Ok(())
    }

    /// Leaves the driver stopped until the computer restarts, if a reset has failed. This does not
    /// wait for `pci`, which can have ended too.
    pub(crate) fn end_card(&mut self) {
        let Some(place) = self.network.failed_reset() else {
            return;
        };
        if let Some(card) = &mut self.network.card {
            card.reset = None;
        }
        let ram = if self.devices.has_limit(place) {
            self.free_drivers(place);
            ""
        } else {
            // The card may still write into it.
            ", and the RAM of its driver stays unused"
        };
        self.note(&format!(
            "ERROR the network card {place} cannot be reset, so virtio-net is not started again{ram}"
        ));
        self.give_up(Program::VirtioNet);
        self.take_back_for_good(place);
    }

    /// Stops a reset if the disk must be started again. It is still due then, and has not failed.
    pub(crate) fn interrupt_reset(&mut self) {
        let program = Program::VirtioNet;
        if self.network.is_resetting()
            && self.must_wait_for_disk(program)
            && let Some(number) = self.number(program)
        {
            self.stop(number);
            self.forget(program, number);
            if let Some(card) = &mut self.network.card {
                card.reset = None;
            }
        }
    }

    /// Waits for a reset of the card, or for the `pci` that it needs. It returns early if another
    /// program ends. Returns whether there is something to start now.
    pub(crate) fn wait_for_network(&mut self) -> bool {
        let program = Program::VirtioNet;
        if self.network.end().is_some() {
            self.settle_for(program);
        }
        let priority = self.priority(program);
        while let Some(end) = self.network.end() {
            self.look_who_has_ended();
            let is_ready = self.has_lost
                || self.network.is_reset_over()
                || self.network.pci_end.is_some() && self.answers(Program::Pci);
            if is_ready {
                return true;
            }
            if self.system.milliseconds() >= end {
                if let Some(number) = self.number(program) {
                    self.stop(number);
                    self.forget(program, number);
                    self.network.note_reset(program, Ending::Stopped);
                    self.note("ERROR virtio-net does not answer, and was stopped");
                }
                return true;
            }
            self.system.pause(PAUSE, priority);
        }
        false
    }

    /// Ends the network until the computer restarts, if `random` has ended like this because the
    /// processor has no good source. Returns whether that is so.
    pub(crate) fn check_random(&mut self, program: Program, ending: Ending) -> bool {
        let code = NO_SOURCE_CODE;
        if program != Program::Random || ending != (Ending::Exited { code }) {
            return false;
        }
        let effect = if self.network.has_card() {
            "the network stays off"
        } else {
            "Unix programs get none"
        };
        self.note(&format!(
            "ERROR the processor has no good source of random numbers, so {effect}"
        ));
        self.network.is_over = true;
        self.give_up(Program::Random);
        // A reset goes on. The driver is given up after it, and so is one that must be reset now.
        let is_resetting = self.network.is_resetting();
        for program in [Program::Net, Program::VirtioNet] {
            if let Some(number) = self.number(program)
                && !(program == Program::VirtioNet && is_resetting)
            {
                self.stop(number);
                self.forget(program, number);
                let name = self.name_of(program);
                self.note(&format!("{name} was stopped, because it needs random"));
            }
        }
        self.give_up(Program::Net);
        true
    }

    /// Gives the card to its new driver.
    pub(crate) fn hand_over_card(&mut self, driver: ProgramNumber) -> Result<(), Failure> {
        let card = self.network.card.as_ref().ok_or(Error::NotFound)?;
        let place = card.place;
        let areas = card.areas.clone().ok_or(Error::NotFound)?;
        let is_limited = self.hand_over(driver, place, &areas)?;
        if !is_limited
            && let Some(card) = &mut self.network.card
            && !card.has_warned
        {
            card.has_warned = true;
            self.note(&format!(
                "WARN the network card {place} can write to all RAM, so trust its driver like the \
                 kernel"
            ));
        }
        Ok(())
    }
}
