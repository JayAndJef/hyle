//! What a program does with signals, without carrying it out.

use protocol::programs::{Signal, SignalSet};

/// The number of signals.
pub const COUNT: usize = 64;

/// `SIG_DFL`.
const DEFAULT: u64 = 0;
/// `SIG_IGN`.
const IGNORE: u64 = 1;

/// `SA_NODEFER`: the signal is not blocked while its handler runs.
pub const NO_DEFER: u64 = 0x4000_0000;
/// `SA_RESETHAND`: the handler runs only once.
pub const RESET: u64 = 0x8000_0000;
/// `SA_RESTART`: what the signal has interrupted goes on.
pub const RESTART: u64 = 0x1000_0000;
/// `SA_NOCLDWAIT`: nobody asks for the results of the children.
pub const NO_WAIT: u64 = 2;

/// `SIGPIPE`.
pub const PIPE: u64 = 13;
/// `SIGALRM`.
pub const ALARM: u64 = 14;
/// `SIGCONT`.
const CONTINUE: u64 = 18;
/// `SIGURG`.
const URGENT: u64 = 23;
/// `SIGWINCH`.
const WINDOW: u64 = 28;

/// Those that nobody can send, because Hyle stops no program: `SIGSTOP`, `SIGTSTP`, `SIGTTIN` and
/// `SIGTTOU`.
pub const STOPPING: SignalSet = SignalSet(0b1111 << 18);

/// Those that do nothing if the program has not chosen anything for them.
pub const HARMLESS: SignalSet = SignalSet(
    1 << (17 - 1) | 1 << (CONTINUE - 1) | 1 << (URGENT - 1) | 1 << (WINDOW - 1) | STOPPING.0,
);

/// Those that nobody can block or handle: `SIGKILL` and `SIGSTOP`.
pub const FIXED: SignalSet = SignalSet(1 << 8 | 1 << 18);

/// What `sigaction` has set for one signal, in the order of the library.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Action {
    /// `SIG_DFL`, `SIG_IGN`, or the address of a handler.
    pub handler: u64,
    /// The sum of its flags.
    pub flags: u64,
    /// Not used in Hyle.
    pub restorer: u64,
    /// The signals that are blocked while the handler runs.
    pub mask: SignalMask,
}

/// A set of signals, as the library stores it.
pub type SignalMask = u64;

impl Action {
    /// Returns whether there is a handler.
    #[must_use]
    pub const fn is_handler(&self) -> bool {
        self.handler > IGNORE
    }
}

/// What to do about a signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Nothing.
    Drop,
    /// The program ends by it.
    End(Signal),
    /// Its handler runs.
    Run {
        /// The signal.
        signal: Signal,
        /// What was set for it.
        action: Action,
        /// What was blocked before, to be set again afterwards.
        before: SignalSet,
    },
}

/// What a handler or `waitid` learns, in the order of `siginfo_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    /// The signal.
    pub signal: u32,
    /// Always 0.
    pub error: u32,
    /// What has made the signal.
    pub code: u32,
    /// Always 0.
    pub gap: u32,
    /// The program that has ended.
    pub program: u32,
    /// Its user.
    pub user: u32,
    /// Its code, or the signal that has ended it.
    pub status: u32,
    /// Always 0. The whole is 128 bytes large.
    pub rest: [u32; 25],
}

impl Info {
    /// Returns what is known about a signal: only its number, because nobody learns who has sent
    /// it.
    #[must_use]
    pub fn of(signal: Signal) -> Self {
        Self {
            signal: u32::try_from(signal.get()).unwrap_or(0),
            ..Self::default()
        }
    }

    /// Returns what is known about a program that has ended. `status` is the word of `wait`.
    #[must_use]
    pub fn of_child(program: u64, status: u32) -> Self {
        /// `CLD_EXITED` and `CLD_KILLED`.
        const EXITED: u32 = 1;
        const KILLED: u32 = 2;
        let (code, status) = match status & 0x7f {
            0 => (EXITED, status >> 8),
            signal => (KILLED, signal),
        };
        Self {
            code,
            program: u32::try_from(program).unwrap_or(0),
            user: crate::files::USER,
            status,
            ..Self::of(Signal::CHILD)
        }
    }
}

/// The settings of a program for signals.
#[derive(Clone, Debug)]
pub struct Signals {
    /// What is set for each signal.
    actions: [Action; COUNT],
    /// Those that are blocked.
    blocked: SignalSet,
}

/// Returns the place of a signal in the table.
fn place(signal: Signal) -> usize {
    usize::try_from(signal.get()).map_or(0, |number| number.saturating_sub(1))
}

impl Signals {
    /// Begins with what the program has got from the one that started it.
    #[must_use]
    pub fn new(ignored: SignalSet, blocked: SignalSet) -> Self {
        let mut signals = Self {
            actions: [Action::default(); COUNT],
            blocked: blocked.minus(FIXED),
        };
        for (number, action) in (1..).zip(&mut signals.actions) {
            if Signal::new(number).is_some_and(|signal| ignored.minus(FIXED).has(signal)) {
                action.handler = IGNORE;
            }
        }
        signals
    }

    /// Returns what is set for a signal.
    #[must_use]
    pub fn action(&self, signal: Signal) -> Action {
        self.actions.get(place(signal)).copied().unwrap_or_default()
    }

    /// Sets something for a signal. Returns `false` for one that nobody can handle.
    pub fn set_action(&mut self, signal: Signal, action: Action) -> bool {
        if FIXED.has(signal) {
            return false;
        }
        if let Some(place) = self.actions.get_mut(place(signal)) {
            *place = action;
        }
        true
    }

    /// Returns whether a signal does nothing at the moment.
    #[must_use]
    pub fn drops(&self, signal: Signal) -> bool {
        match self.action(signal).handler {
            IGNORE => true,
            DEFAULT => HARMLESS.has(signal),
            _ => false,
        }
    }

    /// Returns whether the program does not want to hear of the results of its children.
    #[must_use]
    pub fn ignores_children(&self) -> bool {
        let action = self.action(Signal::CHILD);
        action.handler == IGNORE || action.flags & NO_WAIT != 0
    }

    /// Returns the blocked signals.
    #[must_use]
    pub const fn blocked(&self) -> SignalSet {
        self.blocked
    }

    /// Changes the blocked signals. Returns those from before.
    pub const fn block(&mut self, set: SignalSet) -> SignalSet {
        let before = self.blocked;
        self.blocked = set.minus(FIXED);
        before
    }

    /// Returns the signals for which this is true.
    fn those(&self, is_one: impl Fn(Signal, &Action) -> bool) -> SignalSet {
        let mut set = SignalSet::EMPTY;
        for (number, action) in (1..).zip(&self.actions) {
            if let Some(signal) = Signal::new(number)
                && is_one(signal, action)
            {
                set = set.with(signal);
            }
        }
        set
    }

    /// Returns those that are ignored because the program wants it. `exec` keeps them.
    #[must_use]
    pub fn ignored(&self) -> SignalSet {
        self.those(|_, action| action.handler == IGNORE)
    }

    /// Returns those that the root program must not end this program for: with a handler, ignored,
    /// harmless, or blocked.
    #[must_use]
    pub fn known_to_root(&self) -> SignalSet {
        let set = self.those(|signal, action| {
            action.handler != DEFAULT || HARMLESS.has(signal) || self.blocked.has(signal)
        });
        set.without(Signal::KILL)
    }

    /// Returns those that `exec` leaves: every handler is forgotten.
    #[must_use]
    pub fn known_after_exec(&self) -> SignalSet {
        Self::new(self.ignored(), self.blocked).known_to_root()
    }

    /// Returns those that can be taken now.
    #[must_use]
    pub const fn open(&self) -> SignalSet {
        SignalSet(!self.blocked.0)
    }

    /// Decides about a signal that has been taken. If a handler is to run, the settings are
    /// already those for the time while it runs.
    pub fn take(&mut self, signal: Signal) -> Next {
        let action = self.action(signal);
        match action.handler {
            IGNORE => Next::Drop,
            DEFAULT if HARMLESS.has(signal) => Next::Drop,
            DEFAULT => Next::End(signal),
            _ => {
                let mut blocked = SignalSet(self.blocked.0 | action.mask);
                if action.flags & NO_DEFER == 0 {
                    blocked = blocked.with(signal);
                }
                let before = self.block(blocked);
                if action.flags & RESET != 0
                    && let Some(place) = self.actions.get_mut(place(signal))
                {
                    place.handler = DEFAULT;
                }
                Next::Run {
                    signal,
                    action,
                    before,
                }
            }
        }
    }
}
