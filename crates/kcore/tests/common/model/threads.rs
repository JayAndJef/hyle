//! Threads and their turns, as `docs/spec/threads.md` describes them.

use std::collections::BTreeMap;

use abi::Error;
use kcore::cap::Rights;
use kcore::machine::{Machine, REGISTERS, RegisterFormat};

use super::{Capability, Held, Kind, Model, PAGE, SLOT};
use crate::common::Deed;
use crate::common::machine::LONG;

/// "A Thread has a priority from 0 to 63."
const HIGHEST: u64 = 63;

/// The Threads in each queue, by priority.
pub type Priorities = BTreeMap<u64, Vec<u64>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Stopped,
    Ready,
    Running,
    /// In `send`, at the Endpoint `at`. The kernel must remember the badge of the
    /// capability, because the capability can go away.
    Sending {
        at: u64,
        badge: u64,
    },
    /// In `call`, and nobody has received the message.
    Calling {
        at: u64,
        badge: u64,
    },
    /// After a fault, and nobody has received the message with these words.
    Faulting {
        at: u64,
        badge: u64,
        words: [u64; 4],
    },
    /// In `recv` or `reply_recv`.
    Receiving {
        at: u64,
        reply: Option<u64>,
    },
    /// In `call`, after the message has arrived through the Endpoint `via`.
    AwaitingAnswer {
        via: u64,
        reply: u64,
    },
    /// After a fault, once the message has arrived through the Endpoint `via`.
    AwaitingFaultAnswer {
        via: u64,
        reply: u64,
    },
    /// In `wait`, at the Notification `at`.
    AwaitingSignal {
        at: u64,
    },
}

impl State {
    /// Returns the Endpoint or Notification where the Thread is in a queue.
    pub fn at(self) -> Option<u64> {
        match self {
            Self::Sending { at, .. }
            | Self::Calling { at, .. }
            | Self::Faulting { at, .. }
            | Self::Receiving { at, .. }
            | Self::AwaitingSignal { at } => Some(at),
            _ => None,
        }
    }

    /// Returns the Endpoint whose caller the Thread is.
    pub fn via(self) -> Option<u64> {
        match self {
            Self::AwaitingAnswer { via, .. } | Self::AwaitingFaultAnswer { via, .. } => Some(via),
            _ => None,
        }
    }

    /// Returns the Reply that the Thread names.
    pub fn reply(self) -> Option<u64> {
        match self {
            Self::Receiving { reply, .. } => reply,
            Self::AwaitingAnswer { reply, .. } | Self::AwaitingFaultAnswer { reply, .. } => {
                Some(reply)
            }
            _ => None,
        }
    }

    /// Returns the name without the details.
    pub fn name(self) -> &'static str {
        match self {
            Self::Stopped => "Stopped",
            Self::Ready => "Ready",
            Self::Running => "Running",
            Self::Sending { .. } => "Sending",
            Self::Calling { .. } => "Calling",
            Self::Faulting { .. } => "Faulting",
            Self::Receiving { .. } => "Receiving",
            Self::AwaitingAnswer { .. } => "AwaitingAnswer",
            Self::AwaitingFaultAnswer { .. } => "AwaitingFaultAnswer",
            Self::AwaitingSignal { .. } => "AwaitingSignal",
        }
    }

    /// Reports whether the Thread waits for a message, an answer or a signal.
    pub fn waits(self) -> bool {
        self.at().is_some() || self.reply().is_some()
    }
}

/// What the tests compare of a live Thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Thread {
    pub state: State,
    pub priority: u64,
    /// The rest of its turn. `None` for a Stopped Thread, which gets a new turn
    /// before it runs again. 0 is possible while it waits, and for the current
    /// Thread until the kernel chooses again.
    pub left: Option<u64>,
    pub registers: [u64; REGISTERS],
    /// Whether it has 4,096 bytes instead of 2,048.
    pub is_large: bool,
}

/// What a program finds in its registers for floating point and vectors. The tests
/// fill all of them with one number, the mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Contents {
    /// The first values of a new Thread.
    First,
    /// All of them hold this number.
    Mark(u64),
    /// Anything else. The model never says this.
    Rubbish,
}

/// What a program sees when it looks at those registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vectors {
    /// Whether it can use those of AVX-512 too.
    pub is_large: bool,
    pub contents: Contents,
}

/// The parts of a [`Machine`] that Threads need.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rules {
    turn: u64,
    pub(super) format: RegisterFormat,
    /// The address for interrupt messages, and the value for interrupt 0.
    pub(super) message: (u64, u64),
    /// How often the clock ticks in a second.
    pub(super) ticks_per_second: u64,
}

impl Rules {
    pub(super) fn new(machine: &Machine) -> Self {
        Self {
            turn: machine.turn,
            format: machine.registers,
            message: (machine.message_address, machine.first_vector),
            ticks_per_second: machine.ticks_per_second,
        }
    }

    /// "Every new Thread starts here", which is Stopped. "A new Thread has 0."
    pub(super) fn new_thread(&self, bits: u8) -> Thread {
        Thread {
            state: State::Stopped,
            priority: 0,
            left: None,
            registers: self.format.initial,
            is_large: bits == 12,
        }
    }
}

impl Model {
    /// Makes the Thread of the first program.
    pub fn boot_thread(&mut self, target: u64, object: u64) {
        self.containers.insert(object, (Kind::Thread, 11));
        self.threads.insert(object, self.rules.new_thread(11));
        self.boot_cap(target, Capability::first(Kind::Thread, object, 11, false));
    }

    /// Checks the numbers of a call. "errors in the numbers it was given" come
    /// before everything else.
    pub fn numbers<S>(deed: &Deed<S>) -> Result<(), Error> {
        match deed {
            Deed::MapPage { address, .. } if address % PAGE != 0 => Err(Error::InvalidAddress),
            Deed::MapPage { address, .. } | Deed::MapTable { address, .. } => {
                Self::check_address(*address)
            }
            Deed::SetRegisters { entry, .. } => Self::check_address(*entry),
            Deed::Attach { index, .. } if !(1..=3).contains(index) => Err(Error::InvalidSlot),
            Deed::SetPriority { priority, .. } if *priority > HIGHEST => {
                Err(Error::InvalidPriority)
            }
            _ => Ok(()),
        }
    }

    /// Makes one of the short calls of M3, on slots that were found.
    pub fn act(&mut self, deed: &Deed<u64>) -> Result<(), Error> {
        Self::numbers(deed)?;
        match *deed {
            Deed::MapPage {
                page,
                space,
                address,
                access,
                combine,
            } => self.map_page(page, space, address, access, combine),
            Deed::MapTable {
                table,
                space,
                address,
            } => self.map_table(table, space, address),
            Deed::Unmap { slot } => self.unmap(slot),
            Deed::Attach {
                thread,
                index,
                source,
            } => self.attach(thread, index, source),
            Deed::SetRegisters {
                thread,
                entry,
                stack,
                argument,
            } => {
                let format = self.rules.format;
                let (address, thread) = self.thread_in(thread)?;
                if thread.state != State::Stopped {
                    return Err(Error::NotStopped);
                }
                thread.registers = format.initial;
                thread.registers[format.instruction] = entry;
                thread.registers[format.stack] = stack;
                thread.registers[format.arguments[0]] = argument;
                // "All other registers and flags become as at the start of the first
                // program, also those for floating point".
                self.marks.remove(&address);
                Ok(())
            }
            Deed::SetPriority { thread, priority } => self.set_priority(thread, priority),
            Deed::BootStart { thread, priority } => {
                let (_, before) = self.thread_in(thread)?;
                let old = before.priority;
                self.set_priority(thread, priority)?;
                let result = self.start(thread);
                if result.is_err() {
                    // A call that returns an error has changed nothing.
                    self.set_priority(thread, old)?;
                }
                result
            }
            Deed::Start { thread } => self.start(thread),
            Deed::Stop { thread } => {
                let (address, _) = self.thread_in(thread)?;
                self.halt(address, "is stopped");
                Ok(())
            }
            Deed::Yield => {
                if let Some(address) = self.current.take() {
                    self.join_back_with_new_turn(address);
                }
                Ok(())
            }
            // The design: "It only subtracts, at least 1 and never below 0."
            Deed::Charge(used) => {
                if let Some(address) = self.current {
                    let thread = self.threads.get_mut(&address).unwrap();
                    let left = thread.left.unwrap();
                    thread.left = Some(left.saturating_sub(used.max(1)));
                }
                self.time_passes(used.min(LONG));
                Ok(())
            }
            Deed::Save(registers) => {
                if let Some(address) = self.current {
                    self.threads.get_mut(&address).unwrap().registers = registers;
                }
                Ok(())
            }
        }
    }

    /// Returns the Thread that the capability in `slot` names.
    fn thread_in(&mut self, slot: u64) -> Result<(u64, &mut Thread), Error> {
        let address = self.cap_of(slot, Kind::Thread)?.address;
        Ok((address, self.threads.get_mut(&address).unwrap()))
    }

    fn attach(&mut self, thread: u64, index: u64, source: u64) -> Result<(), Error> {
        let (address, _) = self.thread_in(thread)?;
        let kind = match index {
            1 => Kind::CapTable,
            2 => Kind::AddressSpace,
            _ => Kind::Endpoint,
        };
        let cap = self.cap_of(source, kind)?;
        if kind == Kind::Endpoint && !cap.rights.unwrap().write {
            return Err(Error::MissingRight);
        }
        let slot = address + index * SLOT;
        self.delete(slot);
        self.copy(source, slot, Rights::ALL, 0)
    }

    fn set_priority(&mut self, thread: u64, priority: u64) -> Result<(), Error> {
        let (address, thread) = self.thread_in(thread)?;
        thread.priority = priority;
        if thread.state == State::Ready {
            // "A Ready one goes to the back of its new queue." Nothing is said
            // about its turn, so it keeps the rest of it.
            self.leave_queue(address);
            self.queues.entry(priority).or_default().push(address);
        }
        Ok(())
    }

    fn start(&mut self, thread: u64) -> Result<(), Error> {
        let (address, thread) = self.thread_in(thread)?;
        if thread.state != State::Stopped {
            return Ok(());
        }
        for (index, kind) in [(1, Kind::CapTable), (2, Kind::AddressSpace)] {
            let held = self.cap_of(address + index * SLOT, kind);
            held.map_err(|_| Error::NotConfigured)?;
        }
        self.join_back_with_new_turn(address);
        Ok(())
    }

    /// Puts a Thread that is in no queue at the back of the one of its priority.
    pub(super) fn join_back_with_new_turn(&mut self, address: u64) {
        self.set_state(address, State::Ready);
        let thread = self.threads.get_mut(&address).unwrap();
        thread.left = Some(self.rules.turn);
        let queue = self.queues.entry(thread.priority).or_default();
        queue.push(address);
    }

    pub(super) fn leave_queue(&mut self, address: u64) {
        for queue in self.queues.values_mut() {
            queue.retain(|other| *other != address);
        }
        self.queues.retain(|_, queue| !queue.is_empty());
    }

    /// Makes a Thread Stopped, whatever its state. If it waits, the wait ends, and
    /// `why` says for the tally what has happened.
    pub(super) fn halt(&mut self, address: u64, why: &str) {
        self.end_request(address);
        self.end_wait(address, why);
        self.leave_queue(address);
        self.set_state(address, State::Stopped);
    }

    /// Changes the state of a Thread, which has left every list it was in.
    pub(super) fn set_state(&mut self, address: u64, state: State) {
        if state != State::Running {
            self.current = self.current.filter(|current| *current != address);
        }
        let thread = self.threads.get_mut(&address).unwrap();
        thread.state = state;
        if state == State::Stopped {
            thread.left = None;
            // "when somebody stops the caller or the server".
            self.end_request(address);
        }
    }

    /// "A dying Thread never runs again, from the moment its last capability is
    /// deleted." Does nothing for a CapTable.
    pub(super) fn forget_thread(&mut self, address: u64) {
        if self.threads.contains_key(&address) {
            self.halt(address, "dies");
            self.threads.remove(&address);
            self.marks.remove(&address);
        }
    }

    /// The program of the current Thread looks at its vector registers, and then puts
    /// `mark` into all of them. "Whenever a program runs, the registers hold the values
    /// of its own Thread."
    pub fn use_vectors(&mut self, mark: u64) -> Option<Vectors> {
        let thread = self.current?;
        let old = self.marks.insert(thread, mark);
        Some(Vectors {
            is_large: self.threads[&thread].is_large,
            contents: old.map_or(Contents::First, Contents::Mark),
        })
    }

    /// Returns the number that a Thread has in its vector registers, or `None` for
    /// the first values.
    pub fn mark(&self, thread: u64) -> Option<u64> {
        self.marks.get(&thread).copied()
    }

    /// "The kernel always runs a Thread with the highest priority among those
    /// that are Ready or Running."
    pub fn schedule(&mut self) -> Option<u64> {
        // "When it is used up, the Thread goes to the back of its queue and gets a
        // new turn."
        if let Some(current) = self.current
            && self.threads[&current].left == Some(0)
        {
            self.current = None;
            self.join_back_with_new_turn(current);
        }
        let Some((priority, queue)) = self.queues.last_key_value() else {
            return self.current;
        };
        let (priority, next) = (*priority, queue[0]);
        if let Some(current) = self.current {
            let thread = self.threads.get_mut(&current).unwrap();
            if thread.priority >= priority {
                return self.current;
            }
            // "goes to the front of its queue and keeps the rest of its turn"
            thread.state = State::Ready;
            let queue = self.queues.entry(thread.priority).or_default();
            queue.insert(0, current);
        }
        self.leave_queue(next);
        self.threads.get_mut(&next).unwrap().state = State::Running;
        self.current = Some(next);
        self.current
    }

    pub fn current(&self) -> Option<u64> {
        self.current
    }

    /// Returns every live Thread with its address.
    pub fn threads(&self) -> impl Iterator<Item = (u64, Thread)> {
        self.threads
            .iter()
            .map(|(address, thread)| (*address, *thread))
    }

    pub fn thread(&self, address: u64) -> Option<Thread> {
        self.threads.get(&address).copied()
    }

    pub fn queue(&self, priority: u64) -> Vec<u64> {
        self.queues.get(&priority).cloned().unwrap_or_default()
    }

    /// Returns the AddressSpace in slot 2 of the current Thread.
    pub(super) fn top_table(&self) -> Option<u64> {
        let space = self.cap_of(self.current? + 2 * SLOT, Kind::AddressSpace);
        space.ok().map(|cap| cap.address)
    }

    /// Checks rule 16.
    pub(super) fn check_threads(&self) -> Result<(), String> {
        let broken = |at: u64| Err(format!("rule 16 is broken at {at:#x}"));
        for (address, thread) in &self.threads {
            let live = self.held(*address) == Held::Empty;
            let queued: Vec<u64> = self
                .queues
                .iter()
                .flat_map(|(priority, queue)| queue.iter().map(move |member| (priority, member)))
                .filter(|(_, member)| *member == address)
                .map(|(priority, _)| *priority)
                .collect();
            let expected = match thread.state {
                State::Ready => vec![thread.priority],
                _ => Vec::new(),
            };
            let runs = self.current == Some(*address);
            let has_turn = thread.left.is_some();
            let is_too_short = thread.state == State::Ready && thread.left == Some(0);
            if !live
                || queued != expected
                || runs != (thread.state == State::Running)
                || has_turn != (thread.state != State::Stopped)
                || is_too_short
                || thread.left.is_some_and(|left| left > self.rules.turn)
                || thread.priority > HIGHEST
            {
                return broken(*address);
            }
        }
        let members = self.queues.values().flatten().chain(&self.current);
        match { members }.find(|member| !self.threads.contains_key(member)) {
            Some(stranger) => broken(*stranger),
            None => Ok(()),
        }
    }
}
