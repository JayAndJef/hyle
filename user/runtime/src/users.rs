//! Who uses the streams of a server, and whom they have admitted.
//!
//! [`Users`] follows the rules of `docs/spec/streams.md`. The file server, the terminals and
//! the server for pipes have one. It asks nobody and sends nothing, so it can be tested alone.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use core::ops::RangeInclusive;

use protocol::streams::{MAX_ADMISSIONS, MAX_STREAMS};
use protocol::{Argument, Error, ProgramNumber};

use crate::clients::Clients;
use crate::root::RootCalls;

/// Every number that a stream can have.
const ALL_STREAMS: RangeInclusive<u64> = 0..=u64::MAX;

/// What one program has admitted another one to, and what that one has not used yet.
#[derive(Debug)]
struct Waiting<V> {
    /// The streams.
    streams: BTreeSet<u64>,
    /// What the server's own protocol adds, such as a folder.
    view: Option<V>,
}

impl<V> Waiting<V> {
    /// Returns how many admissions these are.
    fn count(&self) -> usize {
        self.streams.len() + usize::from(self.view.is_some())
    }
}

/// The users of all streams of a server. `V` is what an admission of the server's own protocol
/// holds. For a server without one, it is `()`.
///
/// A stream ends with its last user, and an admission that waits counts as one. All functions
/// that can end a stream pass its number to `ended`.
#[derive(Debug)]
pub struct Users<V = ()> {
    /// Who uses which stream.
    uses: BTreeSet<(ProgramNumber, u64)>,
    /// The admissions that wait, by the program that they are for and the one that has given
    /// them. No entry is empty.
    waiting: BTreeMap<(ProgramNumber, ProgramNumber), Waiting<V>>,
    /// How many users each stream has, admissions included. None has 0.
    counts: BTreeMap<u64, usize>,
}

impl<V> Default for Users<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V> Users<V> {
    /// Nobody uses anything.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            uses: BTreeSet::new(),
            waiting: BTreeMap::new(),
            counts: BTreeMap::new(),
        }
    }

    /// Returns whether the program uses the stream.
    #[must_use]
    pub fn uses(&self, program: ProgramNumber, stream: u64) -> bool {
        self.uses.contains(&(program, stream))
    }

    /// Makes sure that the program can use one more stream.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if it uses 64.
    pub fn check_room(&self, program: ProgramNumber) -> Result<(), Error> {
        let first = (program, *ALL_STREAMS.start());
        let last = (program, *ALL_STREAMS.end());
        if self.uses.range(first..=last).count() < MAX_STREAMS {
            Ok(())
        } else {
            Err(Error::LimitReached)
        }
    }

    /// Makes a program a user of a stream. If it is one, nothing changes.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if it uses 64 others.
    pub fn add(&mut self, program: ProgramNumber, stream: u64) -> Result<(), Error> {
        if !self.uses(program, stream) {
            self.check_room(program)?;
            self.uses.insert((program, stream));
            self.count_one(stream);
        }
        Ok(())
    }

    /// Carries out `close`.
    ///
    /// # Errors
    /// [`Error::NotFound`] if the program does not use the stream.
    pub fn close(
        &mut self,
        program: ProgramNumber,
        stream: u64,
        ended: impl FnMut(u64),
    ) -> Result<(), Error> {
        if self.uses.remove(&(program, stream)) {
            self.release([stream], ended);
            Ok(())
        } else {
            Err(Error::NotFound)
        }
    }

    /// Carries out `admit`, for the program `by`. `watch` says whether the server will hear of the
    /// end of the program, as [`Clients::expect`] does. If not, it has ended, or `by` has not
    /// created it. Then the admission could never count, and is forgotten at once.
    ///
    /// # Errors
    /// Those of the request, in its order, and those of `watch`.
    pub fn let_in(
        &mut self,
        by: ProgramNumber,
        program: ProgramNumber,
        stream: u64,
        watch: impl FnOnce(ProgramNumber) -> Result<bool, Error>,
    ) -> Result<(), Error> {
        if by == program {
            return Err(Error::InvalidArgument(Argument::Word2));
        }
        if !self.uses(by, stream) {
            return Err(Error::NotFound);
        }
        let old = self.waiting.get(&(program, by));
        if old.is_some_and(|waiting| waiting.streams.contains(&stream)) {
            return Ok(());
        }
        self.check_admissions(by)?;
        if self.has_waiting(program) || watch(program)? {
            self.entry(program, by).streams.insert(stream);
            self.count_one(stream);
        }
        Ok(())
    }

    /// Notes what else a program is admitted to. It replaces what `by` has said before, until
    /// the program uses it. `watch` is as for [`let_in`](Self::let_in).
    ///
    /// # Errors
    /// [`Error::LimitReached`] if 256 admissions of `by` wait, and those of `watch`.
    pub fn let_into(
        &mut self,
        by: ProgramNumber,
        program: ProgramNumber,
        view: V,
        watch: impl FnOnce(ProgramNumber) -> Result<bool, Error>,
    ) -> Result<(), Error> {
        let old = self.waiting.get(&(program, by));
        if old.is_none_or(|waiting| waiting.view.is_none()) {
            self.check_admissions(by)?;
        }
        if self.has_waiting(program) || watch(program)? {
            self.entry(program, by).view = Some(view);
        }
        Ok(())
    }

    /// Carries out `take_back`, for the program `by`. Returns the program if nothing waits for it
    /// any more. Pass that to [`Clients::stop_expecting`], or the server watches it for nothing.
    pub fn take_back(
        &mut self,
        by: ProgramNumber,
        program: u64,
        ended: impl FnMut(u64),
    ) -> Vec<ProgramNumber> {
        let Some(program) = ProgramNumber::new(program) else {
            return Vec::new();
        };
        let Some(waiting) = self.waiting.remove(&(program, by)) else {
            return Vec::new();
        };
        self.release(waiting.streams, ended);
        self.idle([program])
    }

    /// Returns whether admissions wait for a program. Then the server has to call
    /// [`arrive`](Self::arrive) before it looks at the request.
    #[must_use]
    pub fn has_waiting(&self, program: ProgramNumber) -> bool {
        self.waiting_for(program).next().is_some()
    }

    /// Carries out the admissions that wait for a client, if there are any. A server calls this
    /// for every request, before it looks at it. Returns what an [`let_into`](Self::let_into)
    /// of the client's creator has said.
    ///
    /// # Errors
    /// Those of [`Clients::find_or_add`]. The admissions stay then.
    pub fn arrive<T: Default, const PLACES: usize, C: RootCalls>(
        &mut self,
        client: ProgramNumber,
        clients: &mut Clients<T, PLACES, C>,
        ended: impl FnMut(u64),
    ) -> Result<Option<V>, Error> {
        if !self.has_waiting(client) {
            return Ok(None);
        }
        // Otherwise nobody would say when its uses can go.
        clients.find_or_add(client)?;
        let creator = clients.creator(client)?;
        Ok(self.carry_out(client, creator, ended))
    }

    /// Does the same without asking who the creator is.
    pub fn carry_out(
        &mut self,
        program: ProgramNumber,
        creator: Option<ProgramNumber>,
        mut ended: impl FnMut(u64),
    ) -> Option<V> {
        let mut view = None;
        let by: Vec<_> = self.waiting_for(program).collect();
        for by in by {
            let Some(waiting) = self.waiting.remove(&(program, by)) else {
                continue;
            };
            if Some(by) == creator {
                view = waiting.view;
                for stream in &waiting.streams {
                    // Without room, the server forgets the admission.
                    let _ = self.add(program, *stream);
                }
            }
            // Not before, or a stream could end in between.
            self.release(waiting.streams, &mut ended);
        }
        view
    }

    /// Forgets a program that has ended: its uses, what it has admitted others to, and what waits
    /// for it. It need not have been a client. Returns the programs that it had admitted and for
    /// which nothing waits any more, as [`take_back`](Self::take_back) does.
    pub fn forget(
        &mut self,
        program: ProgramNumber,
        mut ended: impl FnMut(u64),
    ) -> Vec<ProgramNumber> {
        let first = (program, *ALL_STREAMS.start());
        let last = (program, *ALL_STREAMS.end());
        let used: Vec<_> = self.uses.range(first..=last).copied().collect();
        for one in used {
            self.uses.remove(&one);
            self.release([one.1], &mut ended);
        }
        let is_over = |(to, from): &(ProgramNumber, ProgramNumber)| [*to, *from].contains(&program);
        let over: Vec<_> = self.waiting.keys().copied().filter(is_over).collect();
        for place in &over {
            if let Some(waiting) = self.waiting.remove(place) {
                self.release(waiting.streams, &mut ended);
            }
        }
        let others = over.iter().map(|(to, _)| *to);
        self.idle(others.filter(|to| *to != program))
    }

    /// Returns those of these programs for which nothing waits.
    fn idle(&self, programs: impl IntoIterator<Item = ProgramNumber>) -> Vec<ProgramNumber> {
        let programs = programs.into_iter();
        programs.filter(|one| !self.has_waiting(*one)).collect()
    }

    /// Returns who has given admissions that wait for this program.
    fn waiting_for(&self, program: ProgramNumber) -> impl Iterator<Item = ProgramNumber> {
        let from = self.waiting.range((program, ProgramNumber::INIT)..);
        from.map(|(place, _)| *place)
            .take_while(move |(other, _)| *other == program)
            .map(|(_, by)| by)
    }

    /// Makes sure that a program can give one more admission.
    fn check_admissions(&self, by: ProgramNumber) -> Result<(), Error> {
        let own = self.waiting.iter().filter(|((_, other), _)| *other == by);
        let count: usize = own.map(|(_, waiting)| waiting.count()).sum();
        if count < MAX_ADMISSIONS {
            Ok(())
        } else {
            Err(Error::LimitReached)
        }
    }

    /// Returns the admissions of `by` for a program, to add one.
    fn entry(&mut self, program: ProgramNumber, by: ProgramNumber) -> &mut Waiting<V> {
        let entry = self.waiting.entry((program, by));
        entry.or_insert_with(|| Waiting {
            streams: BTreeSet::new(),
            view: None,
        })
    }

    /// Counts one user more.
    fn count_one(&mut self, stream: u64) {
        let count = self.counts.entry(stream).or_insert(0);
        *count = count.saturating_add(1);
    }

    /// Counts one user less for each of these streams.
    fn release(&mut self, streams: impl IntoIterator<Item = u64>, mut ended: impl FnMut(u64)) {
        for stream in streams {
            let Some(count) = self.counts.get_mut(&stream) else {
                continue;
            };
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.counts.remove(&stream);
                ended(stream);
            }
        }
    }
}
