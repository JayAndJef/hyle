//! What programs can find out about the computer and about each other.

use protocol::memory::PROGRAM_PAGES;
use protocol::programs::{
    Answer, ClockRate, KERNEL_TEXT_PIECE, Overview, PciArea, PowerOff, ProgramNote, ProgramState,
    Screen,
};
use protocol::{Error, Name, ProgramNumber};

use super::Programs;
use super::memory::MemoryServer;
use super::table::{Program, State};
use crate::machine::Place;

/// What the kernel has said about the computer, as far as programs can ask for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Computer {
    /// Where the screen is, if there is one.
    pub screen: Option<Screen>,
    /// How fast the processor's counter runs.
    pub clock: ClockRate,
    /// How many Pages of RAM the kernel has given to the root program.
    pub pages: u64,
    /// Where the settings of the PCI devices are, if the firmware says it.
    pub pci: Option<PciArea>,
    /// How to switch the computer off, if the kernel knows it.
    pub power_off: Option<PowerOff>,
    /// The number of the disk from which Hyle has started, as the kernel has it. Both words are
    /// 0 if nobody knows it.
    pub boot_disk: [u64; 2],
    /// The last lines that the kernel has written, at most 2,048 bytes.
    pub kernel_text: &'static [u8],
}

impl Computer {
    /// A computer about which nothing is known.
    pub(super) const UNKNOWN: Self = Self {
        screen: None,
        clock: ClockRate {
            per_second: 1,
            is_steady: false,
        },
        pages: 0,
        pci: None,
        power_off: None,
        boot_disk: [0; 2],
        kernel_text: &[],
    };

    /// Returns the part of the kernel's text that starts at this place, as the answer to
    /// `kernel_text`.
    pub(super) fn text_from(&self, place: u64) -> Answer {
        let start = usize::try_from(place).unwrap_or(usize::MAX);
        let rest = self.kernel_text.get(start..).unwrap_or(&[]);
        let mut bytes = [0; KERNEL_TEXT_PIECE];
        for (target, byte) in bytes.iter_mut().zip(rest) {
            *target = *byte;
        }
        let length = rest.len().min(bytes.len());
        Answer::KernelText { length, bytes }
    }
}

impl Programs<'_> {
    /// Notes what the kernel has said about the computer. This comes before the first program.
    /// Without it, there is no screen, no RAM, and a counter that counts once in a second.
    pub fn set_computer(&mut self, computer: Computer) {
        self.computer = computer;
    }

    /// Checks that a program has the permission `inspect`.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if it does not.
    pub(super) fn needs_inspect(&self, caller: Place) -> Result<(), Error> {
        if self.table.caller(caller)?.may_inspect {
            Ok(())
        } else {
            Err(Error::NotAllowed)
        }
    }

    /// Carries out `next_program`.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if the caller does not have `inspect`.
    pub(super) fn next_program(
        &self,
        memory: &impl MemoryServer,
        caller: Place,
        after: u64,
    ) -> Result<Option<ProgramNote>, Error> {
        self.needs_inspect(caller)?;
        let place = self.table.next_after(after);
        let found = place.and_then(|place| Some((place, self.table.get(place)?)));
        Ok(found.and_then(|(place, program)| {
            let (state, pages) = match program.state {
                State::Free => return None,
                State::New => (ProgramState::New, memory.used_pages(place)),
                State::Running => {
                    // The program that is to replace this one has no number any more, but it
                    // still counts for the pot.
                    let new = program.replacement.map(|replacement| replacement.new);
                    let new = new.map_or(0, |new| memory.used_pages(new));
                    let own = memory.used_pages(place);
                    (ProgramState::Running, own.saturating_add(new))
                }
                // After the last step of its memory, this is 0. Its creator gets the limit back
                // only after everybody who watches the program has heard of the end.
                State::Ending(_) => (ProgramState::Ending, memory.used_pages(place)),
                State::Ended => (ProgramState::Ended, PROGRAM_PAGES),
            };
            Some(ProgramNote {
                program: program.number,
                state,
                pages,
                creator: self.number_at(program.creator),
            })
        }))
    }

    /// Carries out `is_untrusted`.
    ///
    /// # Errors
    /// - [`Error::NotAllowed`] if the caller does not have `inspect`.
    /// - [`Error::NotFound`] if there is no such program.
    pub(super) fn is_untrusted(&self, caller: Place, program: u64) -> Result<bool, Error> {
        self.needs_inspect(caller)?;
        let place = self.table.find(program).ok_or(Error::NotFound)?;
        let program = self.table.get(place).ok_or(Error::NotFound)?;
        Ok(program.is_untrusted)
    }

    /// Carries out `memory`.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if the caller does not have `inspect`.
    pub(super) fn overview(
        &self,
        memory: &impl MemoryServer,
        caller: Place,
    ) -> Result<Overview, Error> {
        self.needs_inspect(caller)?;
        let (programs, places) = self.table.counts();
        let number = |count| u64::try_from(count).unwrap_or(u64::MAX);
        Ok(Overview {
            pages: self.computer.pages,
            free: memory.free_pages(),
            programs: number(programs),
            places: number(places),
        })
    }

    /// Carries out `creator`.
    ///
    /// # Errors
    /// [`Error::NotFound`] if the program does not run, or is not connected to the caller.
    pub(super) fn creator_of(
        &self,
        caller: Place,
        program: u64,
    ) -> Result<Option<ProgramNumber>, Error> {
        let client = self.client_of(caller, program)?;
        Ok(self.number_at(client.creator))
    }

    /// Carries out `may_connect`.
    ///
    /// # Errors
    /// - [`Error::NotAllowed`] if the caller may not offer this name.
    /// - [`Error::NotFound`] if the program does not run, or is not connected to the caller.
    pub(super) fn client_may_connect(
        &self,
        caller: Place,
        program: u64,
        name: &Name,
    ) -> Result<bool, Error> {
        if !self.table.caller(caller)?.may_offer(name) {
            return Err(Error::NotAllowed);
        }
        Ok(self.client_of(caller, program)?.may_connect(name))
    }

    /// Finds a program that runs and is connected to the caller.
    ///
    /// # Errors
    /// [`Error::NotFound`] if there is no such program.
    fn client_of(&self, caller: Place, program: u64) -> Result<&Program, Error> {
        let place = self.table.running(program).ok_or(Error::NotFound)?;
        let client = self.table.get(place).ok_or(Error::NotFound)?;
        if client.is_connected_to(caller) {
            Ok(client)
        } else {
            Err(Error::NotFound)
        }
    }

    /// Returns the number of the program at a place.
    fn number_at(&self, place: Option<Place>) -> Option<ProgramNumber> {
        Some(self.table.get(place?)?.number)
    }
}

#[cfg(test)]
mod tests {
    use std::vec;

    use protocol::memory::Limit;
    use protocol::programs::{MAX_DEVICE_PROGRAMS, Permission, Priority};

    use super::*;
    use crate::frames::ChunkNote;
    use crate::memory::{self, FrameNote, Memory};
    use crate::program_machine::Connection;
    use crate::programs::table::Phase;
    use crate::programs::{Sizes, Storage};

    fn number(number: u64) -> ProgramNumber {
        ProgramNumber::new(number).unwrap()
    }

    fn place(index: usize) -> Place {
        Place::new(index).unwrap()
    }

    /// Runs a test with only the notes about programs: `init`, which may look at others, and
    /// with these numbers the programs that it has created. There are 4 places.
    fn with(numbers: &[u64], test: impl FnOnce(&mut Programs, &Memory)) {
        let sizes = Sizes::new(4).unwrap();
        let mut entries = vec![Program::EMPTY; sizes.programs];
        let mut numbers_of = vec![0; sizes.numbers];
        let mut groups = vec![0; sizes.groups];
        let (mut services, mut waiting) = (vec![0; sizes.services], vec![0; sizes.waiting]);
        let mut programs = Programs::new(Storage {
            programs: &mut entries,
            numbers: &mut numbers_of,
            groups: &mut groups,
            services: &mut services,
            waiting: &mut waiting,
        })
        .unwrap();
        let of_memory = memory::Sizes::new(5).unwrap();
        let mut chunks = vec![ChunkNote::EMPTY; of_memory.chunks];
        let mut frames = vec![FrameNote::EMPTY; of_memory.frames];
        let mut owners = vec![memory::Program::EMPTY; 4];
        let mut drivers = [memory::DriverNote::EMPTY; MAX_DEVICE_PROGRAMS];
        let memory = Memory::new(memory::Storage {
            chunks: &mut chunks,
            frames: &mut frames,
            programs: &mut owners,
            drivers: &mut drivers,
        })
        .unwrap();
        let limit = Limit::new(1000).unwrap();
        let table = &mut programs.table;
        table
            .add(ProgramNumber::INIT, None, limit, Priority::INIT)
            .unwrap();
        table.caller_mut(place(0)).unwrap().may_inspect = true;
        for new in numbers {
            let creator = Some(place(0));
            table
                .add(number(*new), creator, limit, Priority::INIT)
                .unwrap();
        }
        test(&mut programs, &memory);
    }

    #[test]
    fn programs_come_in_the_order_of_their_numbers() {
        // The places say nothing about the numbers.
        with(&[9, 4, 7], |programs, memory| {
            let next = |after| {
                let found = programs.next_program(memory, place(0), after).unwrap();
                found.map(|note| (note.program.get(), note.creator.map(ProgramNumber::get)))
            };
            assert_eq!(next(0), Some((1, None)));
            assert_eq!(next(1), Some((4, Some(1))));
            assert_eq!(next(5), Some((7, Some(1))));
            assert_eq!(next(7), Some((9, Some(1))));
            assert_eq!(next(9), None);
            assert_eq!(next(u64::MAX), None);
        });
    }

    #[test]
    fn a_state_has_its_number_and_its_pages() {
        let cases = [
            (State::New, ProgramState::New, 0),
            (State::Running, ProgramState::Running, 0),
            (State::Ending(Phase::Children), ProgramState::Ending, 0),
            (State::Ending(Phase::Watchers), ProgramState::Ending, 0),
            (State::Ended, ProgramState::Ended, 80),
        ];
        for (state, expected, pages) in cases {
            with(&[2], |programs, memory| {
                programs.table.caller_mut(place(1)).unwrap().state = state;
                let found = programs.next_program(memory, place(0), 1).unwrap();
                let found = found.map(|note| (note.state, note.pages));
                assert_eq!(found, Some((expected, pages)));
            });
        }
    }

    #[test]
    fn only_a_program_with_inspect_can_look() {
        with(&[2], |programs, memory| {
            let refused = Err(Error::NotAllowed);
            assert_eq!(programs.next_program(memory, place(1), 0), refused);
            assert_eq!(programs.overview(memory, place(1)), Err(Error::NotAllowed));
            let expected = Overview {
                pages: 0,
                free: 20,
                programs: 2,
                places: 4,
            };
            assert_eq!(programs.overview(memory, place(0)), Ok(expected));
        });
    }

    #[test]
    fn a_server_learns_only_about_its_clients() {
        with(&[2, 3], |programs, _| {
            let connection = Connection {
                client: place(2),
                index: 0,
            };
            let table = &mut programs.table;
            table.add_connection(connection, place(1)).unwrap();
            for index in 0..3 {
                table.caller_mut(place(index)).unwrap().state = State::Running;
            }
            let of =
                |programs: &Programs, caller, program| programs.creator_of(place(caller), program);
            assert_eq!(of(programs, 1, 3), Ok(Some(ProgramNumber::INIT)));
            // Not the other way round, not for its creator, and not for a number in between.
            for (caller, program) in [(2, 2), (0, 3), (1, 1), (1, 2), (1, 4), (1, 0)] {
                assert_eq!(of(programs, caller, program), Err(Error::NotFound));
            }
            programs.table.caller_mut(place(2)).unwrap().state = State::Ending(Phase::Children);
            assert_eq!(of(programs, 1, 3), Err(Error::NotFound));
        });
    }

    #[test]
    fn a_server_learns_which_of_its_names_a_client_may_use() {
        with(&[2, 3], |programs, _| {
            let connection = Connection {
                client: place(2),
                index: 0,
            };
            let table = &mut programs.table;
            table.add_connection(connection, place(1)).unwrap();
            for index in 0..3 {
                table.caller_mut(place(index)).unwrap().state = State::Running;
            }
            let [open, closed, foreign] =
                ["open", "closed", "foreign"].map(|name| Name::new(name).unwrap());
            for (index, permission, name) in [
                (1, Permission::Offer, open),
                (1, Permission::ConnectAndOffer, closed),
                (2, Permission::Connect, open),
                // Offering a name is not connecting to it.
                (2, Permission::Offer, closed),
                (2, Permission::Connect, foreign),
            ] {
                let program = table.caller_mut(place(index)).unwrap();
                program.allow(permission, name).unwrap();
            }
            let of = |programs: &Programs, caller, program, name| {
                programs.client_may_connect(place(caller), program, &name)
            };
            assert_eq!(of(programs, 1, 3, open), Ok(true));
            assert_eq!(of(programs, 1, 3, closed), Ok(false));
            // The name counts before the program.
            for program in [3, 2, 1, 4, 0] {
                let answer = of(programs, 1, program, foreign);
                assert_eq!(answer, Err(Error::NotAllowed));
            }
            for (caller, program) in [(0, 3), (1, 1), (1, 2), (1, 4), (1, 0)] {
                let answer = of(programs, caller, program, open);
                assert_eq!(answer, Err(Error::NotFound));
            }
            programs.table.caller_mut(place(2)).unwrap().state = State::Ending(Phase::Children);
            assert_eq!(of(programs, 1, 3, open), Err(Error::NotFound));
        });
    }
}
