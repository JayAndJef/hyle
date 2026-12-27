//! The requests that wait for the stick.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use protocol::{Error, Failure, ProgramNumber};
use runtime::server::Kept;

use crate::Request;
use crate::stick::{Done, Job, Stick, StickId};

/// How many requests can wait for the stick, with the one that has a job.
pub(crate) const MAX_WAITING: usize = 30;

/// Why a request has no answer yet.
#[derive(Debug)]
pub(crate) enum Stop {
    /// It has failed.
    Error(Error),
    /// It needs the result of this job first.
    Job(Job),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

/// Where a path of a request has led.
#[derive(Clone, Debug)]
pub(crate) struct Led {
    /// The path in the request.
    pub(crate) text: String,
    /// The path from the top of the tree on.
    pub(crate) path: String,
    /// Whether the way has ended with `/`.
    pub(crate) ends_with_slash: bool,
}

/// What the server knows while it carries out a request.
///
/// A request that needs the stick is carried out from its start again after each job. It goes on
/// to the first job without a result. So it reads like any other request, and nothing has to
/// remember how far it was.
#[derive(Debug, Default)]
pub(crate) struct Turn {
    /// The stick at the start of the request, as soon as somebody has asked.
    pub(crate) stick: Option<Option<Stick>>,
    /// The results of the jobs so far.
    results: Vec<Result<Done, Error>>,
    /// How many of them the request has used since its last start.
    used: usize,
    /// The paths and names of the request, in the order in which it needs them.
    texts: Vec<String>,
    /// How many of them it has used since its last start.
    used_texts: usize,
    /// Where its paths have led, in the same order.
    led: Vec<Led>,
    /// How many of them it has used since its last start.
    used_led: usize,
    /// The same from before it had to wait for its turn.
    earlier: Vec<Led>,
}

impl Turn {
    /// Starts the request again.
    pub(crate) const fn start(&mut self) {
        self.used = 0;
        self.used_texts = 0;
        self.used_led = 0;
    }

    /// Returns whether no job of the request has a result yet.
    pub(crate) const fn is_new(&self) -> bool {
        self.results.is_empty()
    }

    /// Returns the next text of the request, if it has read this one before.
    ///
    /// Each text is read only once. Another Thread of the program could change the buffer
    /// meanwhile, and then the result for one path would count for another.
    pub(crate) fn text(&mut self) -> Option<String> {
        let text = self.texts.get(self.used_texts)?;
        self.used_texts = self.used_texts.saturating_add(1);
        Some(text.clone())
    }

    /// Notes a text that the request has read.
    pub(crate) fn add_text(&mut self, text: &str) {
        self.texts.push(text.into());
        self.used_texts = self.used_texts.saturating_add(1);
    }

    /// Returns where the next path has led, if the request has followed it before. `text` is the path
    /// in the request.
    ///
    /// Each path is followed only once. Somebody could change a link on the way meanwhile, and the
    /// request would ask for other jobs. From before its turn, a path counts only if the program
    /// has not put another one into its buffer.
    pub(crate) fn led(&mut self, text: &str) -> Option<Led> {
        let index = self.used_led;
        if index == self.led.len() {
            let earlier = self.earlier.get(index).filter(|led| led.text == text)?;
            self.led.push(earlier.clone());
        }
        self.used_led = index.saturating_add(1);
        self.led.get(index).cloned()
    }

    /// Notes where a path has led.
    pub(crate) fn add_led(&mut self, led: Led) {
        self.led.push(led);
        self.used_led = self.used_led.saturating_add(1);
    }

    /// Returns what stays while the request waits for its turn: only where its paths have led.
    pub(crate) fn wait(self) -> Self {
        Self {
            earlier: self.led,
            ..Self::default()
        }
    }

    /// Returns the result of the next job. A request always asks for the same jobs in the same
    /// order: its paths stay the same, and no other request can change the stick meanwhile.
    ///
    /// # Errors
    /// - [`Stop::Job`] if this job has not been done yet.
    /// - [`Stop::Error`] if it has failed.
    pub(crate) fn ask(&mut self, job: Job) -> Result<Done, Stop> {
        let Some(result) = self.results.get(self.used) else {
            return Err(Stop::Job(job));
        };
        self.used = self.used.saturating_add(1);
        result.clone().map_err(Stop::Error)
    }

    /// Adds the result of the last job.
    pub(crate) fn add(&mut self, result: Result<Done, Error>) {
        self.results.push(result);
    }
}

/// A request without an answer.
#[derive(Debug)]
pub(crate) struct Waiting {
    /// Who asks.
    pub(crate) client: ProgramNumber,
    /// What for.
    pub(crate) request: Request,
    /// The stick that was there when it came.
    pub(crate) stick: StickId,
    /// For the answer. `None` if nobody waits for it any more.
    pub(crate) kept: Option<Kept>,
    /// How far it is.
    pub(crate) turn: Turn,
}

/// All requests that wait for the stick, the oldest one first. Only that one can have a job.
#[derive(Debug)]
pub(crate) struct Queue {
    /// The requests. The memory for them is there from the start.
    waiting: VecDeque<Waiting>,
}

impl Queue {
    /// Nobody waits.
    ///
    /// # Errors
    /// [`Error::OutOfMemory`] if there is no memory for the list.
    pub(crate) fn new() -> Result<Self, Failure> {
        let mut waiting = VecDeque::new();
        // The first one can have a job for which nobody waits any more.
        let most = MAX_WAITING.saturating_add(1);
        let reserved = waiting.try_reserve_exact(most);
        reserved.map_err(|_| Failure::Error(Error::OutOfMemory))?;
        Ok(Self { waiting })
    }

    /// Makes sure that there is room for one more.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if 30 requests wait.
    pub(crate) fn check_room(&self) -> Result<(), Error> {
        let waiting = self.waiting.iter().filter(|one| one.kept.is_some());
        if waiting.count() < MAX_WAITING {
            Ok(())
        } else {
            Err(Error::LimitReached)
        }
    }

    /// Adds a request behind all others.
    pub(crate) fn add(&mut self, one: Waiting) {
        self.waiting.push_back(one);
    }

    /// Returns the request whose turn it is.
    pub(crate) fn first(&mut self) -> Option<&mut Waiting> {
        self.waiting.front_mut()
    }

    /// Takes out the request whose turn it is.
    pub(crate) fn finish(&mut self) -> Option<Waiting> {
        self.waiting.pop_front()
    }

    /// Takes out the request of a program. Returns what its answer needs. If `is_busy`, a job of
    /// the first request is in progress. Then that one stays until the job is finished, but
    /// nobody waits for it any more.
    pub(crate) fn leave(&mut self, client: ProgramNumber, is_busy: bool) -> Option<Kept> {
        let mut waiting = self.waiting.iter();
        let index = waiting.position(|one| one.client == client && one.kept.is_some())?;
        if index == 0 && is_busy {
            self.waiting.front_mut()?.kept.take()
        } else {
            self.waiting.remove(index)?.kept
        }
    }
}
