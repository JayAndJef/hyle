//! Who has which share of the processor's time: `give_share` and `time_of`.
//!
//! The kernel divides the time into 64 shares and knows only their numbers. [`Shares`] says
//! which program has got which one. A program that has got none uses that of its creator, and
//! notes its number when it is made. So nobody has to go up through a family to find it.
//!
//! **A new amount starts a share afresh.** So a number gets one only when it is handed out,
//! and the amount 0 when its program is cleaned up. All programs that have used it are
//! stopped then, because a program is cleaned up after its whole family.

use protocol::Error;
use protocol::ProgramNumber;
use protocol::programs::{Amount, INIT_TIME, MAX_GIVEN_SHARES, MAX_GIVEN_TIME, TimeNote};

use super::Programs;
use super::memory::MemoryServer;
use super::{Answers, Outside};
use crate::machine::Place;
use crate::program_machine::{ProgramMachine, ShareNumber};

/// A share that `init` has given to a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Given {
    /// The program that has got it.
    pub(super) owner: ProgramNumber,
    /// How much of the time it has.
    pub(super) amount: Amount,
}

/// All shares that `init` can give to programs. Its own one and that of the root program
/// are not among them.
#[derive(Debug)]
pub(super) struct Shares([Option<Given>; MAX_GIVEN_SHARES]);

impl Shares {
    /// Starts with none.
    pub(super) const NONE: Self = Self([None; _]);

    /// Returns all that are given, with their numbers.
    pub(super) fn iter(&self) -> impl Iterator<Item = (ShareNumber, Given)> {
        let entries = self.0.iter().enumerate();
        entries.filter_map(|(index, given)| Some((ShareNumber::to_give(index)?, (*given)?)))
    }

    /// Notes a new share for a program that has none, and returns its number.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if all of them together would have more than 920 thousandths,
    /// or if there is no other number.
    fn add(&mut self, owner: ProgramNumber, amount: Amount) -> Result<ShareNumber, Error> {
        let given = self.iter().map(|(_, given)| given.amount.get());
        // At most 63 numbers up to 1,000.
        let all = given.fold(amount.get(), u64::saturating_add);
        if all > MAX_GIVEN_TIME {
            return Err(Error::LimitReached);
        }
        let index = self.0.iter().position(Option::is_none);
        let index = index.ok_or(Error::LimitReached)?;
        let number = ShareNumber::to_give(index).ok_or(Error::LimitReached)?;
        *self.0.get_mut(index).ok_or(Error::LimitReached)? = Some(Given { owner, amount });
        Ok(number)
    }

    /// Returns who has the share with this number, and how much it is.
    fn get(&self, number: ShareNumber) -> Option<Given> {
        if number == ShareNumber::INIT {
            return Some(Given {
                owner: ProgramNumber::INIT,
                amount: INIT_TIME,
            });
        }
        *self.0.get(number.index_to_give()?)?
    }

    /// Forgets the share of a program. Its number can go to another one.
    fn remove(&mut self, number: ShareNumber) {
        let index = number.index_to_give();
        if let Some(entry) = index.and_then(|index| self.0.get_mut(index)) {
            *entry = None;
        }
    }
}

impl Programs<'_> {
    /// Returns the share of the program at this place, if it has one of its own.
    pub(super) fn own_share(&self, place: Place) -> Option<ShareNumber> {
        let program = self.table.get(place)?;
        let number = program.share?;
        let given = self.shares.get(number)?;
        (given.owner == program.number).then_some(number)
    }

    /// Carries out `give_share`. The caller has checked who may do that, and that the program
    /// is new.
    ///
    /// # Errors
    /// - [`Error::AlreadyExists`] if the program has a share of its own.
    /// - [`Error::LimitReached`] if too much would be given.
    pub(super) fn give_share(
        &mut self,
        machine: &mut impl ProgramMachine,
        place: Place,
        amount: Amount,
    ) -> Result<(), Error> {
        if self.own_share(place).is_some() {
            return Err(Error::AlreadyExists);
        }
        let program = self.table.caller_mut(place)?;
        let share = self.shares.add(program.number, amount)?;
        program.share = Some(share);
        machine.set_share(share, amount);
        Ok(())
    }

    /// Ends the use of a share by a program that is being cleaned up, and the share itself if
    /// it is its own one.
    pub(super) fn end_share(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        place: Place,
    ) {
        if let Some(share) = self.own_share(place) {
            self.shares.remove(share);
            outside.machine.end_share(share);
        }
        if let Some(program) = self.table.get_mut(place) {
            program.share = None;
        }
    }

    /// Carries out `time_of`.
    ///
    /// # Errors
    /// - [`Error::NotAllowed`] if the caller does not have `inspect`.
    /// - [`Error::NotFound`] if there is no such program.
    pub(super) fn time_of(
        &self,
        machine: &impl ProgramMachine,
        caller: Place,
        program: u64,
    ) -> Result<Option<TimeNote>, Error> {
        self.needs_inspect(caller)?;
        let place = self.table.find(program).ok_or(Error::NotFound)?;
        let share = self.table.get(place).and_then(|program| program.share);
        Ok(share.and_then(|share| {
            let Given { owner, amount } = self.shares.get(share)?;
            Some(TimeNote {
                owner,
                amount,
                nanoseconds: machine.time_used(share),
            })
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn amount(amount: u64) -> Amount {
        Amount::new(amount).unwrap()
    }

    fn owner(number: u64) -> ProgramNumber {
        ProgramNumber::new(number).unwrap()
    }

    #[test]
    fn all_numbers_but_the_first_two_are_given_once() {
        let mut shares = Shares::NONE;
        for index in 0..62 {
            let number = shares.add(owner(index + 2), amount(1)).unwrap();
            assert_eq!(number.get(), index + 2);
        }
        let full = shares.add(owner(100), amount(1));
        assert_eq!(full, Err(Error::LimitReached));
        // The only free one is taken again.
        let number = shares.iter().nth(40).unwrap().0;
        shares.remove(number);
        assert_eq!(shares.get(number), None);
        assert_eq!(shares.add(owner(100), amount(859)), Ok(number));
        let expected = Given {
            owner: owner(100),
            amount: amount(859),
        };
        assert_eq!(shares.get(number), Some(expected));
    }

    #[test]
    fn the_share_of_init_is_not_one_to_give() {
        let mut shares = Shares::NONE;
        shares.remove(ShareNumber::INIT);
        let init = shares.get(ShareNumber::INIT).unwrap();
        assert_eq!((init.owner, init.amount.get()), (ProgramNumber::INIT, 20));
        assert_eq!(shares.get(ShareNumber::ROOT), None);
        assert_eq!(shares.iter().count(), 0);
        assert_eq!(shares.add(owner(2), amount(921)), Err(Error::LimitReached));
        assert!(shares.add(owner(2), amount(920)).is_ok());
    }
}
