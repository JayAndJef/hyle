//! Threads: the fields in their RAM, the queues they wait in, and the choice of
//! who runs next.
//!
//! | Bytes of a Thread | Hold |
//! |---|---|
//! | 0 to 255 | The header and three slots, as in every container |
//! | 256 | The [`State`], from 0 to 9 |
//! | 264 | The [`Priority`] |
//! | 272, 280 | The next and the previous Thread in the queue where it is |
//! | 288 to 479 | The saved registers |
//! | 480 | The rest of its turn, in units of the timer |
//! | 488 to 551 | What it waits for: see `message` |
//! | 552 | The [`ThreadSize`]: 0 for 2,048 bytes, 1 for 4,096 |
//! | 560 to 575 | Not used, all zero |
//! | 576 to the end | The vector registers, and zeros after them |
//!
//! `docs/spec/threads.md` specifies the order in which Threads run. The functions
//! here keep rule 16 of the invariants. They take the address of a live Thread:
//! the caller has it from a capability, from [`Scheduler::current`], or from the
//! object where the Thread waits.

use abi::Error;

use crate::addr::{PhysAddr, ProgramAddr, SizeBits};
use crate::cap::ThreadSize;
use crate::machine::{REGISTERS, RegisterFormat, VectorFormat};
use crate::mem::Window;
use crate::message;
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
/// Where the vector registers start.
const FIRST_VECTOR: u64 = 576;

/// How many priorities there are, and so how many queues.
const PRIORITIES: usize = 64;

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
    pub const fn new(raw: u64) -> Result<Self, Error> {
        if raw <= Self::HIGHEST.0 {
            Ok(Self(raw))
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
    fn index(self) -> usize {
        // At most 63, so it always fits.
        usize::try_from(self.0).unwrap_or(0)
    }

    /// Returns the bit that stands for this priority.
    const fn bit(self) -> u64 {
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

/// The two ends of one queue. The links between them are in the Threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Queue {
    /// The Thread that runs next.
    pub first: Option<PhysAddr>,
    /// The Thread that runs last.
    pub last: Option<PhysAddr>,
}

impl Queue {
    /// A queue without Threads.
    const EMPTY: Self = Self {
        first: None,
        last: None,
    };
}

/// The Threads that are Ready: one queue for each priority.
#[derive(Debug)]
pub(crate) struct Queues {
    /// The ends of each queue, in the order of the priorities.
    ends: [Queue; PRIORITIES],
    /// Bit `n` is set if the queue of priority `n` is not empty. So the highest
    /// one is found in one instruction.
    ready: u64,
}

impl Queues {
    /// No Thread is Ready.
    const EMPTY: Self = Self {
        ends: [Queue::EMPTY; PRIORITIES],
        ready: 0,
    };

    /// Returns the ends of the queue of a priority.
    pub(crate) fn queue(&self, priority: Priority) -> Queue {
        self.ends
            .get(priority.index())
            .copied()
            .unwrap_or(Queue::EMPTY)
    }

    /// Reports whether the queue of a priority is marked as not empty.
    pub(crate) const fn is_marked(&self, priority: Priority) -> bool {
        self.ready & priority.bit() != 0
    }

    /// Changes the ends of a queue, and its mark with them. Nothing else changes
    /// either of the two.
    fn set_queue(&mut self, priority: Priority, queue: Queue) {
        if let Some(ends) = self.ends.get_mut(priority.index()) {
            *ends = queue;
        }
        if queue.first.is_some() {
            self.ready |= priority.bit();
        } else {
            self.ready &= !priority.bit();
        }
    }

    /// Returns the highest priority whose queue is not empty.
    fn highest(&self) -> Option<Priority> {
        let bit = self.ready.checked_ilog2()?;
        Some(Priority(u64::from(bit)))
    }

    /// Adds a Thread at the back of a queue. It must not be in any queue.
    fn push_back(&mut self, mem: &mut Window, priority: Priority, thread: PhysAddr) {
        let mut queue = self.queue(priority);
        store_link(mem, thread, NEXT, None);
        store_link(mem, thread, PREVIOUS, queue.last);
        match queue.last {
            Some(last) => store_link(mem, last, NEXT, Some(thread)),
            None => queue.first = Some(thread),
        }
        queue.last = Some(thread);
        self.set_queue(priority, queue);
    }

    /// Adds a Thread at the front of a queue. It must not be in any queue.
    fn push_front(&mut self, mem: &mut Window, priority: Priority, thread: PhysAddr) {
        let mut queue = self.queue(priority);
        store_link(mem, thread, PREVIOUS, None);
        store_link(mem, thread, NEXT, queue.first);
        match queue.first {
            Some(first) => store_link(mem, first, PREVIOUS, Some(thread)),
            None => queue.last = Some(thread),
        }
        queue.first = Some(thread);
        self.set_queue(priority, queue);
    }

    /// Takes a Thread out of the queue it is in, and clears its links.
    fn remove(&mut self, mem: &mut Window, priority: Priority, thread: PhysAddr) {
        let mut queue = self.queue(priority);
        let next = load_link(mem, thread, NEXT);
        let previous = load_link(mem, thread, PREVIOUS);
        match previous {
            Some(other) => store_link(mem, other, NEXT, next),
            None => queue.first = next,
        }
        match next {
            Some(other) => store_link(mem, other, PREVIOUS, previous),
            None => queue.last = previous,
        }
        store_link(mem, thread, NEXT, None);
        store_link(mem, thread, PREVIOUS, None);
        self.set_queue(priority, queue);
    }
}

/// Who runs, who is Ready, and how long a turn is.
#[derive(Debug)]
pub(crate) struct Scheduler {
    /// The Thread that is Running.
    current: Option<PhysAddr>,
    /// The Threads that are Ready.
    queues: Queues,
    /// The length of a turn, in units of the timer. Never 0.
    turn: u64,
    /// The position of the register that takes the result of a call. A Thread can
    /// be stopped while it waits in a call, and must find an error there later.
    result: usize,
}

impl Scheduler {
    /// Starts without any Thread.
    pub(crate) const fn new(turn: u64, result: usize) -> Self {
        Self {
            current: None,
            queues: Queues::EMPTY,
            turn,
            result,
        }
    }

    /// Forgets which Thread is the last one in a queue, to test that somebody
    /// notices.
    #[cfg(test)]
    pub(crate) fn forget_last(&mut self, priority: Priority) {
        self.queues.ends[priority.index()].last = None;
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

    /// Makes a Stopped Thread Ready, with a new turn. Leaves any other as it is.
    pub(crate) fn start(&mut self, mem: &mut Window, thread: PhysAddr) {
        if load_state(mem, thread) == State::Stopped {
            self.join_with_new_turn(mem, thread);
        }
    }

    /// Lets a Thread go on whose wait is over. It goes to the front of the queue
    /// of its priority and keeps the rest of its turn. If nothing is left of that,
    /// it goes to the back with a new one.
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
        if mem.read_word(thread.plus(REST)) == 0 {
            self.join_with_new_turn(mem, thread);
            return;
        }
        store_state(mem, thread, State::Ready);
        let priority = load_priority(mem, thread);
        self.queues.push_front(mem, priority, thread);
    }

    /// Makes a Thread Stopped, whatever it did before. If it waited in a call, that
    /// call has the error as its result when somebody starts the Thread again.
    pub(crate) fn stop(&mut self, mem: &mut Window, thread: PhysAddr) {
        match load_state(mem, thread) {
            State::Stopped => {}
            State::Ready => {
                let priority = load_priority(mem, thread);
                self.queues.remove(mem, priority, thread);
            }
            State::Running => self.current = None,
            State::Sending
            | State::Calling
            | State::Faulting
            | State::Receiving
            | State::AwaitingAnswer
            | State::AwaitingFaultAnswer
            | State::AwaitingSignal => {
                // It is Stopped in any case, whether it waited in a call or not.
                let _was_in_a_call = message::end_wait(mem, thread, self.result);
            }
        }
        store_state(mem, thread, State::Stopped);
    }

    /// Changes the priority of a Thread. A Ready one goes to the back of its new
    /// queue.
    pub(crate) fn set_priority(&mut self, mem: &mut Window, thread: PhysAddr, priority: Priority) {
        let is_ready = load_state(mem, thread) == State::Ready;
        if is_ready {
            let old = load_priority(mem, thread);
            self.queues.remove(mem, old, thread);
        }
        mem.write_word(thread.plus(PRIORITY), priority.get());
        if is_ready {
            self.queues.push_back(mem, priority, thread);
        }
    }

    /// Ends the turn of the current Thread, which is Ready then.
    pub(crate) fn end_turn(&mut self, mem: &mut Window) {
        if let Some(thread) = self.current {
            self.current = None;
            self.join_with_new_turn(mem, thread);
        }
    }

    /// Takes `used` units off the turn of the current Thread, at least 1. It stays
    /// current even if nothing is left, so that its call can still be handled.
    ///
    /// Two Threads that wake each other can both run for less than one unit each
    /// time. Without the least charge, their turns would never end.
    pub(crate) fn charge(&self, mem: &mut Window, used: u64) {
        if let Some(thread) = self.current {
            let rest = mem.read_word(thread.plus(REST));
            mem.write_word(thread.plus(REST), rest.saturating_sub(used.max(1)));
        }
    }

    /// Returns the rest of the current Thread's turn. It can be 0 between
    /// [`Scheduler::charge`] and [`Scheduler::schedule`].
    pub(crate) fn time_left(&self, mem: &Window) -> Option<u64> {
        Some(mem.read_word(self.current?.plus(REST)))
    }

    /// Chooses who runs now. If nothing is left of the current Thread's turn, it
    /// first goes to the back of its queue with a new one.
    ///
    /// Otherwise it stays, unless one with a higher priority is Ready. It then goes
    /// to the front of its queue and keeps the rest of its turn.
    pub(crate) fn schedule(&mut self, mem: &mut Window) -> Option<PhysAddr> {
        if self.time_left(mem) == Some(0) {
            self.end_turn(mem);
        }
        let highest = self.queues.highest();
        if let Some(current) = self.current {
            let own = load_priority(mem, current);
            // `None` is less than any priority.
            if highest <= Some(own) {
                return Some(current);
            }
            self.current = None;
            store_state(mem, current, State::Ready);
            self.queues.push_front(mem, own, current);
        }
        let priority = highest?;
        let next = self.queues.queue(priority).first?;
        self.queues.remove(mem, priority, next);
        store_state(mem, next, State::Running);
        self.current = Some(next);
        Some(next)
    }

    /// Puts a Thread that is in no queue at the back of the one of its priority,
    /// with a new turn.
    fn join_with_new_turn(&mut self, mem: &mut Window, thread: PhysAddr) {
        mem.write_word(thread.plus(REST), self.turn);
        store_state(mem, thread, State::Ready);
        let priority = load_priority(mem, thread);
        self.queues.push_back(mem, priority, thread);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;
    use crate::cap::ObjectType;
    use crate::machine::PROGRAM_END;
    use crate::mem::testing::with_window;
    use crate::testing::{MACHINE, Program, START, with_program};

    /// The first program's Thread, which has priority 40.
    const FIRST: PhysAddr = PhysAddr::new(START + 0x800);

    /// Returns the Threads in the queue of a priority, from the first to the last.
    fn queue(program: &Program, priority: u64) -> [Option<PhysAddr>; 3] {
        let priority = Priority::new(priority).unwrap();
        let mem = program.core.mem();
        let mut next = program.core.threads().queues().queue(priority).first;
        [(); 3].map(|()| {
            let thread = next?;
            next = load_link(mem, thread, NEXT);
            Some(thread)
        })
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

    /// Three Threads that are only RAM. No capability names them.
    const THREE: [PhysAddr; 3] = [
        PhysAddr::new(0x1000),
        PhysAddr::new(0x1800),
        PhysAddr::new(0x2000),
    ];

    /// Checks that a queue holds exactly `expected`, in this order, with links that
    /// agree, and is marked as it should be.
    fn check_queue(mem: &Window, queues: &Queues, priority: Priority, expected: &[PhysAddr]) {
        let ends = Queue {
            first: expected.first().copied(),
            last: expected.last().copied(),
        };
        assert_eq!(queues.queue(priority), ends);
        assert_eq!(queues.is_marked(priority), !expected.is_empty());
        let mut previous = None;
        for (position, thread) in expected.iter().enumerate() {
            let next = expected.get(position + 1).copied();
            assert_eq!(load_link(mem, *thread, PREVIOUS), previous);
            assert_eq!(load_link(mem, *thread, NEXT), next);
            previous = Some(*thread);
        }
    }

    /// Adds three Threads, each at either end, and takes any one out again. These are
    /// all ways to do that with a queue of up to three.
    ///
    /// All of this has one priority: the next test shows that the queues do not
    /// disturb each other.
    #[test]
    fn a_queue_keeps_its_order() {
        let priority = Priority::HIGHEST;
        for (ends, taken) in (0..8).flat_map(|ends| [(ends, 0), (ends, 1), (ends, 2)]) {
            with_window(0x1000, 2, |mut mem| {
                let mut queues = Queues::EMPTY;
                let mut order = Vec::new();
                for (number, thread) in THREE.into_iter().enumerate() {
                    if ends >> number & 1 == 0 {
                        queues.push_back(&mut mem, priority, thread);
                        order.push(thread);
                    } else {
                        queues.push_front(&mut mem, priority, thread);
                        order.insert(0, thread);
                    }
                    check_queue(&mem, &queues, priority, &order);
                }
                let gone = order.remove(taken);
                queues.remove(&mut mem, priority, gone);
                check_queue(&mem, &queues, priority, &order);
                assert_eq!(load_link(&mem, gone, NEXT), None);
                assert_eq!(load_link(&mem, gone, PREVIOUS), None);
            });
        }
    }

    /// The marks and the ends agree for every queue after any change, and only the
    /// queue that was changed differs. Tries every pair of priorities.
    #[test]
    fn a_mark_says_whether_its_queue_is_empty() {
        let some = Queue {
            first: Some(THREE[0]),
            last: Some(THREE[1]),
        };
        for (one, other) in (0..64).flat_map(|one| (0..64).map(move |other| (one, other))) {
            let [one, other] = [one, other].map(|raw| Priority::new(raw).unwrap());
            let mut queues = Queues::EMPTY;
            queues.set_queue(one, some);
            assert!(queues.is_marked(one));
            assert_eq!(queues.highest(), Some(one));
            assert!(other == one || !queues.is_marked(other));
            queues.set_queue(other, some);
            assert!(queues.is_marked(one) && queues.is_marked(other));
            assert_eq!(queues.highest(), Some(one.max(other)));
            queues.set_queue(one, Queue::EMPTY);
            assert!(!queues.is_marked(one));
            assert_eq!(queues.is_marked(other), one != other);
            assert_eq!(queues.queue(other).first.is_some(), one != other);
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// The highest mark is found whatever other marks there are.
    #[kani::proof]
    fn the_highest_queue_is_found() {
        let queues = Queues {
            ready: kani::any(),
            ..Queues::EMPTY
        };
        let any = Priority::new(kani::any());
        // TRUST: `Priority::new` makes every priority there is.
        kani::assume(any.is_ok());
        let any = any.unwrap_or(Priority::HIGHEST);
        match queues.highest() {
            Some(highest) => {
                assert!(queues.is_marked(highest));
                assert!(any <= highest || !queues.is_marked(any));
            }
            None => assert!(!queues.is_marked(any)),
        }
    }
}
