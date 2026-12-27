//! Who wants to hear that a stream is ready, as `docs/spec/streams.md` says it under "Requests
//! that do not wait".
//!
//! Each server for streams that can wait has one [`Questions`], next to its
//! [`Users`](crate::users::Users). It does not know when a stream is ready: the server says so.

use alloc::collections::{BTreeMap, BTreeSet};

use protocol::streams::{Direction, MAX_LISTENERS};
use protocol::{Error, ProgramNumber, TypedRequest};

use abi::SlotName;

use crate::server::{Call, Context};
use crate::slots::FreeSlots;

/// Which of the two ways of using a stream a question is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Wish {
    /// Reading.
    Read,
    /// Writing.
    Write,
}

/// A program that has called `listen`.
#[derive(Debug)]
struct Listener {
    /// Where its Notification is.
    slot: SlotName,
    /// What it has asked and what was not so: a stream, and what for.
    asked: BTreeSet<(u64, Wish)>,
}

/// The questions that a server remembers, and the Notifications of those who have asked.
///
/// There is room for [`MAX_LISTENERS`] programs, or for fewer if there are not so many slots.
#[derive(Debug)]
pub struct Questions {
    /// The slots for Notifications.
    slots: FreeSlots,
    /// The programs that listen.
    listeners: BTreeMap<ProgramNumber, Listener>,
}

impl Questions {
    /// Nobody listens. All `slots` belong to this value from now on.
    #[must_use]
    pub const fn new(slots: FreeSlots) -> Self {
        Self {
            slots,
            listeners: BTreeMap::new(),
        }
    }

    /// Carries out `listen`. The server has to hear of the end of the client from before, and
    /// must have a little memory.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::InvalidArgument`] if no capability has arrived, or if it cannot be signalled.
    /// - [`Error::LimitReached`] if too many others listen.
    pub fn listen<R: TypedRequest>(&mut self, call: &mut Call<'_, R>) -> Result<(), Error> {
        let client = call.client();
        if let Some(listener) = self.listeners.get(&client) {
            return call.take_notification(listener.slot);
        }
        let has_room = self.listeners.len() < MAX_LISTENERS;
        let Some(slot) = has_room.then(|| self.slots.take()).flatten() else {
            // A wrong capability counts first, and only a signal shows it.
            call.try_notification()?;
            return Err(Error::LimitReached);
        };
        if let Err(error) = call.take_notification(slot) {
            self.slots.give_back(slot);
            return Err(error);
        }
        let asked = BTreeSet::new();
        self.listeners.insert(client, Listener { slot, asked });
        Ok(())
    }

    /// Remembers a question whose answer was "not yet". If the program does not listen, nothing
    /// happens. The server must have a little memory.
    pub fn remember(&mut self, program: ProgramNumber, stream: u64, wish: Wish) {
        if let Some(listener) = self.listeners.get_mut(&program) {
            listener.asked.insert((stream, wish));
        }
    }

    /// Forgets what a program has asked about a stream that it does not use any more.
    pub fn close(&mut self, program: ProgramNumber, stream: u64) {
        if let Some(listener) = self.listeners.get_mut(&program) {
            listener.asked.retain(|(other, _)| *other != stream);
        }
    }

    /// Forgets a program that has ended.
    pub fn forget<R: TypedRequest>(
        &mut self,
        program: ProgramNumber,
        context: &mut Context<'_, R>,
    ) {
        if let Some(Listener { slot, .. }) = self.listeners.remove(&program) {
            context.delete(slot);
            self.slots.give_back(slot);
        }
    }

    /// Signals everybody who has asked for something that is so by now, once each, and forgets
    /// these questions. A server calls this after everything that can change an answer.
    pub fn signal<R: TypedRequest>(
        &mut self,
        context: &mut Context<'_, R>,
        is_ready: impl Fn(u64, Wish) -> bool,
    ) {
        let slots = &mut self.slots;
        self.listeners.retain(|_, Listener { slot, asked }| {
            let before = asked.len();
            asked.retain(|(stream, wish)| !is_ready(*stream, *wish));
            let has_gone = asked.len() < before && !context.signal(*slot);
            if has_gone {
                // It has taken its Notification back, so it does not listen any more.
                slots.give_back(*slot);
            }
            !has_gone
        });
    }
}

/// Finds out what of `wanted` is ready, for the request `ready`. A direction for which the stream
/// is not made is never ready. The rest is what to
/// [remember](Questions::remember).
pub fn split(
    wanted: Direction,
    made_for: Direction,
    is_ready: impl Fn(Wish) -> bool,
) -> (Option<Direction>, [Option<Wish>; 2]) {
    let is_asked = |wish| match wish {
        Wish::Read => wanted.can_read() && made_for.can_read(),
        Wish::Write => wanted.can_write() && made_for.can_write(),
    };
    let [reading, writing] = [Wish::Read, Wish::Write].map(|wish| {
        let is_ready = is_asked(wish) && is_ready(wish);
        (is_ready, (is_asked(wish) && !is_ready).then_some(wish))
    });
    let ready = match (reading.0, writing.0) {
        (true, true) => Some(Direction::Both),
        (true, false) => Some(Direction::Read),
        (false, true) => Some(Direction::Write),
        (false, false) => None,
    };
    (ready, [reading.1, writing.1])
}
