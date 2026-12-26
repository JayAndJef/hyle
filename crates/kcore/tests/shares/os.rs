//! The harness: it lets programs run and make calls, keeps the time, and compares every step
//! with the model.

use crate::model::{Broken, Model, Pretend, RETURN};
use crate::numbers::*;
use crate::real::Real;

/// More steps than any call of these tests needs.
pub const PLENTY: u32 = 100_000;

/// More states than the open places of the page ever leave possible at once.
const MOST_MODELS: usize = 50_000;

/// Set this variable to test the model alone, without the core.
pub const MODEL_ONLY: &str = "KCORE_TEST_MODEL_ONLY";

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

    /// One of the calls 15 to 19, with nothing but its first argument.
    fn message(number: u64, first: u64) -> Self {
        let mut ask = Self::new(number, &[first]);
        for at in [
            FORMAT.capability,
            FORMAT.target,
            FORMAT.reply,
            FORMAT.arrived,
        ] {
            ask.0[at] = 0;
        }
        ask.0[FORMAT.label] = 7;
        for (at, word) in FORMAT.words.into_iter().zip([11, 12, 13, 14]) {
            ask.0[at] = word;
        }
        ask
    }

    fn with(mut self, at: usize, value: u64) -> Self {
        self.0[at] = value;
        self
    }

    /// Sends a capability along.
    pub fn sending(self, slot: u64) -> Self {
        self.with(FORMAT.capability, slot)
    }

    /// Names a slot for a capability that arrives.
    pub fn taking(self, slot: u64) -> Self {
        self.with(FORMAT.target, slot)
    }

    /// Names a Notification for `recv` or `reply_recv`.
    pub fn or_bell(self, bell: usize) -> Self {
        self.with(FORMAT.arrived, Object::Bell(bell).slot())
    }

    /// Changes the first two words of the message.
    pub fn saying(self, [first, second]: [u64; 2]) -> Self {
        let ask = self.with(FORMAT.words[0], first);
        ask.with(FORMAT.words[1], second)
    }

    /// Changes the label.
    pub fn labelled(self, label: u64) -> Self {
        self.with(FORMAT.label, label)
    }
}

pub fn send(endpoint: usize) -> Ask {
    Ask::message(SEND, Object::Endpoint(endpoint).slot())
}

pub fn call(endpoint: usize) -> Ask {
    Ask::message(CALL, Object::Endpoint(endpoint).slot())
}

pub fn recv(endpoint: usize, reply: usize) -> Ask {
    let ask = recv_without_reply(endpoint);
    ask.with(FORMAT.reply, Object::Reply(reply).slot())
}

pub fn recv_without_reply(endpoint: usize) -> Ask {
    Ask::message(RECV, Object::Endpoint(endpoint).slot())
}

pub fn reply(reply: usize) -> Ask {
    Ask::message(REPLY, Object::Reply(reply).slot()).labelled(0)
}

pub fn reply_recv(endpoint: usize, reply: usize) -> Ask {
    let ask = Ask::message(REPLY_RECV, Object::Endpoint(endpoint).slot()).labelled(0);
    ask.with(FORMAT.reply, Object::Reply(reply).slot())
}

pub fn signal(bell: usize) -> Ask {
    Ask::new(SIGNAL, &[Object::Bell(bell).slot()])
}

pub fn wait(bell: usize) -> Ask {
    Ask::new(WAIT, &[Object::Bell(bell).slot()])
}

pub fn yield_now() -> Ask {
    Ask::new(YIELD, &[])
}

pub fn start(thread: usize) -> Ask {
    Ask::new(START, &[Object::Thread(thread).slot()])
}

pub fn stop(thread: usize) -> Ask {
    Ask::new(STOP, &[Object::Thread(thread).slot()])
}

pub fn set_priority(thread: usize, priority: u64) -> Ask {
    Ask::new(SET_PRIORITY, &[Object::Thread(thread).slot(), priority])
}

pub fn set_share(share: u64, amount: u64) -> Ask {
    Ask::new(SET_SHARE, &[SHARES, share, amount])
}

pub fn use_share(thread: usize, share: u64) -> Ask {
    Ask::new(USE_SHARE, &[Object::Thread(thread).slot(), SHARES, share])
}

pub fn time_used(share: u64) -> Ask {
    Ask::new(TIME_USED, &[SHARES, share])
}

pub fn delete(slot: u64) -> Ask {
    Ask::new(DELETE, &[slot])
}

/// Destroys an object, by revoking the Untyped from which it was made.
pub fn destroy(object: Object) -> Ask {
    Ask::new(REVOKE, &[object.slot() + UNTYPED_OF])
}

/// What a test runs against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    Core,
    /// A stand-in that answers the open questions by chance, with this seed.
    Model(u64),
    /// The same with a rule that it gets wrong.
    Broken(Broken, u64),
}

/// Who ran for how long, one after the other. `None` stands for sleep.
pub type Runs = Vec<(Option<usize>, u64)>;

/// A kernel, and all states in which it can be if it does what the page says.
pub struct Os {
    kernel: Box<dyn Kernel>,
    /// Empty if nothing is compared.
    models: Vec<Model>,
    pub now: u64,
    /// When [`Os::begin`] was done. A period began then.
    pub start: u64,
    /// What can be seen now.
    pub seen: Seen,
    /// Who has run since the start.
    pub runs: Runs,
    log: Vec<String>,
}

impl Os {
    /// Boots a kernel. The first program runs, no time has passed, and nobody uses a share.
    pub fn boot(scene: &Scene, subject: Subject, is_compared: bool) -> Self {
        let kernel: Box<dyn Kernel> = match subject {
            Subject::Core => Box::new(Real::new(scene)),
            Subject::Model(seed) => Box::new(Pretend::new(scene, None, seed)),
            Subject::Broken(rule, seed) => Box::new(Pretend::new(scene, Some(rule), seed)),
        };
        let models = is_compared.then(|| Model::new(scene, None));
        let seen = kernel.look();
        Self {
            kernel,
            models: models.into_iter().collect(),
            now: 0,
            start: 0,
            seen,
            runs: Vec::new(),
            log: Vec::new(),
        }
    }

    /// The first program gives these shares their amounts, lets these Threads use one, and
    /// starts them in this order. Those that use none must come first, because the first
    /// program gets a share of its own after them, which `start` would give away. It then stops
    /// itself at the moment when a period begins. So the test starts with whole amounts, and
    /// everything that it sees has happened after [`Os::start`].
    pub fn begin(&mut self, shares: &[(u64, u64)], threads: &[(usize, Option<u64>)]) {
        // Nobody else may run before all is ready.
        const OWN: u64 = 62;
        for (share, amount) in shares {
            self.does(set_share(*share, *amount));
        }
        let with_share = threads.partition_point(|(_, share)| share.is_none());
        let (without, with) = threads.split_at(with_share);
        for (thread, _) in without {
            self.does(start(*thread));
        }
        self.does(set_share(OWN, MOST_AMOUNT));
        self.does(use_share(0, OWN));
        for (thread, share) in with {
            let share = share.expect("Threads without a share come first");
            self.does(use_share(*thread, share));
            self.does(start(*thread));
        }
        let boundary = self.now.next_multiple_of(PERIOD);
        self.pass(boundary - 1 - self.now);
        assert!(!self.asks(stop(0)));
        self.start = self.now;
        assert_eq!(self.now, boundary);
        self.runs.clear();
    }

    // Entries into the kernel.

    /// The kernel is entered at this time. Compares what can be seen afterwards.
    pub fn enter(&mut self, now: u64, cause: &Cause, steps: u32) {
        if let Err(problem) = self.try_to_enter(now, cause, steps) {
            panic!("{problem}");
        }
    }

    /// As [`Os::enter`], but returns what is wrong, with everything that is needed to
    /// understand it.
    pub fn try_to_enter(&mut self, now: u64, cause: &Cause, steps: u32) -> Result<(), String> {
        let runs = (self.seen.current, now - self.now);
        match self.runs.last_mut() {
            _ if runs.1 == 0 => {}
            Some((thread, time)) if *thread == runs.0 => *time += runs.1,
            _ => self.runs.push(runs),
        }
        self.now = now;
        self.log.push(format!("{now}: {}", describe(cause)));
        self.seen = self.kernel.enter(now, cause, steps);
        self.log.push(format!(
            "    {:?} runs until {:?}",
            self.seen.current, self.seen.deadline
        ));
        if self.models.is_empty() {
            return Ok(());
        }
        let mut possible: Vec<Model> = Vec::new();
        for model in &self.models {
            for next in model.after(now, cause) {
                if !possible.contains(&next) {
                    possible.push(next);
                }
            }
        }
        let mut allowed = possible.clone();
        allowed.retain(|model| model.allows(&self.seen));
        if allowed.is_empty() {
            return Err(self.explain(&possible));
        }
        assert!(allowed.len() < MOST_MODELS, "too much is left open");
        self.models = allowed;
        Ok(())
    }

    /// Lets time pass. The timer enters the kernel when the kernel wants it, and at the end.
    pub fn pass(&mut self, time: u64) {
        let end = self.now + time;
        while self.now < end {
            let next = self.seen.deadline.unwrap_or(end).clamp(self.now + 1, end);
            self.enter(next, &Cause::Timer, PLENTY);
        }
    }

    /// Lets time pass until the kernel wants to be entered.
    pub fn pass_to_deadline(&mut self) {
        self.pass(self.seen.deadline.unwrap() - self.now);
    }

    /// As [`Os::pass`], and returns who has run.
    pub fn runs_for(&mut self, time: u64) -> Runs {
        self.runs.clear();
        self.pass(time);
        std::mem::take(&mut self.runs)
    }

    /// Returns the time since [`Os::start`].
    pub fn time(&self) -> u64 {
        self.now - self.start
    }

    /// As [`Os::runs_for`], but until this time after [`Os::start`]. A long call may take
    /// several runs, and each takes a tick. So a test that makes one cannot know how much time
    /// has passed, and uses this.
    pub fn runs_until(&mut self, time: u64) -> Runs {
        self.runs_for(time - self.time())
    }

    /// The current Thread makes a call, which takes 1 tick from one entry to the next. Returns
    /// whether it is still current.
    #[track_caller]
    pub fn asks(&mut self, ask: Ask) -> bool {
        self.asks_with(ask, PLENTY)
    }

    /// As [`Os::asks`], with a budget for a long call.
    #[track_caller]
    pub fn asks_with(&mut self, ask: Ask, steps: u32) -> bool {
        let caller = self.seen.current;
        assert!(caller.is_some(), "nobody can make this call");
        self.enter(self.now + 1, &Cause::Call(Box::new(ask.0)), steps);
        self.seen.current == caller
    }

    /// The current Thread makes a call until it has a result, which this returns. It must stay
    /// current.
    #[track_caller]
    pub fn result_of(&mut self, ask: Ask) -> u64 {
        for _ in 0..1000 {
            assert!(self.asks(ask.clone()), "another Thread runs now");
            if !self.must_repeat() {
                return self.register(FORMAT.number);
            }
        }
        panic!("the call never ends");
    }

    /// The current Thread makes a call that succeeds, and stays current.
    #[track_caller]
    pub fn does(&mut self, ask: Ask) {
        let result = self.result_of(ask.clone());
        assert_eq!(result, 0, "the call {} fails", ask.0[FORMAT.number]);
    }

    /// Checks that a call fails with this error.
    #[track_caller]
    pub fn fails(&mut self, ask: Ask, error: u64) {
        assert_eq!(self.result_of(ask), error);
    }

    /// The current Thread causes a fault.
    pub fn faults(&mut self) {
        let fault = Cause::Fault([14, 0x5000, 4, 0x1000]);
        self.enter(self.now + 1, &fault, PLENTY);
    }

    /// The interrupt of Notification 0 comes.
    pub fn interrupt(&mut self) {
        self.enter(self.now + 1, &Cause::Interrupt, PLENTY);
    }

    // What can be seen.

    /// Checks who runs.
    #[track_caller]
    pub fn is_running(&self, thread: usize) {
        assert_eq!(self.seen.current, Some(thread), "at {}", self.now);
    }

    /// Returns a register of the current Thread.
    #[track_caller]
    pub fn register(&self, at: usize) -> u64 {
        self.seen.registers.as_ref().unwrap()[at]
    }

    /// Reports whether the current Thread will make its last call again.
    pub fn must_repeat(&self) -> bool {
        self.register(FORMAT.instruction) == RETURN - FORMAT.call_length
    }

    /// Asks how much time the Threads of a share have run, in ticks. The call itself takes 1
    /// tick, which is in the result if the current Thread runs with this share.
    #[track_caller]
    pub fn used(&mut self, share: u64) -> u64 {
        self.does(time_used(share));
        let used = self.register(FORMAT.badge);
        assert_eq!(used % TICK, 0, "{used} ns are no whole tick");
        used / TICK
    }

    /// Returns one of the states in which the kernel can be. Only a test that compares has one.
    pub fn model(&self) -> &Model {
        &self.models[0]
    }

    /// Returns how many states are possible.
    pub fn possible(&self) -> usize {
        self.models.len()
    }

    /// Describes a step that none of these states allows.
    fn explain(&self, possible: &[Model]) -> String {
        let first = self.log.len().saturating_sub(120);
        let models: Vec<String> = possible.iter().take(3).map(Model::describe).collect();
        let registers = self.seen.registers.as_ref();
        format!(
            "the kernel does something that the page does not allow\n\n{}\n\nregisters: {:x?}\n\n{} states are possible, for example:\n{}",
            self.log[first..].join("\n"),
            registers,
            possible.len(),
            models.join("\n\n"),
        )
    }
}

fn describe(cause: &Cause) -> String {
    let Cause::Call(registers) = cause else {
        return format!("{cause:x?}");
    };
    let name = match registers[FORMAT.number] {
        COPY => "copy",
        MOVE => "move",
        DELETE => "delete",
        REVOKE => "revoke",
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
        NARROW => "narrow",
        SET_SHARE => "set_share",
        USE_SHARE => "use_share",
        TIME_USED => "time_used",
        _ => "another call",
    };
    // What is larger is rubbish.
    let is_meant = |at: &usize| registers[*at] >> 48 == 0;
    let show = |at: usize| registers[at].to_string();
    let arguments: Vec<String> = { FORMAT.arguments.into_iter() }
        .take_while(is_meant)
        .map(show)
        .collect();
    let reply = Some(FORMAT.reply).filter(is_meant).map(show);
    let bell = Some(FORMAT.arrived).filter(is_meant).map(show);
    format!("{name}({}) {reply:?} {bell:?}", arguments.join(", "))
}

/// Runs a test that states its results by hand: first on the model, which shows that the test
/// and the model read the page in the same way, and then on the core. Miri runs only the core,
/// and compares nothing.
pub fn check(scene: &Scene, test: impl Fn(&mut Os)) {
    let model_only = std::env::var_os(MODEL_ONLY).is_some();
    if !cfg!(miri) {
        for seed in 0..4 {
            test(&mut Os::boot(scene, Subject::Model(seed), true));
        }
    }
    if !model_only {
        test(&mut Os::boot(scene, Subject::Core, false));
        if !cfg!(miri) {
            test(&mut Os::boot(scene, Subject::Core, true));
        }
    }
}

/// Shortens a list of cases for Miri, which is several hundred times slower.
pub fn some<T>(cases: impl IntoIterator<Item = T>) -> impl Iterator<Item = T> {
    let most = if cfg!(miri) { 1 } else { usize::MAX };
    cases.into_iter().take(most)
}

/// A scene with Threads of these priorities, and enough of everything else.
pub fn scene(threads: &[u64]) -> Scene {
    Scene {
        threads: threads.to_vec(),
        endpoints: 3,
        replies: 4,
        bells: 3,
        handlers: Vec::new(),
    }
}
