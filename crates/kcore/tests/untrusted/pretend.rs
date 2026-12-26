//! A stand-in for the core that knows marks. Everything else is left to the core as it was
//! before: who runs, what calls do, and who dies. So the tests can run before the core knows
//! marks, and it is what the tests of the tests damage.
//!
//! It works as a kernel would: it remembers addresses, and only the last Thread that ran. The
//! model remembers something else on purpose.

use std::collections::BTreeSet;

use crate::booted::Booted;
use crate::machine::X86;
use crate::numbers::*;

/// Where a Thread has its state. 0 is Stopped, and 8 waits for the answer about a fault.
const STATE: u64 = 256;

/// Something that the stand-in gets wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mistake {
    // When to forget: too few.
    /// The processor never forgets before a Thread runs.
    NeverForgets,
    /// A Thread that has never run is taken for one that ran last.
    FirstRunIsSafe,
    /// Only marked Threads count as others.
    OnlyMarkedCount,
    /// Only Threads without a mark count as others.
    OnlyUnmarkedCount,
    // Too many.
    /// The processor forgets at each return to a marked Thread.
    AlwaysForgets,
    /// It also forgets before a Thread without a mark runs after a marked one.
    ForgetsForAll,
    /// It forgets after sleep, though nobody else has run.
    SleepCounts,
    /// The same after an interrupt.
    InterruptCounts,
    /// The same if the Thread goes on with a long call.
    LongCallCounts,
    /// The same if some other Thread has died.
    DeathCounts,
    /// The same if the Thread has started another one, which has not run yet.
    StartCounts,
    // Whose mark it is.
    /// The kernel is told about the Thread that ran before, not about the next one.
    TellsOldMark,
    /// A new Thread has the mark of a dead one at the same address.
    SurvivesDeath,
    /// Marking through a copy of the capability succeeds, and does nothing.
    CopiesDoNotCount,
    /// The caller gets the mark, too.
    MarksCaller,
    /// A server that gets a message from a marked Thread is marked.
    MessagesPassIt,
    // What takes it away.
    StopTakesIt,
    StartTakesIt,
    RegistersTakeIt,
    AttachTakesIt,
    PriorityTakesIt,
    ShareTakesIt,
    /// Marking a second time takes the mark away.
    SecondTimeTakesIt,
    // Passing it on.
    /// `start` does not pass it on.
    StartPassesNothing,
    /// `attach` does not pass it on.
    AttachPassesNothing,
    /// `start` passes it on to a Thread that was not Stopped.
    StartPassesToAll,
    /// `start` passes it on even if it fails.
    StartPassesAtErrors,
    // The call.
    /// `NoProtection` comes before `NotStopped`.
    ProtectionFirst,
    /// `NoProtection` comes before the errors of the slot.
    ProtectionFirstOfAll,
    /// It works without protection.
    WorksWithoutProtection,
    /// A Thread that is not Stopped can be marked.
    WorksOnAll,
    /// A Thread that waits because of a fault counts as Stopped.
    FaultCountsAsStopped,
    /// A marked Thread can be marked again, even if it is not Stopped.
    MarkedNeedNoStop,
    /// The call changes another register.
    ChangesRegister,
    /// The call ends the turn of the caller.
    EndsTurn,
}

impl Mistake {
    pub const ALL: [Self; 35] = [
        Self::AttachPassesNothing,
        Self::NeverForgets,
        Self::FirstRunIsSafe,
        Self::OnlyMarkedCount,
        Self::OnlyUnmarkedCount,
        Self::AlwaysForgets,
        Self::ForgetsForAll,
        Self::SleepCounts,
        Self::InterruptCounts,
        Self::LongCallCounts,
        Self::DeathCounts,
        Self::StartCounts,
        Self::TellsOldMark,
        Self::SurvivesDeath,
        Self::CopiesDoNotCount,
        Self::MarksCaller,
        Self::MessagesPassIt,
        Self::StopTakesIt,
        Self::StartTakesIt,
        Self::RegistersTakeIt,
        Self::AttachTakesIt,
        Self::PriorityTakesIt,
        Self::ShareTakesIt,
        Self::SecondTimeTakesIt,
        Self::StartPassesNothing,
        Self::StartPassesToAll,
        Self::StartPassesAtErrors,
        Self::ProtectionFirst,
        Self::ProtectionFirstOfAll,
        Self::WorksWithoutProtection,
        Self::WorksOnAll,
        Self::FaultCountsAsStopped,
        Self::MarkedNeedNoStop,
        Self::ChangesRegister,
        Self::EndsTurn,
    ];
}

/// The stand-in.
pub struct Pretend {
    booted: Booted,
    has_protection: bool,
    mistake: Option<Mistake>,
    /// The addresses of the marked Threads.
    marked: BTreeSet<u64>,
    /// The address of the Thread that ran last.
    last: Option<u64>,
    /// The addresses of all Threads that have ever run. Only a mistake needs it.
    known: BTreeSet<u64>,
    /// What was said last about the Thread that runs.
    next: Option<Next>,
}

impl Pretend {
    pub fn new(scene: &Scene, mistake: Option<Mistake>) -> Self {
        let mut pretend = Self {
            booted: Booted::new(scene, X86, false),
            has_protection: scene.has_protection,
            mistake,
            marked: BTreeSet::new(),
            last: None,
            known: BTreeSet::new(),
            next: None,
        };
        pretend.choose();
        pretend
    }

    fn has(&self, mistake: Mistake) -> bool {
        self.mistake == Some(mistake)
    }

    fn state(&self, thread: u64) -> u64 {
        self.booted.ram.read(thread + STATE)
    }

    /// The call `distrust`. Returns its result.
    fn distrust(&mut self, caller: u64, name: u64) -> u64 {
        if self.has(Mistake::ProtectionFirstOfAll) && !self.has_protection {
            return NO_PROTECTION;
        }
        let thread = match self.booted.named(name) {
            Ok(thread) => thread,
            Err(error) => return error,
        };
        if self.has(Mistake::ProtectionFirst) && !self.has_protection {
            return NO_PROTECTION;
        }
        let is_enough = match self.state(thread) {
            0 => true,
            8 if self.has(Mistake::FaultCountsAsStopped) => true,
            _ if self.has(Mistake::MarkedNeedNoStop) => self.marked.contains(&thread),
            _ => self.has(Mistake::WorksOnAll),
        };
        if !is_enough {
            return NOT_STOPPED;
        }
        if !self.has_protection && !self.has(Mistake::WorksWithoutProtection) {
            return NO_PROTECTION;
        }
        if self.has(Mistake::CopiesDoNotCount) && name >= copied(1) && name <= copied(PLACES - 1) {
            return 0;
        }
        let is_new = self.marked.insert(thread);
        if !is_new && self.has(Mistake::SecondTimeTakesIt) {
            self.marked.remove(&thread);
        }
        if self.has(Mistake::MarksCaller) {
            self.marked.insert(caller);
        }
        0
    }

    /// The current Thread makes a call.
    fn call(&mut self, now: u64, registers: &Registers, steps: u32) -> Answer {
        let caller = self.booted.core.current().unwrap().raw();
        let number = registers[FORMAT.number];
        let first = registers[FORMAT.arguments[0]];
        if number == DISTRUST {
            self.booted.core.save_registers(registers);
            self.booted.core.advance(now);
            let mut after = *registers;
            after[FORMAT.number] = self.distrust(caller, first);
            if self.has(Mistake::ChangesRegister) {
                after[FORMAT.label] = 0;
            }
            self.booted.core.save_registers(&after);
            if self.has(Mistake::EndsTurn) {
                self.booted.core.yield_now();
            }
            return Answer::Result(after[FORMAT.number]);
        }
        let target = self.booted.named(first).ok();
        let was_stopped = target.is_some_and(|target| self.state(target) == 0);
        let cause = Cause::Call(Box::new(*registers));
        let answer = self.booted.enter(now, &cause, steps).unwrap();
        let is_done = answer == Answer::Result(0);
        match (number, target) {
            (START, Some(target)) => {
                let is_right = is_done && was_stopped;
                let passes = !self.has(Mistake::StartPassesNothing)
                    && (is_right
                        || is_done && self.has(Mistake::StartPassesToAll)
                        || !is_done && self.has(Mistake::StartPassesAtErrors));
                if self.marked.contains(&caller) && passes {
                    self.marked.insert(target);
                } else if is_right && self.has(Mistake::StartTakesIt) {
                    self.marked.remove(&target);
                }
                if is_right && self.has(Mistake::StartCounts) {
                    self.last = None;
                }
            }
            (RETYPE, _) if is_done && registers[FORMAT.arguments[1]] == THREAD => {
                let made = registers[FORMAT.arguments[4]];
                for slot in made..made + registers[FORMAT.arguments[3]] {
                    let thread = self.booted.named(slot).unwrap();
                    if !self.has(Mistake::SurvivesDeath) {
                        self.marked.remove(&thread);
                    }
                    self.known.remove(&thread);
                }
            }
            (REVOKE, _) if is_done && self.has(Mistake::DeathCounts) => self.last = None,
            (ATTACH, Some(target))
                if is_done
                    && self.marked.contains(&caller)
                    && !self.has(Mistake::AttachPassesNothing) =>
            {
                self.marked.insert(target);
            }
            (_, Some(target)) if self.takes(number) => {
                self.marked.remove(&target);
            }
            _ => {}
        }
        if answer == Answer::Again && self.has(Mistake::LongCallCounts) {
            self.last = None;
        }
        answer
    }

    /// Whether this call takes the mark away, which is always a mistake.
    fn takes(&self, number: u64) -> bool {
        match number {
            STOP => self.has(Mistake::StopTakesIt),
            SET_REGISTERS => self.has(Mistake::RegistersTakeIt),
            ATTACH => self.has(Mistake::AttachTakesIt),
            SET_PRIORITY => self.has(Mistake::PriorityTakesIt),
            USE_SHARE => self.has(Mistake::ShareTakesIt),
            _ => false,
        }
    }

    /// Chooses who runs next, and says what the kernel must know about it.
    fn choose(&mut self) {
        let Some(thread) = self.booted.choose() else {
            if self.has(Mistake::SleepCounts) {
                self.last = None;
            }
            self.next = None;
            return;
        };
        let is_marked = self.marked.contains(&thread);
        let is_new = self.known.insert(thread);
        let was_marked = self.last.is_some_and(|last| self.marked.contains(&last));
        let has_changed = match self.mistake {
            Some(Mistake::NeverForgets) => false,
            Some(Mistake::OnlyUnmarkedCount) => self.last != Some(thread) && !was_marked,
            Some(Mistake::AlwaysForgets) => true,
            Some(Mistake::FirstRunIsSafe) => self.last != Some(thread) && !is_new,
            _ => self.last != Some(thread),
        };
        let for_all = self.has(Mistake::ForgetsForAll) && was_marked;
        self.next = Some(Next {
            forget: (is_marked || for_all) && has_changed,
            is_marked: if self.has(Mistake::TellsOldMark) {
                was_marked
            } else {
                is_marked
            },
        });
        if is_marked || !self.has(Mistake::OnlyMarkedCount) {
            self.last = Some(thread);
        }
    }
}

impl Kernel for Pretend {
    fn enter(&mut self, now: u64, cause: &Cause, steps: u32) -> Seen {
        let caller = self.booted.core.current();
        let answer = match cause {
            Cause::Call(registers) => Some(self.call(now, registers, steps)),
            _ => self.booted.enter(now, cause, steps),
        };
        if matches!(cause, Cause::Interrupt(_)) && self.has(Mistake::InterruptCounts) {
            self.last = None;
        }
        self.choose();
        if self.has(Mistake::MessagesPassIt)
            && let Cause::Call(registers) = cause
            && registers[FORMAT.number] == CALL
            && caller.is_some_and(|caller| self.marked.contains(&caller.raw()))
            && let Some(server) = self.booted.core.current()
        {
            self.marked.insert(server.raw());
        }
        self.look_with(answer)
    }

    fn look(&self) -> Seen {
        self.look_with(None)
    }

    fn thread_in(&self, slot: u64) -> Option<u64> {
        self.booted.thread_in(slot)
    }

    fn fill(&mut self, page: u64, value: u64) {
        self.booted.fill(page, value);
    }
}

impl Pretend {
    fn look_with(&self, answer: Option<Answer>) -> Seen {
        self.booted.look(answer, self.next)
    }
}
