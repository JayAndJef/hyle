//! Threads: the fields in their RAM, what `start` and `stop` do, and the choice of
//! who runs next.
//!
//! | Bytes of a Thread | Hold |
//! |---|---|
//! | 0 to 255 | The header and three slots, as in every container |
//! | 256 | The [`State`], from 0 to 9 |
//! | 264 | The [`Priority`] |
//! | 272, 280 | The next and the previous Thread in the queue where it is |
//! | 288 to 479 | The saved registers |
//! | 480 | The rest of its turn, in ticks of the clock |
//! | 488 to 551 | What it waits for: see `message` |
//! | 552 | The [`ThreadSize`]: 0 for 2,048 bytes, 1 for 4,096 |
//! | 560 | The share that it uses, as a [`Stored`] |
//! | 568 to 599 | The request that it works on. `request` describes them |
//! | 600, 608 | Its place in the queue while it is Ready: see `queue` |
//! | 616 | Its mark: 1 if it is untrusted, otherwise 0 |
//! | 624 to 639 | Not used, all zero |
//! | 640 to the end | The vector registers, and zeros after them |
//!
//! `docs/spec/threads.md` specifies the order in which Threads run. The functions
//! here keep rule 16 of the invariants. They take the address of a live Thread:
//! the caller has it from a capability, from [`Scheduler::current`], or from the
//! object where the Thread waits.

use abi::Error;

use crate::addr::{PhysAddr, ProgramAddr, SizeBits};
use crate::cap::ThreadSize;
use crate::machine::{Machine, REGISTERS, RegisterFormat, VectorFormat};
use crate::mem::{Window, limit};
use crate::message;
use crate::ops::{Budget, Progress};
use crate::queue::{self, End, Group, Groups, Queues};
use crate::request;
use crate::share::{Amount, Number, Shares, Stored};
use crate::slot::{decode_address, encode_address};

/// Where in a Thread its state is.
const STATE: u64 = 256;
/// Where its priority is.
const PRIORITY: u64 = 264;
/// Where the link to the next Thread in the queue is. A Thread is in at most one
/// queue, so this serves those of the priorities and those in `message`, also the lists
/// of callers there.
pub(crate) const NEXT: u64 = 272;
/// Where the link to the previous Thread in the queue is.
pub(crate) const PREVIOUS: u64 = 280;
/// Where the first of its saved registers is.
const FIRST_REGISTER: u64 = 288;
/// Where the rest of its turn is.
const REST: u64 = 480;
/// Where its size is. The links between Threads lead only to addresses, so the Thread
/// itself has to say it.
const SIZE: u64 = 552;
/// How many servers the kernel moves at each entry when a share is used up.
const MOST_MOVES: u64 = 64;
/// How often in a second it does so while servers are left: every 50 microseconds.
const MOVES_PER_SECOND: u64 = 20_000;

/// Where the share is that it uses.
const OWN: u64 = 560;
/// Where its mark is. It is untrusted if this is not 0.
const MARK: u64 = 616;
/// Where the vector registers start.
const FIRST_VECTOR: u64 = 640;

/// How many priorities there are.
const PRIORITIES: u64 = 64;

/// How urgent a Thread is: from 0 to 63. The highest one runs first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Priority(u64);

impl Priority {
    /// The highest priority, 63.
    pub const HIGHEST: Self = Self(63);

    /// Wraps a priority.
    ///
    /// # Errors
    /// `InvalidPriority` if it is above 63.
    pub fn new(raw: u64) -> Result<Self, Error> {
        if raw <= Self::HIGHEST.0 {
            // `Priority::index` chooses a queue with it.
            Ok(Self(limit(raw, PRIORITIES)))
        } else {
            Err(Error::InvalidPriority)
        }
    }

    /// Returns the number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Returns the position of the queue for this priority.
    pub(crate) fn index(self) -> usize {
        // At most 63, so it always fits.
        usize::try_from(self.0).unwrap_or(0)
    }

    /// Returns the bit that stands for this priority.
    pub(crate) const fn bit(self) -> u64 {
        1 << self.0
    }
}

/// Whether a Thread runs, and what it waits for otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// It does not run until somebody starts it.
    Stopped,
    /// It waits for its turn, in the queue of its priority.
    Ready,
    /// It has the processor.
    Running,
    /// It waits in `send` until somebody receives its message.
    Sending,
    /// It waits in `call` until somebody receives its message.
    Calling,
    /// It caused a fault, and waits until somebody receives the message about it.
    Faulting,
    /// It waits for a message.
    Receiving,
    /// Its message has arrived, and it waits for the answer to its `call`.
    AwaitingAnswer,
    /// The message about its fault has arrived, and it waits for the answer.
    AwaitingFaultAnswer,
    /// It waits for a signal.
    AwaitingSignal,
}

impl State {
    /// Returns the number that is stored for the state.
    const fn encode(self) -> u64 {
        match self {
            Self::Stopped => 0,
            Self::Ready => 1,
            Self::Running => 2,
            Self::Sending => 3,
            Self::Calling => 4,
            Self::Faulting => 5,
            Self::Receiving => 6,
            Self::AwaitingAnswer => 7,
            Self::AwaitingFaultAnswer => 8,
            Self::AwaitingSignal => 9,
        }
    }

    /// Undoes [`State::encode`]. Stops the kernel for any other number.
    fn decode(stored: u64) -> Self {
        let state = match stored {
            1 => Self::Ready,
            2 => Self::Running,
            3 => Self::Sending,
            4 => Self::Calling,
            5 => Self::Faulting,
            6 => Self::Receiving,
            7 => Self::AwaitingAnswer,
            8 => Self::AwaitingFaultAnswer,
            9 => Self::AwaitingSignal,
            _ => Self::Stopped,
        };
        assert!(state.encode() == stored, "{stored} is not a state");
        state
    }
}

/// Reads the state of a Thread.
pub(crate) fn load_state(mem: &Window, thread: PhysAddr) -> State {
    State::decode(mem.read_word(thread.plus(STATE)))
}

/// Changes the state of a Thread and nothing else.
pub(crate) fn store_state(mem: &mut Window, thread: PhysAddr, state: State) {
    mem.write_word(thread.plus(STATE), state.encode());
}

/// Reads the priority of a Thread. Stops the kernel if it is above 63.
pub(crate) fn load_priority(mem: &Window, thread: PhysAddr) -> Priority {
    let priority = Priority::new(mem.read_word(thread.plus(PRIORITY)));
    assert!(priority.is_ok(), "{thread:?} has an impossible priority");
    priority.unwrap_or(Priority::HIGHEST)
}

/// Reads one link of a Thread, at `NEXT` or `PREVIOUS`.
pub(crate) fn load_link(mem: &Window, thread: PhysAddr, link: u64) -> Option<PhysAddr> {
    decode_address(mem.read_word(thread.plus(link)), SizeBits::THREAD)
}

/// Changes one link of a Thread, at `NEXT` or `PREVIOUS`.
pub(crate) fn store_link(mem: &mut Window, thread: PhysAddr, link: u64, to: Option<PhysAddr>) {
    mem.write_word(thread.plus(link), encode_address(to));
}

/// The fields that place a Thread in a queue, as they are stored. For
/// `check_all`, which must not stop at a wrong value.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RawPlace {
    /// The number of its [`State`], at most 9.
    pub state: u64,
    /// At most 63.
    pub priority: u64,
    /// The address of the next Thread plus 1, or 0 for none.
    pub next: u64,
    /// The address of the previous Thread plus 1, or 0 for none.
    pub previous: u64,
    /// The rest of its turn.
    pub rest: u64,
}

/// Reads the fields that place a Thread in a queue.
pub(crate) fn load_raw_place(mem: &Window, thread: PhysAddr) -> RawPlace {
    RawPlace {
        state: mem.read_word(thread.plus(STATE)),
        priority: mem.read_word(thread.plus(PRIORITY)),
        next: mem.read_word(thread.plus(NEXT)),
        previous: mem.read_word(thread.plus(PREVIOUS)),
        rest: mem.read_word(thread.plus(REST)),
    }
}

/// Returns where the register at `position` is saved.
fn register(thread: PhysAddr, position: usize) -> PhysAddr {
    // `Machine::assert_valid` checked the positions, so the fallback, which is
    // outside every window, never applies.
    let position = u64::try_from(position).unwrap_or(u64::MAX);
    thread.plus(FIRST_REGISTER.saturating_add(position.saturating_mul(8)))
}

/// Reads one saved register of a Thread.
pub(crate) fn load_register(mem: &Window, thread: PhysAddr, position: usize) -> u64 {
    mem.read_word(register(thread, position))
}

/// Reads all saved registers of a Thread.
pub(crate) fn load_registers(mem: &Window, thread: PhysAddr) -> [u64; REGISTERS] {
    let mut registers = [0; REGISTERS];
    for (position, value) in registers.iter_mut().enumerate() {
        *value = mem.read_word(register(thread, position));
    }
    registers
}

/// Changes all saved registers of a Thread.
pub(crate) fn store_registers(mem: &mut Window, thread: PhysAddr, registers: &[u64; REGISTERS]) {
    for (position, value) in registers.iter().enumerate() {
        mem.write_word(register(thread, position), *value);
    }
}

/// Changes one saved register of a Thread.
pub(crate) fn store_register(mem: &mut Window, thread: PhysAddr, position: usize, value: u64) {
    mem.write_word(register(thread, position), value);
}

/// Lets a Thread begin at `entry` when it runs next. All registers but the three
/// that are given get their first values.
pub(crate) fn store_first_registers(
    mem: &mut Window,
    thread: PhysAddr,
    format: &RegisterFormat,
    entry: ProgramAddr,
    stack: u64,
    argument: u64,
) {
    let [first_argument, _, _, _, _] = format.arguments;
    store_registers(mem, thread, &format.initial);
    store_register(mem, thread, format.instruction, entry.raw());
    store_register(mem, thread, format.stack, stack);
    store_register(mem, thread, first_argument, argument);
}

/// Reads the size of a Thread. Anything but 1 counts as the small one, so that no
/// value can lead past the end of the object.
pub(crate) fn load_size(mem: &Window, thread: PhysAddr) -> ThreadSize {
    match load_raw_size(mem, thread) {
        1 => ThreadSize::Large,
        _ => ThreadSize::Small,
    }
}

/// Reads the size as it is stored. For `check_all`, which must not trust it.
pub(crate) fn load_raw_size(mem: &Window, thread: PhysAddr) -> u64 {
    mem.read_word(thread.plus(SIZE))
}

/// Records the size of a new Thread. Nothing changes it later.
pub(crate) fn store_size(mem: &mut Window, thread: PhysAddr, size: ThreadSize) {
    let stored = match size {
        ThreadSize::Small => 0,
        ThreadSize::Large => 1,
    };
    mem.write_word(thread.plus(SIZE), stored);
}

/// Reads which share a Thread uses, whether or not it still is the same one.
pub(crate) fn load_own_share(mem: &Window, thread: PhysAddr) -> Stored {
    Stored::from_raw(mem.read_word(thread.plus(OWN)))
}

/// Changes which share a Thread uses, and nothing else.
fn store_own_share(mem: &mut Window, thread: PhysAddr, share: Stored) {
    mem.write_word(thread.plus(OWN), share.raw());
}

/// Reports whether a Thread is marked as untrusted. Any number but 0 counts as the mark, so
/// that a wrong value costs time and not protection.
pub(crate) fn is_marked(mem: &Window, thread: PhysAddr) -> bool {
    load_raw_mark(mem, thread) != 0
}

/// Reads the mark as it is stored. For `check_all`, which must not trust it.
pub(crate) fn load_raw_mark(mem: &Window, thread: PhysAddr) -> u64 {
    mem.read_word(thread.plus(MARK))
}

/// Marks a Thread as untrusted. Nothing takes that away.
pub(crate) fn mark(mem: &mut Window, thread: PhysAddr) {
    mem.write_word(thread.plus(MARK), 1);
}

/// Copies the vector registers of a Thread to the start of `buffer`.
pub(crate) fn load_vectors(
    mem: &Window,
    thread: PhysAddr,
    format: &VectorFormat,
    buffer: &mut [u8],
) {
    // `VectorFormat::assert_valid` checked that they fit in every buffer.
    if let Some(target) = buffer.get_mut(..format.bytes(load_size(mem, thread))) {
        mem.read_bytes(thread.plus(FIRST_VECTOR), target);
    }
}

/// Copies the start of `buffer` to the vector registers of a Thread.
pub(crate) fn store_vectors(
    mem: &mut Window,
    thread: PhysAddr,
    format: &VectorFormat,
    buffer: &[u8],
) {
    if let Some(source) = buffer.get(..format.bytes(load_size(mem, thread))) {
        mem.write_bytes(thread.plus(FIRST_VECTOR), source);
    }
}

/// Clears the RAM where a Thread has its vector registers, and what is after them.
pub(crate) fn clear_vectors(mem: &mut Window, thread: PhysAddr) {
    let bytes = load_size(mem, thread).bits().bytes();
    mem.clear(
        thread.plus(FIRST_VECTOR),
        bytes.saturating_sub(FIRST_VECTOR),
    );
}

/// Gives a Thread the first values of the vector registers. Everything from
/// `FIRST_VECTOR` on must be zero, as in new RAM: only the other words are written.
pub(crate) fn store_first_vectors(mem: &mut Window, thread: PhysAddr, format: &VectorFormat) {
    for (position, value) in format.initial {
        // `VectorFormat::assert_valid` checked the positions, so the fallback, which
        // is outside every window, never applies.
        let position = u64::try_from(position).unwrap_or(u64::MAX);
        let offset = FIRST_VECTOR.saturating_add(position.saturating_mul(8));
        mem.write_word(thread.plus(offset), value);
    }
}

/// Who runs, who is Ready, how long a turn is, and what time it is.
#[derive(Debug)]
pub(crate) struct Scheduler {
    /// The Thread that is Running.
    current: Option<PhysAddr>,
    /// The Threads that are Ready.
    queues: Queues,
    /// How much time each share has left.
    shares: Shares,
    /// The length of a turn, in ticks of the clock. Never 0.
    turn: u64,
    /// How long the kernel can wait before it moves further servers, in the same ticks.
    /// Never 0.
    soon: u64,
    /// The time until which everything is charged, in the same ticks. Never goes back.
    now: u64,
    /// The position of the register that takes the result of a call. A Thread can
    /// be stopped while it waits in a call, and must find an error there later.
    result: usize,
}

impl Scheduler {
    /// Starts without any Thread.
    pub(crate) const fn new(machine: &Machine) -> Self {
        Self {
            current: None,
            queues: Queues::EMPTY,
            shares: Shares::new(machine.ticks_per_second),
            turn: machine.turn,
            soon: match machine.ticks_per_second / MOVES_PER_SECOND {
                0 => 1,
                soon => soon,
            },
            now: 0,
            result: machine.registers.number,
        }
    }

    /// Returns the shares, for `check_all` and `time_used`.
    pub(crate) const fn shares(&self) -> &Shares {
        &self.shares
    }

    /// Returns the shares, to break them.
    #[cfg(test)]
    pub(crate) const fn shares_mut(&mut self) -> &mut Shares {
        &mut self.shares
    }

    /// Returns the queues, to give them RAM at boot or to break them in a test.
    pub(crate) const fn queues_mut(&mut self) -> &mut Queues {
        &mut self.queues
    }

    /// Returns the Thread that is Running.
    pub(crate) const fn current(&self) -> Option<PhysAddr> {
        self.current
    }

    /// Returns the position of the register that takes the result of a call.
    pub(crate) const fn result(&self) -> usize {
        self.result
    }

    /// Returns the queues, for `check_all`.
    pub(crate) const fn queues(&self) -> &Queues {
        &self.queues
    }

    /// Makes a Stopped Thread Ready, with a new turn. If it uses no share, it gets the one
    /// that the current Thread uses itself. If the current one is untrusted, so is this one
    /// from now on. Leaves any other Thread as it is.
    pub(crate) fn start(&mut self, mem: &mut Window, thread: PhysAddr) {
        if load_state(mem, thread) != State::Stopped {
            return;
        }
        let has_share = self.own_share(mem, thread).is_some();
        if let Some(caller) = self.current
            && !has_share
        {
            let share = load_own_share(mem, caller);
            store_own_share(mem, thread, share);
        }
        if let Some(caller) = self.current
            && is_marked(mem, caller)
        {
            mark(mem, thread);
        }
        self.join_with_new_turn(mem, thread);
    }

    /// Returns the share that a Thread uses, if any.
    pub(crate) fn own_share(&self, mem: &Window, thread: PhysAddr) -> Option<Number> {
        self.shares.right(load_own_share(mem, thread))
    }

    /// Returns the share that pays for a Thread, if any.
    fn payer(&self, mem: &Window, thread: PhysAddr) -> Option<Number> {
        let (share, _) = request::payer(mem, &self.shares, thread)?;
        Some(share)
    }

    /// Returns the group of a Thread: who pays for it, and as what.
    pub(crate) fn group_of(&self, mem: &Window, thread: PhysAddr) -> Group {
        match request::payer(mem, &self.shares, thread) {
            Some((client, true)) => Group::servers(client),
            Some((own, false)) => Group::own(own),
            None => Group::NOBODY,
        }
    }

    /// Returns the groups whose Threads are covered.
    pub(crate) const fn covered(&self) -> Groups {
        Groups::covered(self.shares.has_time())
    }

    /// Lets a Thread use a share. A Ready one goes to the back of its queue, unless a
    /// client pays for it.
    pub(crate) fn use_share(&mut self, mem: &mut Window, thread: PhysAddr, share: Number) {
        store_own_share(mem, thread, self.shares.stored(share));
        if load_state(mem, thread) == State::Ready && !self.queues.is_among_servers(mem, thread) {
            self.queues.leave(mem, thread);
            self.join(mem, thread, End::Back);
        }
    }

    /// Decides again who pays for a Thread, after its request or its client has changed. A
    /// Ready one goes to the front of its queue. For one that waits, this is decided when
    /// it wakes.
    pub(crate) fn change_payer(&mut self, mem: &mut Window, thread: PhysAddr) {
        match load_state(mem, thread) {
            State::Ready => {
                self.queues.leave(mem, thread);
                request::decide(mem, &self.shares, thread);
                self.join(mem, thread, End::Front);
            }
            State::Running => request::decide(mem, &self.shares, thread),
            _ => {}
        }
    }

    /// Lets Ready servers pay for themselves if the share of their client is used up: at
    /// most this many, and those with the highest priority first. They go to the front of
    /// their queues and keep their order there.
    pub(crate) fn move_servers(&mut self, mem: &mut Window, most: u64) {
        let mut left = most;
        while left > 0 && self.shares.to_move() != 0 {
            let Some(thread) = self.queues.last_server(mem, self.shares.to_move()) else {
                break;
            };
            self.move_server(mem, thread);
            left = left.saturating_sub(1);
        }
        self.shares.keep_to_move(self.queues.servers());
    }

    /// Moves one server for [`Scheduler::move_servers`]. The last one of a queue has to be
    /// the first to move.
    fn move_server(&mut self, mem: &mut Window, thread: PhysAddr) {
        self.queues.leave(mem, thread);
        request::leave_empty_client(mem, &self.shares, thread);
        self.join(mem, thread, End::Front);
    }

    /// Takes a share from all Threads that use it, and then gives it this amount. The
    /// Ready ones go to the back of their queues, and the servers that it has paid for to
    /// the front. That takes one step for each.
    pub(crate) fn set_share(
        &mut self,
        mem: &mut Window,
        share: Number,
        amount: Amount,
        budget: &mut Budget,
    ) -> Progress {
        // Each run does this, so nobody can get the share between two runs and keep it.
        self.shares.take_away(share);
        while let Some(thread) = self.queues.last_server(mem, share.bit()) {
            if !budget.take() {
                return Progress::Unfinished;
            }
            self.move_server(mem, thread);
        }
        // No server is left, so the kernel need not look for them any more.
        self.shares.keep_to_move(self.queues.servers());
        while let Some(thread) = self.queues.first_of(mem, Group::own(share)) {
            if !budget.take() {
                return Progress::Unfinished;
            }
            self.queues.leave(mem, thread);
            self.join(mem, thread, End::Back);
        }
        self.shares.give(share, amount);
        Progress::Done
    }

    /// Lets a Thread go on whose wait is over. It goes to the front of the queue
    /// of its priority and keeps the rest of its turn. If nothing is left of that,
    /// it goes to the back with a new one.
    ///
    /// If it works on a request, this decides again who pays.
    ///
    /// Does nothing for the current Thread, which goes on anyway. So whoever passes
    /// a message can call this for both sides.
    pub(crate) fn make_ready(&mut self, mem: &mut Window, thread: PhysAddr) {
        if self.current == Some(thread) {
            return;
        }
        assert!(
            load_state(mem, thread) == State::Stopped,
            "{thread:?} would be in two queues"
        );
        request::decide(mem, &self.shares, thread);
        if mem.read_word(thread.plus(REST)) == 0 {
            self.join_with_new_turn(mem, thread);
            return;
        }
        store_state(mem, thread, State::Ready);
        self.join(mem, thread, End::Front);
    }

    /// Makes a Thread Stopped, whatever it did before. If it waited in a call, that
    /// call has the error as its result when somebody starts the Thread again. If it worked
    /// on a request, that is over.
    pub(crate) fn stop(&mut self, mem: &mut Window, thread: PhysAddr) {
        request::end(mem, self, thread);
        match load_state(mem, thread) {
            State::Stopped | State::Ready | State::Running => self.pause(mem, thread),
            State::Sending
            | State::Calling
            | State::Faulting
            | State::Receiving
            | State::AwaitingAnswer
            | State::AwaitingFaultAnswer
            | State::AwaitingSignal => {
                // It is Stopped in any case, whether it waited in a call or not.
                let _was_in_a_call = message::end_wait(mem, self, thread);
            }
        }
    }

    /// Makes a Thread Stopped that waits for nothing, because it is about to wait. It goes
    /// on working on its request.
    pub(crate) fn pause(&mut self, mem: &mut Window, thread: PhysAddr) {
        match load_state(mem, thread) {
            State::Ready => self.queues.leave(mem, thread),
            State::Running => self.current = None,
            _ => {}
        }
        store_state(mem, thread, State::Stopped);
    }

    /// Changes the priority of a Thread. A Ready one goes to the back of its new
    /// queue.
    pub(crate) fn set_priority(&mut self, mem: &mut Window, thread: PhysAddr, priority: Priority) {
        let is_ready = load_state(mem, thread) == State::Ready;
        if is_ready {
            self.queues.leave(mem, thread);
        }
        mem.write_word(thread.plus(PRIORITY), priority.get());
        if is_ready {
            self.join(mem, thread, End::Back);
        }
    }

    /// Ends the turn of the current Thread, which is Ready then.
    pub(crate) fn end_turn(&mut self, mem: &mut Window) {
        if let Some(thread) = self.current {
            self.current = None;
            self.join_with_new_turn(mem, thread);
        }
    }

    /// Returns the time of the last [`Scheduler::advance`].
    pub(crate) const fn now(&self) -> u64 {
        self.now
    }

    /// Takes the time from the last call until `now` off the turn of the current Thread and
    /// off the share that pays for it, and at least 1. If the share is used up now, its
    /// servers pay for themselves. Then begins a new period, if it is time for that. The
    /// Thread stays current even if nothing is left, so that its call can
    /// still be handled. Without a current Thread, nobody pays.
    ///
    /// Two Threads that wake each other can both run for less than one tick each
    /// time. Without the least charge, their turns would never end.
    pub(crate) fn advance(&mut self, mem: &mut Window, now: u64) {
        let used = now.saturating_sub(self.now);
        self.now = self.now.max(now);
        if let Some(thread) = self.current {
            let used = used.max(1);
            let rest = mem.read_word(thread.plus(REST));
            mem.write_word(thread.plus(REST), rest.saturating_sub(used));
            let payer = self.payer(mem, thread);
            if let Some(payer) = payer {
                self.shares.charge(payer, used);
            }
            // A client that has nothing left pays no more. And a server that has no time
            // of its own asks whether the client has some again.
            if !payer.is_some_and(|payer| self.shares.covers(payer)) {
                request::decide(mem, &self.shares, thread);
            }
        }
        self.move_servers(mem, MOST_MOVES);
        self.shares.begin_period(self.now);
    }

    /// Returns when something changes, if the current Thread goes on until then: its turn
    /// ends, the share that pays for it is used up, or a new period begins. If servers are
    /// left to move, that is soon.
    pub(crate) fn deadline(&self, mem: &Window) -> Option<u64> {
        let mut left = self.rest(mem)?;
        if let Some(payer) = self.payer(mem, self.current?)
            && self.shares.covers(payer)
        {
            left = left.min(self.shares.left(payer));
        }
        if self.shares.to_move() != 0 {
            left = left.min(self.soon);
        }
        let end = self.now.saturating_add(left);
        match self.shares.next_period() {
            Some(period) => Some(end.min(period)),
            None => Some(end),
        }
    }

    /// Returns the rest of the current Thread's turn. It can be 0 between
    /// [`Scheduler::advance`] and [`Scheduler::schedule`].
    fn rest(&self, mem: &Window) -> Option<u64> {
        Some(mem.read_word(self.current?.plus(REST)))
    }

    /// Chooses who runs now. If nothing is left of the current Thread's turn, it
    /// first goes to the back of its queue with a new one.
    ///
    /// Otherwise it stays, unless a better one is Ready: one that is covered, if the
    /// current one is not, or one with a higher priority, if both are covered or neither
    /// is. It then goes to the front of its queue and keeps the rest of its turn.
    pub(crate) fn schedule(&mut self, mem: &mut Window) -> Option<PhysAddr> {
        if self.rest(mem) == Some(0) {
            self.end_turn(mem);
        }
        let best = self.best(mem);
        if let Some(current) = self.current {
            let is_better = match best {
                Some(next) => self.rank(mem, next) > self.rank(mem, current),
                None => false,
            };
            if !is_better {
                return Some(current);
            }
            self.current = None;
            store_state(mem, current, State::Ready);
            self.join(mem, current, End::Front);
        }
        let next = best?;
        self.queues.leave(mem, next);
        // It can be a server that the kernel has not moved yet.
        request::leave_empty_client(mem, &self.shares, next);
        store_state(mem, next, State::Running);
        self.current = Some(next);
        Some(next)
    }

    /// Returns the Ready Thread that runs next: a covered one, if there is one.
    fn best(&self, mem: &Window) -> Option<PhysAddr> {
        let (_, thread) = match self.queues.best(mem, self.covered()) {
            Some(covered) => covered,
            None => self.queues.best(mem, Groups::ALL)?,
        };
        Some(thread)
    }

    /// Returns how good a Thread is. The higher one of two is
    /// [better](Scheduler::schedule). A server that the kernel still has to move is not
    /// covered before that, whatever share it uses itself.
    pub(crate) fn rank(&self, mem: &Window, thread: PhysAddr) -> (bool, Priority) {
        let group = match load_state(mem, thread) {
            State::Ready => queue::load_group(mem, thread),
            _ => self.group_of(mem, thread),
        };
        let is_covered = self.covered().contains(group);
        (is_covered, load_priority(mem, thread))
    }

    /// Puts a Thread that is in no queue at the back of the one of its priority,
    /// with a new turn.
    fn join_with_new_turn(&mut self, mem: &mut Window, thread: PhysAddr) {
        mem.write_word(thread.plus(REST), self.turn);
        store_state(mem, thread, State::Ready);
        self.join(mem, thread, End::Back);
    }

    /// Puts a Thread that is in no queue at one end of the one of its priority.
    fn join(&mut self, mem: &mut Window, thread: PhysAddr, end: End) {
        let group = self.group_of(mem, thread);
        self.queues.join(mem, thread, group, end);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::collections::VecDeque;
    use std::vec::Vec;

    use super::*;
    use crate::cap::ObjectType;
    use crate::machine::PROGRAM_END;
    use crate::testing::{Charge, MACHINE, Numbers, Program, START, with_program};

    /// The first program's Thread, which has priority 40.
    const FIRST: PhysAddr = PhysAddr::new(START + 0x800);

    /// Returns the Threads in the queue of a priority, from the first to the last.
    fn queue(program: &Program, priority: u64) -> [Option<PhysAddr>; 3] {
        let priority = Priority::new(priority).unwrap();
        let queues = program.core.threads().queues();
        let mut order = queues.order(program.core.mem(), priority).into_iter();
        [(); 3].map(|()| order.next())
    }

    fn time_left(program: &Program, thread: PhysAddr) -> u64 {
        program.core.mem().read_word(thread.plus(REST))
    }

    fn state(program: &Program, thread: PhysAddr) -> State {
        load_state(program.core.mem(), thread)
    }

    #[test]
    fn a_priority_is_at_most_63() {
        assert_eq!(Priority::new(63), Ok(Priority::HIGHEST));
        assert_eq!(Priority::new(64), Err(Error::InvalidPriority));
        assert_eq!(Priority::new(u64::MAX), Err(Error::InvalidPriority));
    }

    #[test]
    fn the_example_in_the_specification() {
        with_program(|mut program| {
            let [a, b, c] = [(10, 5), (11, 5), (12, 9)]
                .map(|(index, priority)| program.make_thread(index, priority));
            let slots = [10, 11, 12].map(|index| program.slot(index));
            program.core.start(slots[0]).unwrap();
            assert!(!program.core.fault([0; 4]));
            assert_eq!(program.core.schedule(), Some(a));
            program.core.start(slots[1]).unwrap();
            assert_eq!(program.core.schedule(), Some(a), "B has to wait");

            // A has used up its turn.
            program.core.charge(MACHINE.turn);
            assert_eq!(program.core.schedule(), Some(b));
            assert_eq!(queue(&program, 5), [Some(a), None, None]);
            // B starts C.
            program.core.charge(300);
            program.core.start(slots[2]).unwrap();
            assert_eq!(program.core.schedule(), Some(c));
            assert_eq!(queue(&program, 5), [Some(b), Some(a), None]);
            program.check_rules();
            // C has used up its turn, and is the only one of its priority.
            program.core.charge(MACHINE.turn + 1);
            assert_eq!(program.core.schedule(), Some(c));
            assert_eq!(program.core.time_left(), Some(MACHINE.turn));
            // C stops itself. B continues with the rest of its turn.
            program.core.stop(slots[2]).unwrap();
            assert_eq!(program.core.schedule(), Some(b));
            assert_eq!(program.core.time_left(), Some(MACHINE.turn - 300));
            // B yields.
            program.core.yield_now();
            assert_eq!(program.core.schedule(), Some(a));
            assert_eq!(queue(&program, 5), [Some(b), None, None]);
            assert_eq!(time_left(&program, b), MACHINE.turn);
            program.check_rules();
        });
    }

    #[test]
    fn a_turn_ends_when_nothing_is_left_of_it() {
        with_program(|mut program| {
            let other = program.make_thread(10, 40);
            program.core.start(program.slot(10)).unwrap();
            program.core.charge(MACHINE.turn - 2);
            // Using no time at all still counts.
            program.core.charge(0);
            assert_eq!(program.core.time_left(), Some(1));
            assert_eq!(program.core.schedule(), Some(FIRST));
            for used in [1, u64::MAX] {
                program.core.charge(used);
                assert_eq!(program.core.time_left(), Some(0));
                // Its call can still be handled.
                assert_eq!(program.core.current(), Some(FIRST));
                program.check_rules();
            }
            assert_eq!(program.core.schedule(), Some(other));
            assert_eq!(state(&program, FIRST), State::Ready);
            assert_eq!(time_left(&program, FIRST), MACHINE.turn);
            assert_eq!(queue(&program, 40), [Some(FIRST), None, None]);
            program.check_rules();
        });
    }

    #[test]
    fn everybody_pays_for_the_time_from_choice_to_choice() {
        with_program(|mut program| {
            let turn = MACHINE.turn;
            let core = &mut program.core;
            assert_eq!((core.now(), core.deadline()), (0, Some(turn)));
            core.advance(300);
            assert_eq!((core.now(), core.deadline()), (300, Some(turn)));
            // The clock shows the same again. The least charge is 1.
            core.advance(300);
            assert_eq!((core.now(), core.deadline()), (300, Some(turn - 1)));
            // It never goes back, so nobody pays twice for the time from 200 to 300.
            core.advance(200);
            assert_eq!((core.now(), core.deadline()), (300, Some(turn - 2)));

            // Nobody pays for the time in which nobody runs.
            let first = program.slot(2);
            program.core.stop(first).unwrap();
            assert_eq!(program.core.schedule(), None);
            program.core.advance(5000);
            assert_eq!((program.core.now(), program.core.deadline()), (5000, None));
            program.core.start(first).unwrap();
            assert_eq!(program.core.deadline(), None, "it is only Ready");
            assert_eq!(program.core.schedule(), Some(FIRST));
            assert_eq!(program.core.deadline(), Some(5000 + turn));
            // The last moment that a clock can show.
            program.core.advance(u64::MAX);
            assert_eq!(program.core.deadline(), Some(u64::MAX));
            assert_eq!(program.core.schedule(), Some(FIRST));
            assert_eq!(program.core.deadline(), Some(u64::MAX));
            program.check_rules();
        });
    }

    /// The order and the turns of Threads on paper, as `docs/spec/threads.md` says.
    struct Model {
        now: u64,
        current: Option<usize>,
        /// The Threads that are Ready, for each priority.
        ready: [VecDeque<usize>; 3],
        /// The priority of each Thread, and the rest of its turn.
        threads: [(usize, u64); COUNT],
    }

    /// How many Threads the random test has.
    const COUNT: usize = 5;

    impl Model {
        fn is_stopped(&self, thread: usize) -> bool {
            let is_ready = self.ready.iter().any(|queue| queue.contains(&thread));
            !is_ready && self.current != Some(thread)
        }

        fn new_turn(&mut self, thread: usize) {
            self.threads[thread].1 = MACHINE.turn;
            self.ready[self.threads[thread].0].push_back(thread);
        }

        fn schedule(&mut self) {
            if let Some(thread) = self.current.take() {
                if self.threads[thread].1 == 0 {
                    self.new_turn(thread);
                } else {
                    self.ready[self.threads[thread].0].push_front(thread);
                }
            }
            self.current = self.ready.iter_mut().rev().find_map(VecDeque::pop_front);
        }

        fn deadline(&self) -> Option<u64> {
            Some(self.now + self.threads[self.current?].1)
        }
    }

    /// Random steps with 5 Threads and 3 priorities. After each one, the same Thread runs
    /// as on paper, and its turn ends at the same moment.
    #[test]
    fn turns_end_when_the_model_says() {
        let mut numbers = Numbers(0x2545_f491_4f6c_dd1d);
        let [mut ended, mut idle] = [0_u64; 2];
        for _ in 0..if cfg!(miri) { 1 } else { 60 } {
            with_program(|mut program| {
                program.core.stop(program.slot(2)).unwrap();
                let threads: Vec<_> = (0..COUNT as u64)
                    .map(|index| program.make_thread(10 + index, index % 3))
                    .collect();
                let mut model = Model {
                    now: 0,
                    current: None,
                    ready: Default::default(),
                    threads: [0, 1, 2, 3, 4].map(|index| (index % 3, 0)),
                };
                for step in 0..if cfg!(miri) { 40 } else { 400 } {
                    let index = numbers.below(COUNT as u64);
                    let slot = program.slot(10 + index);
                    let index = index as usize;
                    match numbers.below(8) {
                        0..4 => {
                            let left = model.current.map_or(9, |thread| model.threads[thread].1);
                            let passed = numbers.one_of(&[0, 1, 90, 700, left, 3000]);
                            // Sometimes the clock goes back.
                            let back = numbers.one_of(&[0, 0, 0, 50]).min(model.now);
                            program.core.advance(model.now - back + passed);
                            let used = passed.saturating_sub(back);
                            model.now += used;
                            match model.current {
                                Some(thread) => {
                                    let rest = &mut model.threads[thread].1;
                                    *rest = rest.saturating_sub(used.max(1));
                                    ended += u64::from(*rest == 0);
                                }
                                None => idle += used,
                            }
                        }
                        4 | 5 => {
                            program.core.start(slot).unwrap();
                            if model.is_stopped(index) {
                                model.new_turn(index);
                            }
                        }
                        6 => {
                            program.core.stop(slot).unwrap();
                            model.current = model.current.filter(|thread| *thread != index);
                            for queue in &mut model.ready {
                                queue.retain(|thread| *thread != index);
                            }
                        }
                        _ => {
                            program.core.yield_now();
                            if let Some(thread) = model.current.take() {
                                model.new_turn(thread);
                            }
                        }
                    }
                    assert_eq!(program.core.deadline(), model.deadline(), "step {step}");
                    let chosen = program.core.schedule();
                    model.schedule();
                    assert_eq!(chosen, model.current.map(|thread| threads[thread]));
                    assert_eq!(program.core.now(), model.now);
                    assert_eq!(program.core.deadline(), model.deadline(), "step {step}");
                    let is_later = model.deadline().is_none_or(|deadline| deadline > model.now);
                    assert!(is_later, "the timer would fire at once, for ever");
                }
                program.check_rules();
            });
        }
        assert!(cfg!(miri) || ended > 100 && idle > 10_000);
    }

    #[test]
    fn start_does_nothing_for_a_thread_that_was_started() {
        with_program(|mut program| {
            let other = program.make_thread(10, 40);
            let slots = [2, 10].map(|index| program.slot(index));
            program.core.start(slots[1]).unwrap();
            program.core.charge(10);
            for slot in slots {
                program.core.start(slot).unwrap();
            }
            assert_eq!(program.core.time_left(), Some(MACHINE.turn - 10));
            assert_eq!(queue(&program, 40), [Some(other), None, None]);
            // It also does not look at the slots of such a Thread.
            let own = program.core.thread_slot(slots[1], 1).unwrap();
            program.core.delete(own);
            assert_eq!(program.core.start(slots[1]), Ok(()));
            program.core.stop(slots[1]).unwrap();
            assert_eq!(program.core.start(slots[1]), Err(Error::NotConfigured));
        });
    }

    #[test]
    fn any_place_in_a_queue_can_become_free() {
        for (stopped, rest) in [(0, [1, 2]), (1, [0, 2]), (2, [0, 1])] {
            with_program(|mut program| {
                let threads = [10, 11, 12].map(|index| {
                    let thread = program.make_thread(index, 7);
                    program.core.start(program.slot(index)).unwrap();
                    thread
                });
                let slot = program.slot(10 + stopped);
                program.core.stop(slot).unwrap();
                let [first, second] = rest.map(|index: usize| Some(threads[index]));
                assert_eq!(queue(&program, 7), [first, second, None]);
                program.check_rules();
                program.core.start(slot).unwrap();
                assert_eq!(queue(&program, 7)[..2], [first, second]);
                assert!(queue(&program, 7)[2].is_some(), "it is the last one now");
            });
        }
    }

    #[test]
    fn a_new_priority_takes_effect_at_once() {
        with_program(|mut program| {
            let [a, b] = [10, 11].map(|index| {
                let thread = program.make_thread(index, 7);
                program.core.start(program.slot(index)).unwrap();
                thread
            });
            let priority = |raw| Priority::new(raw).unwrap();
            // The same priority again also means the back of the queue.
            let slot = program.slot(10);
            program.core.set_priority(slot, priority(7)).unwrap();
            assert_eq!(queue(&program, 7), [Some(b), Some(a), None]);
            program.core.set_priority(slot, priority(30)).unwrap();
            assert_eq!(queue(&program, 7), [Some(b), None, None]);
            assert_eq!(queue(&program, 30), [Some(a), None, None]);
            assert_eq!(program.core.schedule(), Some(FIRST));

            // The current Thread falls behind, to the front of its new queue.
            program.core.charge(1);
            let own = program.slot(2);
            program.core.set_priority(own, priority(7)).unwrap();
            assert_eq!(program.core.current(), Some(FIRST));
            assert_eq!(program.core.schedule(), Some(a));
            assert_eq!(queue(&program, 7), [Some(FIRST), Some(b), None]);
            assert_eq!(time_left(&program, FIRST), MACHINE.turn - 1);
            program.check_rules();
        });
    }

    #[test]
    fn a_dying_thread_leaves_its_queue() {
        with_program(|mut program| {
            let [a, b, c] = [10, 11, 12].map(|index| {
                let thread = program.make_thread(index, 40);
                program.core.start(program.slot(index)).unwrap();
                thread
            });
            program.core.delete(program.slot(11));
            assert_eq!(queue(&program, 40), [Some(a), Some(c), None]);
            assert_eq!(state(&program, b), State::Stopped);
            // It is dying, but not empty yet.
            assert!(program.core.oldest_dying().is_some());
            program.check_rules();
            for index in [2, 10, 12] {
                program.core.delete(program.slot(index));
            }
            assert_eq!(program.core.schedule(), None);
        });
    }

    #[test]
    fn a_fault_stops_only_the_current_thread() {
        with_program(|mut program| {
            let other = program.make_thread(10, 1);
            program.core.start(program.slot(10)).unwrap();
            assert!(!program.core.fault([0; 4]), "nobody is told");
            assert_eq!(state(&program, FIRST), State::Stopped);
            assert_eq!(program.core.schedule(), Some(other));
            // It can be prepared and started again.
            let first = program.slot(2);
            let entry = ProgramAddr::new(0x9000).unwrap();
            program.core.set_registers(first, entry, 1, 2).unwrap();
            program.core.start(first).unwrap();
            assert_eq!(program.core.schedule(), Some(FIRST));
            let registers = program.core.registers().unwrap();
            assert_eq!(registers[MACHINE.registers.instruction], 0x9000);
        });
    }

    #[test]
    fn set_registers_replaces_all_of_them() {
        with_program(|mut program| {
            program.retype(ObjectType::Thread(ThreadSize::Small), 1, 10);
            let (thread, slot) = (program.object(10), program.slot(10));
            let new = load_registers(program.core.mem(), thread);
            assert_eq!(new, MACHINE.registers.initial);

            store_registers(program.core.mem_mut(), thread, &[9; REGISTERS]);
            let last = PROGRAM_END - 1;
            let entry = ProgramAddr::new(last).unwrap();
            program
                .core
                .set_registers(slot, entry, u64::MAX, 5)
                .unwrap();
            let mut expected = MACHINE.registers.initial;
            expected[MACHINE.registers.instruction] = last;
            expected[MACHINE.registers.stack] = u64::MAX;
            expected[MACHINE.registers.arguments[0]] = 5;
            assert_eq!(load_registers(program.core.mem(), thread), expected);

            let past = ProgramAddr::new(PROGRAM_END);
            assert_eq!(past, Err(Error::InvalidAddress));
            let running = program.core.set_registers(program.slot(2), entry, 0, 0);
            assert_eq!(running, Err(Error::NotStopped));
        });
    }

    #[test]
    fn registers_are_saved_in_the_current_thread() {
        with_program(|mut program| {
            let mut registers = [0; REGISTERS];
            for (value, register) in (100..).zip(&mut registers) {
                *register = value;
            }
            program.core.save_registers(&registers);
            assert_eq!(program.core.registers(), Some(registers));
            // The fields on both sides of them stay as they were.
            assert_eq!(program.core.time_left(), Some(MACHINE.turn));
            program.check_rules();
        });
    }

    #[test]
    fn attach_replaces_what_the_slot_held() {
        with_program(|mut program| {
            program.make_thread(10, 1);
            program.retype(ObjectType::AddressSpace, 1, 11);
            let (thread, space) = (program.slot(10), program.slot(11));
            program.core.attach(thread, 2, space).unwrap();
            let held = program.core.thread_slot(thread, 2).unwrap();
            assert_eq!(
                program.core.cap(held).object(),
                program.core.cap(space).object()
            );
            assert_eq!(program.core.first_child(space), Some(held));
            assert_eq!(program.core.top_table(), Some(program.object(3)));

            // The current Thread changes its own address space.
            program.core.attach(program.slot(2), 2, space).unwrap();
            assert_eq!(program.core.top_table(), Some(program.object(11)));
            program.check_rules();

            let table = program.table;
            for (thread, index, source, error) in [
                (thread, 0, table, Error::InvalidSlot),
                (thread, 4, table, Error::InvalidSlot),
                (thread, 3, table, Error::WrongKind),
                (thread, 3, program.slot(50), Error::EmptySlot),
                (program.slot(50), 1, table, Error::EmptySlot),
                (table, 1, table, Error::WrongKind),
                (thread, 1, program.slot(50), Error::EmptySlot),
                (thread, 1, space, Error::WrongKind),
                (thread, 2, table, Error::WrongKind),
            ] {
                assert_eq!(program.core.attach(thread, index, source), Err(error));
            }
            assert_eq!(
                program.core.cap(held).object(),
                program.core.cap(space).object()
            );
        });
    }

    #[test]
    fn a_thread_can_attach_a_capability_from_the_table_it_gives_up() {
        with_program(|mut program| {
            // A Thread whose own table, in slot 1 of it, has no other capability.
            let size = SizeBits::new(8).unwrap();
            program.retype(ObjectType::CapTable(size), 2, 10);
            program.make_thread(12, 1);
            let thread = program.slot(12);
            let inside = program.core.slot(program.slot(10), 1).unwrap();
            program.core.move_cap(program.slot(11), inside).unwrap();
            program.core.attach(thread, 1, program.slot(10)).unwrap();
            program.core.delete(program.slot(10));

            program.core.attach(thread, 1, inside).unwrap();
            assert!(program.core.oldest_dying().is_some(), "the old table dies");
            program.check_rules();
            let _ = program.core.sweep(&mut crate::testing::steps(100));
            // The copy outlives its source.
            let held = program.core.thread_slot(thread, 1).unwrap();
            assert!(program.core.slot(held, 3).is_ok());
            program.check_rules();
        });
    }

    #[test]
    #[should_panic(expected = "is not a state")]
    fn a_state_without_meaning_stops_the_kernel() {
        with_program(|mut program| {
            program.core.mem_mut().write_word(FIRST.plus(STATE), 10);
            program.core.fault([0; 4]);
        });
    }
}
