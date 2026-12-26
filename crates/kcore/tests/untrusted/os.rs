//! The harness: it lets programs run and make calls, and compares every entry into the kernel
//! with the model and with the processor on paper.

use std::collections::BTreeMap;

use crate::booted::Booted;
use crate::machine::X86;
use crate::model::Model;
use crate::numbers::*;
use crate::paper::Paper;
use crate::pretend::{Mistake, Pretend};
use crate::real::Real;

/// A call, as the registers with which a program makes it.
#[derive(Clone, Debug)]
pub struct Ask(pub Registers);

impl Ask {
    /// A call with these arguments. Registers that it does not use hold rubbish that is
    /// different in each, so a test sees when one changes.
    pub fn new(number: u64, arguments: &[u64]) -> Self {
        let mut registers = [0; _];
        for (value, index) in registers.iter_mut().zip(1..) {
            *value = 0xbad0_0000_0000_0000 | index << 32 | number << 8;
        }
        for (at, argument) in FORMAT.arguments.into_iter().zip(arguments) {
            registers[at] = *argument;
        }
        registers[FORMAT.number] = number;
        registers[FORMAT.instruction] = RETURN;
        Self(registers)
    }

    /// One of the calls 15 to 19, without a capability, a Reply or a Notification.
    fn message(number: u64, first: u64, label: u64) -> Self {
        let mut ask = Self::new(number, &[first]);
        for at in [
            FORMAT.capability,
            FORMAT.target,
            FORMAT.reply,
            FORMAT.arrived,
        ] {
            ask.0[at] = 0;
        }
        ask.0[FORMAT.label] = label;
        for at in FORMAT.words {
            ask.0[at] = 0;
        }
        ask
    }

    fn with_reply(mut self, reply: u64) -> Self {
        self.0[FORMAT.reply] = reply;
        self
    }

    fn number(&self) -> u64 {
        self.0[FORMAT.number]
    }
}

pub fn send(endpoint: u64) -> Ask {
    Ask::message(SEND, endpoint, 7)
}

pub fn call(endpoint: u64) -> Ask {
    Ask::message(CALL, endpoint, 7)
}

pub fn recv(endpoint: u64, reply: u64) -> Ask {
    Ask::message(RECV, endpoint, 0).with_reply(reply)
}

pub fn reply(reply: u64, label: u64) -> Ask {
    Ask::message(REPLY, reply, label)
}

pub fn reply_recv(endpoint: u64, reply: u64, label: u64) -> Ask {
    Ask::message(REPLY_RECV, endpoint, label).with_reply(reply)
}

pub fn signal(bell: u64) -> Ask {
    Ask::new(SIGNAL, &[bell])
}

pub fn wait(bell: u64) -> Ask {
    Ask::new(WAIT, &[bell])
}

pub fn yield_now() -> Ask {
    Ask::new(YIELD, &[])
}

pub fn distrust(place: usize) -> Ask {
    Ask::new(DISTRUST, &[thread(place)])
}

pub fn start(place: usize) -> Ask {
    Ask::new(START, &[thread(place)])
}

pub fn stop(place: usize) -> Ask {
    Ask::new(STOP, &[thread(place)])
}

pub fn set_registers(place: usize) -> Ask {
    Ask::new(SET_REGISTERS, &[thread(place), 0x1000, 0x8000, 5])
}

pub fn set_priority(place: usize, priority: u64) -> Ask {
    Ask::new(SET_PRIORITY, &[thread(place), priority])
}

pub fn attach(place: usize, index: u64, source: u64) -> Ask {
    Ask::new(ATTACH, &[thread(place), index, source])
}

pub fn use_share(place: usize, share: u64) -> Ask {
    Ask::new(USE_SHARE, &[thread(place), SHARES, share])
}

pub fn set_share(share: u64, amount: u64) -> Ask {
    Ask::new(SET_SHARE, &[SHARES, share, amount])
}

/// Destroys the Thread at a place, and everything else in its Untyped.
pub fn destroy(place: usize) -> Ask {
    Ask::new(REVOKE, &[untyped(place)])
}

/// Makes a new Thread at a place, with this size as a power of two, or 0 for the usual one.
pub fn make(place: usize, size: u64) -> Ask {
    Ask::new(RETYPE, &[untyped(place), THREAD, size, 1, thread(place)])
}

/// What a test runs against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    Core,
    Pretend,
    /// The stand-in with something that it gets wrong.
    Broken(Mistake),
}

/// A kernel, and what the page says about it.
pub struct Os {
    kernel: Box<dyn Kernel>,
    pub model: Model,
    paper: Paper,
    /// Which Thread of the model lies at which address now.
    homes: BTreeMap<u64, usize>,
    now: u64,
    pub seen: Seen,
    /// Every entry so far, and what could be seen after it.
    pub entries: Vec<Entry>,
    /// Whether only the processor on paper looks for mistakes, and not the model.
    pub is_paper_alone: bool,
    log: Vec<String>,
}

/// One entry into the kernel: when, why, with how many steps, and what followed.
pub type Entry = (u64, Cause, u32, Seen);

impl Os {
    pub fn boot(scene: &Scene, subject: Subject) -> Self {
        let kernel: Box<dyn Kernel> = match subject {
            Subject::Core => Box::new(Real::new(scene)),
            Subject::Pretend => Box::new(Pretend::new(scene, None)),
            Subject::Broken(mistake) => Box::new(Pretend::new(scene, Some(mistake))),
        };
        // The model numbers them in the same order.
        let places = 0..=scene.priorities.len();
        let homes = places.map(|place| (kernel.thread_in(thread(place)).unwrap(), place));
        let mut os = Self {
            homes: homes.collect(),
            seen: kernel.look(),
            model: Model::new(scene),
            paper: Paper::default(),
            kernel,
            now: 0,
            entries: Vec::new(),
            is_paper_alone: false,
            log: Vec::new(),
        };
        let boot = os.compare();
        boot.unwrap();
        os
    }

    // Entries into the kernel.

    /// The kernel is entered. Compares what it says afterwards.
    pub fn try_to_enter(&mut self, cause: &Cause, steps: u32, time: u64) -> Result<(), String> {
        self.now += time;
        let before = self.current();
        let place = self.running();
        self.log
            .push(format!("{place:?} at {}: {}", self.now, describe(cause)));
        self.seen = self.kernel.enter(self.now, cause, steps);
        self.log.push(format!(
            "    {:?}, then {:?} runs: {:?}",
            self.seen.answer,
            self.running(),
            self.seen.current.map(|(_, next)| next)
        ));
        self.entries
            .push((self.now, cause.clone(), steps, self.seen.clone()));
        let result = self.judge(before, cause);
        result.map_err(|problem| {
            let first = self.log.len().saturating_sub(60);
            format!("{problem}\n\n{}", self.log[first..].join("\n"))
        })
    }

    /// The kernel is entered, and nobody compares anything.
    pub fn enter_alone(&mut self, now: u64, cause: &Cause, steps: u32) -> Seen {
        self.kernel.enter(now, cause, steps)
    }

    fn judge(&mut self, before: Option<usize>, cause: &Cause) -> Result<(), String> {
        if let Some(caller) = before {
            // If nobody has run, the kernel was not entered from a program.
            self.paper.enters()?;
            match (cause, self.seen.answer) {
                (Cause::Call(registers), Some(answer)) => {
                    let result = self.model.call(caller, registers, answer);
                    self.find_new_thread(registers, answer);
                    if !self.is_paper_alone {
                        result?;
                        self.look_at_registers(caller, registers)?;
                    }
                }
                (Cause::Fault, _) => self.model.fault(caller),
                _ => {}
            }
        }
        self.compare()
    }

    /// Looks where a new Thread lies.
    fn find_new_thread(&mut self, registers: &Registers, answer: Answer) {
        let [_, kind, .., slot] = FORMAT.arguments.map(|at| registers[at]);
        let is_new = registers[FORMAT.number] == RETYPE && kind == THREAD;
        if is_new && answer == Answer::Result(0) {
            let address = self.kernel.thread_in(slot).unwrap();
            let life = self.model.named(slot).unwrap();
            self.homes.insert(address, life);
        }
    }

    /// These two calls change no register of the caller but the one for the result.
    fn look_at_registers(&self, caller: usize, before: &Registers) -> Result<(), String> {
        let is_about_marks = matches!(before[FORMAT.number], DISTRUST | START);
        if !is_about_marks || self.current() != Some(caller) {
            return Ok(());
        }
        for (at, value) in before.iter().enumerate() {
            if at != FORMAT.number && self.register(at) != *value {
                return Err(format!("the call has changed register {at}"));
            }
        }
        Ok(())
    }

    /// Compares what the kernel says about the Thread that runs now.
    fn compare(&mut self) -> Result<(), String> {
        let Some((_, next)) = self.seen.current else {
            return Ok(());
        };
        let life = self.current().unwrap();
        let place = self.model.lives[life].place;
        if !self.model.is_alive(life) && !self.model.doubtful.contains(&place) {
            return Err(format!("the Thread at place {place} is dead"));
        }
        let expected = self.model.next(life);
        if next != expected && !self.is_paper_alone {
            return Err(format!(
                "about place {place}, the kernel says {next:?}, and it should be {expected:?}"
            ));
        }
        self.paper.leaves(life, expected.is_marked, next)?;
        self.model.runs(life);
        Ok(())
    }

    #[track_caller]
    fn enter(&mut self, cause: &Cause, steps: u32, time: u64) {
        if let Err(problem) = self.try_to_enter(cause, steps, time) {
            panic!("{problem}");
        }
    }

    /// The Thread that runs makes a call, again and again until it is over. No other Thread may
    /// run meanwhile.
    #[track_caller]
    pub fn asks(&mut self, ask: &Ask) -> Answer {
        let caller = self.running();
        for _ in 0..1000 {
            let answer = self.asks_with(ask, PLENTY);
            if answer != Answer::Again {
                return answer;
            }
            assert_eq!(self.running(), caller);
        }
        panic!("the call never ends");
    }

    /// Makes a call once, which may take only this many steps.
    #[track_caller]
    pub fn asks_with(&mut self, ask: &Ask, steps: u32) -> Answer {
        assert!(self.running().is_some(), "nobody can make this call");
        self.enter(&Cause::Call(Box::new(ask.0)), steps, 1);
        self.seen.answer.unwrap()
    }

    /// The Thread that runs makes calls that succeed.
    #[track_caller]
    pub fn does(&mut self, asks: &[Ask]) {
        for ask in asks {
            let answer = self.asks(ask);
            assert_eq!(answer, Answer::Result(0), "call {}", ask.number());
        }
    }

    /// The Thread that runs makes a call that fails.
    #[track_caller]
    pub fn fails(&mut self, ask: &Ask, error: u64) {
        assert_eq!(self.asks(ask), Answer::Result(error));
    }

    /// The Thread that runs makes a call after which it waits, is Stopped or is dead.
    #[track_caller]
    pub fn leaves_with(&mut self, ask: &Ask) {
        assert_eq!(self.asks(ask), Answer::Gone, "call {}", ask.number());
    }

    #[track_caller]
    pub fn faults(&mut self) {
        self.enter(&Cause::Fault, PLENTY, 1);
    }

    /// The interrupt of [`BELL`] arrives.
    #[track_caller]
    pub fn interrupt(&mut self) {
        self.enter(&Cause::Interrupt(BELL), PLENTY, 1);
    }

    /// The timer comes, and the turn of the Thread that runs is over.
    #[track_caller]
    pub fn turn_ends(&mut self) {
        self.enter(&Cause::Timer, PLENTY, TURN);
    }

    /// The timer comes earlier.
    #[track_caller]
    pub fn timer(&mut self) {
        self.enter(&Cause::Timer, PLENTY, 1);
    }

    /// Fills the Page that is at a place now, as a program would.
    pub fn fill(&mut self, place: usize, value: u64) {
        let at = self.first_address(place);
        self.kernel.fill(at, value);
    }

    // What can be seen.

    /// Returns the Thread of the model that runs.
    fn current(&self) -> Option<usize> {
        let (address, _) = self.seen.current?;
        self.homes.get(&address).copied()
    }

    /// Returns the place of the Thread that runs.
    pub fn running(&self) -> Option<usize> {
        Some(self.model.lives[self.current()?].place)
    }

    /// Returns where the first Thread of a place was.
    fn first_address(&self, place: usize) -> u64 {
        let mut homes = self.homes.iter();
        let is_there = |(_, life): &(&u64, &usize)| self.model.lives[**life].place == place;
        *homes.find(is_there).unwrap().0
    }

    /// Checks by hand who runs, whether the processor has forgotten its guesses right before,
    /// and whether the Thread is marked.
    #[track_caller]
    pub fn is(&self, place: usize, forget: bool, is_marked: bool) {
        assert_eq!(self.running(), Some(place));
        let (_, next) = self.seen.current.unwrap();
        assert_eq!(next, Next { forget, is_marked });
    }

    /// Checks that the Thread at a place is where the first one was.
    #[track_caller]
    pub fn has_same_address(&self, place: usize) {
        assert_eq!(
            self.kernel.thread_in(thread(place)),
            Some(self.first_address(place))
        );
    }

    /// Checks that nobody runs.
    #[track_caller]
    pub fn sleeps(&self) {
        assert_eq!(self.seen.current, None);
    }

    /// Returns a register of the Thread that runs.
    pub fn register(&self, at: usize) -> u64 {
        self.seen.registers.as_ref().unwrap()[at]
    }

    /// Returns how often the processor on paper has forgotten its guesses, and how often its
    /// buffers were cleared.
    pub fn cleared(&self) -> (u64, u64) {
        self.paper.cleared
    }
}

fn describe(cause: &Cause) -> String {
    let Cause::Call(registers) = cause else {
        return format!("{cause:?}");
    };
    let name = match registers[FORMAT.number] {
        RETYPE => "retype",
        COPY => "copy",
        MOVE => "move",
        DELETE => "delete",
        REVOKE => "revoke",
        ATTACH => "attach",
        SET_REGISTERS => "set_registers",
        SET_PRIORITY => "set_priority",
        START => "start",
        STOP => "stop",
        YIELD => "yield",
        SEND => "send",
        CALL => "call",
        RECV => "recv",
        REPLY => "reply",
        REPLY_RECV => "reply_recv",
        SIGNAL => "signal",
        WAIT => "wait",
        SET_SHARE => "set_share",
        USE_SHARE => "use_share",
        DISTRUST => "distrust",
        _ => "another call",
    };
    // What is larger is rubbish.
    let arguments: Vec<String> = { FORMAT.arguments.iter() }
        .take_while(|at| registers[**at] >> 48 == 0)
        .map(|at| registers[*at].to_string())
        .collect();
    format!("{name}({})", arguments.join(", "))
}

/// Runs a test on the stand-in, which shows that the test and the model read the pages in the
/// same way, and then on the core. Miri runs only the core.
pub fn check(scene: &Scene, test: impl Fn(&mut Os)) {
    if !cfg!(miri) {
        test(&mut Os::boot(scene, Subject::Pretend));
    }
    test(&mut Os::boot(scene, Subject::Core));
}

/// Shortens a list of cases for Miri, which needs several seconds for each boot.
pub fn some<T>(cases: impl IntoIterator<Item = T>) -> impl Iterator<Item = T> {
    let most = if cfg!(miri) { 1 } else { usize::MAX };
    cases.into_iter().take(most)
}

/// Boot leaves a Thread that can run.
#[test]
fn the_scene_boots() {
    let mut booted = Booted::new(&Scene::new(&[5, 5]).with_handler(), X86, true);
    assert!(booted.choose().is_some());
}
