//! Copying and replacing programs, and signals, as `docs/spec/copies.md` describes them.

use core::num::NonZeroU64;

use protocol::programs::{
    Answer, Ending, Priority, Recipients, Request, Signal, SignalSet, StartAddress,
};
use protocol::{Error, Failure, ProgramNumber};

use super::programs::OTHER_ANSWER;
use super::{Root, RootCalls};

/// Turns a number for a program into the word for it.
fn word(program: ProgramNumber) -> Option<NonZeroU64> {
    NonZeroU64::new(program.get())
}

impl<C: RootCalls> Root<C> {
    /// Gives a new program the permission `copies`, which this one needs itself. Doing it twice
    /// changes nothing.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more, is a copy that is not complete,
    ///   or if this program does not have the permission.
    ///
    /// # Examples
    /// ```
    /// use protocol::memory::Limit;
    /// use protocol::programs::Priority;
    /// use runtime::root::Root;
    /// use runtime::stand_in::StandIn;
    ///
    /// let stand_in = StandIn::root();
    /// let root = Root::with_calls(stand_in.client(12));
    /// let limit = Limit::new(100).unwrap();
    /// let program = root.create(limit, Priority::new(5).unwrap(), false)?;
    /// root.allow_copies(program)?;
    /// assert!(stand_in.server().has_copies(program));
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn allow_copies(&self, program: ProgramNumber) -> Result<(), Failure> {
        let program = program.get();
        self.done(&Request::AllowCopies { program })
    }

    /// Makes a new program in the pot of this one, so that both share one limit. It does not run
    /// yet. It is filled and started like one from [`create`](Self::create), or used for
    /// [`become_program`](Self::become_program).
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if this program does not have `copies`, cannot be copied, or if
    ///   the priority is above its own.
    /// - [`Error::NotFound`] if `avx512` is set, and the computer does not have it.
    /// - [`Error::LimitReached`] if the root program has no room for another program, or if the
    ///   pot has 64.
    /// - [`Error::OutOfMemory`] if the pot has less than 80 Pages left, or there is not enough
    ///   free RAM.
    ///
    /// # Examples
    /// ```
    /// use protocol::programs::Priority;
    /// use runtime::root::Root;
    /// use runtime::stand_in::StandIn;
    ///
    /// let stand_in = StandIn::root();
    /// let root = Root::with_calls(stand_in.client(12));
    /// let program = root.create_here(Priority::new(5).unwrap(), false)?;
    /// assert_eq!(root.group_of(Some(program))?.1.get(), 12);
    /// assert_eq!(root.usage()?.used, 160);
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn create_here(&self, priority: Priority, avx512: bool) -> Result<ProgramNumber, Failure> {
        let request = Request::CreateHere { priority, avx512 };
        match self.connection.ask(&request)? {
            Answer::CreateHere { program } => Ok(program),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Begins a copy of this program with `None`, or goes on with one. Returns the copy, and
    /// what to pass for the next part: `None` if the copy is complete. Then
    /// [`begin`](Self::begin) starts it.
    ///
    /// This program must not change its ranges between two parts.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if this program has not created the copy.
    /// - [`Error::NotAllowed`] if that one is no copy, or is complete.
    /// - [`Error::InvalidArgument`] with [`Argument::Word2`](protocol::Argument::Word2) if the
    ///   address is not the one from the last answer.
    /// - [`Error::NotAllowed`] if this program does not have `copies`, or cannot be copied.
    /// - [`Error::LimitReached`] if the root program has no room for another program, the pot
    ///   has 64, or the copy would have more than 128 ranges.
    /// - [`Error::OutOfMemory`] if the pot would have more than its limit, or there is not
    ///   enough free RAM.
    ///
    /// # Examples
    /// ```
    /// use protocol::memory::Access;
    /// use runtime::root::Root;
    /// use runtime::stand_in::StandIn;
    ///
    /// let stand_in = StandIn::root();
    /// let root = Root::with_calls(stand_in.client(12));
    /// let _memory = root.map(300, Access::ReadWrite)?;
    /// let (copy, mut next) = root.copy(None)?;
    /// while let Some(address) = next {
    ///     next = root.copy(Some((copy, address)))?.1;
    /// }
    /// assert_eq!(root.usage()?.used, 2 * (80 + 300));
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn copy(
        &self,
        begun: Option<(ProgramNumber, NonZeroU64)>,
    ) -> Result<(ProgramNumber, Option<NonZeroU64>), Failure> {
        let begun = begun.and_then(|(copy, address)| Some((word(copy)?, address.get())));
        match self.connection.ask(&Request::Copy { begun })? {
            Answer::Copy { program, next } => Ok((program, next)),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Puts the contents of a new program from [`create_here`](Self::create_here) in the place of
    /// this one, which keeps its number. `become` alone is a word of Rust, hence the name.
    ///
    /// **On success it never returns:** the new contents begin at `start`, with `argument` in
    /// `rdi`, and handle `signals`. So what it returns is why nothing has changed.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more, is a copy that is not complete,
    ///   or is not in the pot of this program.
    /// - [`Error::NotAllowed`] if this program does not have `copies`, or cannot be replaced.
    ///
    /// # Examples
    /// The [stand-in](crate::stand_in::root) has no Thread that could end. There, success looks
    /// like [`Error::Gone`].
    /// ```
    /// use protocol::programs::{Priority, SignalSet, StartAddress};
    /// use protocol::{Error, Failure};
    /// use runtime::root::Root;
    /// use runtime::stand_in::StandIn;
    ///
    /// let stand_in = StandIn::root();
    /// let root = Root::with_calls(stand_in.client(12));
    /// let program = root.create_here(Priority::new(5).unwrap(), false)?;
    /// let start = StartAddress::new(0x40_0000).unwrap();
    /// let failure = root.become_program(program, start, 7, SignalSet::EMPTY);
    /// assert_eq!(failure, Failure::Error(Error::Gone));
    /// let program = root.group_of(None)?.0;
    /// assert_eq!(stand_in.server().start_of(program), Some((start, 7)));
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    #[must_use]
    pub fn become_program(
        &self,
        program: ProgramNumber,
        start: StartAddress,
        argument: u64,
        signals: SignalSet,
    ) -> Failure {
        let request = Request::Become {
            program: program.get(),
            start,
            argument,
            signals,
        };
        // No answer reports success, so decoding never gives one.
        self.connection.ask(&request).err().unwrap_or(OTHER_ANSWER)
    }

    /// Does what [`wait`](Self::wait) does, but never waits: `None` if the program has not ended
    /// yet. With `None` for the program, it is whichever has ended first. With `keep`, the result
    /// stays for the next request.
    ///
    /// # Errors
    /// - [`Error::NotFound`] if this program has not created the other one, has its result
    ///   already, or for `None` has none that runs or has ended.
    /// - [`Error::NotAllowed`] if the program is still new, so that it would never end.
    ///
    /// # Examples
    /// ```
    /// use protocol::memory::Limit;
    /// use protocol::programs::{Ending, Priority, StartAddress};
    /// use runtime::root::Root;
    /// use runtime::stand_in::StandIn;
    ///
    /// let stand_in = StandIn::root();
    /// let root = Root::with_calls(stand_in.client(12));
    /// let limit = Limit::new(100).unwrap();
    /// let program = root.create(limit, Priority::new(5).unwrap(), false)?;
    /// root.begin(program, StartAddress::new(0x40_0000).unwrap(), 0)?;
    /// assert_eq!(root.wait_now(Some(program), false)?, None);
    /// stand_in.end(program.get());
    /// let ended = Some((program, Ending::Exited { code: 0 }));
    /// assert_eq!(root.wait_now(None, false)?, ended);
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn wait_now(
        &self,
        program: Option<ProgramNumber>,
        keep: bool,
    ) -> Result<Option<(ProgramNumber, Ending)>, Failure> {
        let program = program.and_then(word);
        match self.connection.ask(&Request::WaitNow { program, keep }) {
            Ok(Answer::WaitNow { program, ending }) => Ok(Some((program, ending))),
            Ok(_) => Err(OTHER_ANSWER),
            Err(Failure::Error(Error::NotYet)) => Ok(None),
            Err(failure) => Err(failure),
        }
    }

    /// Says which signals this program handles, or with `Some` which ones a new program of it
    /// does. Returns the set from before.
    ///
    /// If a signal other than 17 waits at this program and is not in the new set, the program
    /// ends by it, and this does not return.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if this program does not have `copies`.
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more.
    ///
    /// # Examples
    /// ```
    /// use protocol::programs::{Signal, SignalSet};
    /// use runtime::root::Root;
    /// use runtime::stand_in::StandIn;
    ///
    /// let stand_in = StandIn::root();
    /// let root = Root::with_calls(stand_in.client(12));
    /// let children = SignalSet::of(Signal::CHILD);
    /// assert_eq!(root.handle(children, None)?, SignalSet::EMPTY);
    /// assert_eq!(root.handle(SignalSet::EMPTY, None)?, children);
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn handle(
        &self,
        signals: SignalSet,
        program: Option<ProgramNumber>,
    ) -> Result<SignalSet, Failure> {
        let program = program.and_then(word);
        let request = Request::Handle { signals, program };
        match self.connection.ask(&request)? {
            Answer::Handle { before } => Ok(before),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Sends a signal to a program, to a group or to the pot of this one, and returns how many
    /// programs it has found. With `None` nothing is sent. A group or a pot never includes this
    /// program.
    ///
    /// If this program sends itself a signal that it does not handle, it ends, and this does not
    /// return.
    ///
    /// # Errors
    /// [`Error::NotFound`] if there is no such program or group, or this program may not send to
    /// it.
    ///
    /// # Examples
    /// ```
    /// use protocol::programs::{Priority, Recipients, Signal};
    /// use runtime::root::Root;
    /// use runtime::stand_in::StandIn;
    ///
    /// let stand_in = StandIn::root();
    /// let root = Root::with_calls(stand_in.client(12));
    /// let program = root.create_here(Priority::new(5).unwrap(), false)?;
    /// assert_eq!(root.send_signal(Recipients::Pot, None)?, 1);
    /// // It waits until the program begins.
    /// root.send_signal(Recipients::Program(program.get()), Some(Signal::CHILD))?;
    /// assert!(stand_in.server().waiting_signals(program).has(Signal::CHILD));
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn send_signal(&self, to: Recipients, signal: Option<Signal>) -> Result<u64, Failure> {
        match self.connection.ask(&Request::SendSignal { to, signal })? {
            Answer::SendSignal { programs } => Ok(programs),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Fetches the lowest signal of `of` that waits, which then waits no more. Returns it, and
    /// all others that wait. With the empty set, all stay.
    ///
    /// # Errors
    /// Only those that every function has.
    ///
    /// # Examples
    /// ```
    /// use protocol::programs::{Recipients, Signal, SignalSet};
    /// use runtime::root::Root;
    /// use runtime::stand_in::StandIn;
    ///
    /// let stand_in = StandIn::root();
    /// let root = Root::with_calls(stand_in.client(12));
    /// let interrupt = Signal::new(2).unwrap();
    /// root.handle(SignalSet::of(interrupt), None)?;
    /// root.send_signal(Recipients::Program(12), Some(interrupt))?;
    /// let all = SignalSet(u64::MAX);
    /// assert_eq!(root.next_signal(all)?, (Some(interrupt), SignalSet::EMPTY));
    /// assert_eq!(root.next_signal(all)?, (None, SignalSet::EMPTY));
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn next_signal(&self, of: SignalSet) -> Result<(Option<Signal>, SignalSet), Failure> {
        match self.connection.ask(&Request::NextSignal { of })? {
            Answer::NextSignal { signal, others } => Ok((signal, others)),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Puts a program into a group. `None` for the program is this one, and `None` for the group
    /// is the group with the number of the program.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if this program does not have `copies`.
    /// - [`Error::NotFound`] if the program is neither this one nor created by it, or has ended.
    /// - [`Error::NotAllowed`] if it is not in the pot of this program, or is the first one of
    ///   the pot and the group has another number.
    /// - [`Error::NotAllowed`] if the group has another number than the program, and no other
    ///   program of the pot is in it.
    ///
    /// # Examples
    /// ```
    /// use protocol::programs::Priority;
    /// use runtime::root::Root;
    /// use runtime::stand_in::StandIn;
    ///
    /// let stand_in = StandIn::root();
    /// let root = Root::with_calls(stand_in.client(12));
    /// let (group, first) = root.group_of(None)?;
    /// let program = root.create_here(Priority::new(5).unwrap(), false)?;
    /// root.set_group(Some(program), Some(group))?;
    /// assert_eq!(root.group_of(Some(program))?, (group, first));
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn set_group(
        &self,
        program: Option<ProgramNumber>,
        group: Option<ProgramNumber>,
    ) -> Result<(), Failure> {
        let program = program.and_then(word);
        let group = group.and_then(word);
        self.done(&Request::SetGroup { program, group })
    }

    /// Returns the group of a program, and the first program of its pot. `None` is for this one.
    ///
    /// # Errors
    /// [`Error::NotFound`] if there is no such program, or this one may not send signals to it.
    ///
    /// # Examples
    /// See [`set_group`](Self::set_group).
    pub fn group_of(
        &self,
        program: Option<ProgramNumber>,
    ) -> Result<(ProgramNumber, ProgramNumber), Failure> {
        let program = program.and_then(word);
        match self.connection.ask(&Request::GroupOf { program })? {
            Answer::GroupOf { group, first } => Ok((group, first)),
            _ => Err(OTHER_ANSWER),
        }
    }
}
