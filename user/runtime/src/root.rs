//! Asking the root program: for memory, for programs and for services.
//!
//! [`Root`] has one function for each request of `docs/spec/memory-server.md` and
//! `docs/spec/process-server.md`, and two that need several requests: [`Root::load`] and
//! [`Root::start`] read the file of a program. A range that is too large for one request
//! takes several. What happens if a later one fails is written at each function. The requests
//! of `docs/spec/copies.md`, which copy programs and send signals, are among them.

mod copies;
mod load;
mod memory;
mod programs;

use core::num::NonZeroU64;

use protocol::programs::ROOT_SLOT;
use protocol::{Failure, memory as pages, programs as processes};

use crate::calls::SystemCalls;
use crate::client::Connection;

pub use load::{Loaded, MAX_ENTRIES, Settings, StartError, is_unix};
#[cfg(feature = "stand-in")]
pub(crate) use memory::sealed::Sealed;
pub use memory::{DeviceMapping, DevicePages, Mapping, RootCalls, Usage};
pub use programs::MarkError;

/// The root program, as one of its clients sees it.
///
/// # Errors
/// Every function can fail with these, besides the errors that it lists:
/// - [`Error::Gone`](protocol::Error::Gone) if this program has no capability for the root
///   program any more.
/// - [`Failure::Malformed`] if the answer breaks the protocol.
///
/// # Examples
/// ```no_run
/// use protocol::memory::Access;
/// use runtime::root::Root;
///
/// let root = Root::new();
/// let memory = root.map(16, Access::ReadWrite)?;
/// assert_eq!(memory.write(5, b"Hyle!"), Ok(()));
/// root.unmap(memory)?;
/// # Ok::<(), protocol::Failure>(())
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Root<C = SystemCalls> {
    /// What sends the requests.
    calls: C,
    /// The capability in [`ROOT_SLOT`].
    connection: Connection<C>,
}

impl Root {
    /// Every program finds the root program in the same slot.
    #[must_use]
    pub const fn new() -> Self {
        Self::with_calls(SystemCalls)
    }
}

impl Default for Root {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: Copy> Root<C> {
    /// Does the same with other calls. A test uses a client of the
    /// [stand-in](crate::stand_in::root) for the root program.
    #[must_use]
    pub const fn with_calls(calls: C) -> Self {
        Self {
            calls,
            connection: Connection::with_calls(calls, ROOT_SLOT, None),
        }
    }

    /// Returns what sends the requests, for example for a [`Log`](crate::log::Log).
    pub const fn calls(&self) -> C {
        self.calls
    }

    /// Returns the connection, for requests that have no function here.
    #[must_use]
    pub const fn connection(&self) -> Connection<C> {
        self.connection
    }
}

impl<C: RootCalls> Root<C> {
    /// Returns which versions the root program speaks: of protocol 1, about memory, and of
    /// protocol 2, about programs.
    ///
    /// # Errors
    /// Only those that every function has.
    pub fn versions(&self) -> Result<(NonZeroU64, NonZeroU64), Failure> {
        let answer = self.connection.ask(&pages::Request::Describe)?;
        let pages::Answer::Describe { version: memory } = answer else {
            return Err(Failure::Malformed);
        };
        let answer = self.connection.ask(&processes::Request::Describe)?;
        let processes::Answer::Describe { version: programs } = answer else {
            return Err(Failure::Malformed);
        };
        Ok((memory, programs))
    }
}

/// Splits `pages` Pages into pieces of at most `most`. Returns the number of the first Page
/// and the size of each. `most` is not 0.
fn pieces(pages: u64, most: u64) -> impl DoubleEndedIterator<Item = (u64, u64)> {
    // Neither step overflows, because no piece starts after the last Page.
    (0..pages.div_ceil(most)).map(move |number| {
        let first = number * most;
        (first, most.min(pages - first))
    })
}
