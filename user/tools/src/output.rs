//! Collecting text before it is printed.

use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::num::NonZeroU64;

use protocol::Failure;
use protocol::streams::Kind;
use runtime::root::RootCalls;

use crate::tool::{Tool, visible};

/// How many bytes are collected at most. So many fit into the buffer of a server.
const COLLECTED: usize = 1 << 16;

/// Why a tool cannot go on with what it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// Nothing more can be printed, so the tool should end.
    NoOutput,
    /// Something is wrong with one file or folder, and a message has said it. The tool goes on
    /// with the next one.
    Failed,
}

/// The output of a tool that prints much in small parts.
///
/// It sends what it has collected before every request for more input. So somebody at a terminal
/// sees at once what the last line has led to, and a tool soon finds out that nobody reads its
/// output any more.
#[derive(Debug)]
pub struct Output<'t, 'a, C> {
    /// Prints.
    tool: &'t Tool<'a, C>,
    /// What is collected.
    bytes: Vec<u8>,
    /// What is behind the output, if the server says it.
    kind: Option<Kind>,
}

impl<'t, 'a, C: RootCalls> Output<'t, 'a, C> {
    /// Has collected nothing yet.
    pub fn new(tool: &'t Tool<'a, C>) -> Self {
        let out = tool.command.stream(tool.command.streams().stdout);
        // Without an answer, printing will say what is wrong.
        let kind = out.and_then(|out| out.kind().ok()).map(|(kind, _)| kind);
        Self {
            tool,
            bytes: Vec::with_capacity(COLLECTED),
            kind,
        }
    }

    /// Returns the number of the file into which the output goes, if that is one.
    pub const fn file(&self) -> Option<NonZeroU64> {
        match self.kind {
            Some(Kind::File(number)) => Some(number),
            _ => None,
        }
    }

    /// Returns a path as it is printed. In a terminal, no character of it can do harm.
    pub fn path<'p>(&self, path: &'p str) -> Cow<'p, str> {
        if self.kind == Some(Kind::Terminal) {
            Cow::Owned(visible(path))
        } else {
            Cow::Borrowed(path)
        }
    }

    /// Adds bytes, which need not be text.
    ///
    /// # Errors
    /// [`Stop::NoOutput`].
    pub fn add(&mut self, bytes: &[u8]) -> Result<(), Stop> {
        if bytes.len() > COLLECTED.saturating_sub(self.bytes.len()) {
            self.send()?;
        }
        if bytes.len() >= COLLECTED {
            return self.print(bytes);
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    /// Sends what is collected.
    ///
    /// # Errors
    /// [`Stop::NoOutput`].
    pub fn send(&mut self) -> Result<(), Stop> {
        if self.bytes.is_empty() {
            return Ok(());
        }
        let result = self.print(&self.bytes);
        self.bytes.clear();
        result
    }

    /// Sends these bytes.
    fn print(&self, bytes: &[u8]) -> Result<(), Stop> {
        if self.tool.print_bytes(bytes) {
            Ok(())
        } else {
            Err(Stop::NoOutput)
        }
    }

    /// Prints a message, after all output so far. Returns [`Stop::Failed`], or
    /// [`Stop::NoOutput`] if the output could not be sent.
    pub fn say(&mut self, what: &str, why: &str) -> Stop {
        match self.send() {
            Ok(()) => {
                self.tool.say(what, why);
                Stop::Failed
            }
            Err(stop) => stop,
        }
    }

    /// Does the same for a request that has failed.
    pub fn report(&mut self, what: &str, failure: Failure) -> Stop {
        self.say(what, crate::tool::reason(failure))
    }

    /// Sends the rest, and returns the result of the tool.
    pub fn end(mut self, is_done: bool) -> u64 {
        let is_sent = self.send().is_ok();
        self.tool.result(is_done && is_sent)
    }
}
