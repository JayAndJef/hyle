//! Numbers that nobody can guess, from the server [`random`](protocol::random).

use protocol::Failure;
use protocol::random::{Answer, Request};

use crate::calls::SystemCalls;
use crate::links::Link;
use crate::root::RootCalls;

/// The server `random`, as one of its clients sees it.
///
/// It has no buffer, so the link finds the next server by itself after a crash.
///
/// # Errors
/// Every function can fail only with the errors of [`Link::ask`].
///
/// # Examples
/// ```no_run
/// use protocol::random::SERVICE;
/// use protocol::{Error, Name};
/// use runtime::random::Random;
///
/// # fn example(links: &runtime::links::Links) -> Result<(), protocol::Failure> {
/// let service = Name::new(SERVICE).ok_or(Error::NotFound)?;
/// let random = Random::new(links.get(service)?);
/// let mut key = [0; 32];
/// random.fill(&mut key)
/// # }
/// ```
#[derive(Debug)]
pub struct Random<'a, C = SystemCalls> {
    /// The server.
    link: &'a Link<C>,
}

impl<C> Clone for Random<'_, C> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<C> Copy for Random<'_, C> {}

impl<'a, C: RootCalls> Random<'a, C> {
    /// Uses the server behind this link.
    #[must_use]
    pub const fn new(link: &'a Link<C>) -> Self {
        Self { link }
    }

    /// Returns 256 new random bits.
    ///
    /// # Errors
    /// See [`Random`].
    pub fn draw(&self) -> Result<[u64; 4], Failure> {
        match self.link.ask(&Request::Draw)? {
            Answer::Draw { words } => Ok(words),
            Answer::Describe { .. } => Err(Failure::Malformed),
        }
    }

    /// Fills `bytes` with random ones, 32 with each request.
    ///
    /// # Errors
    /// See [`Random`]. A part of `bytes` may be filled then.
    pub fn fill(&self, bytes: &mut [u8]) -> Result<(), Failure> {
        for part in bytes.chunks_mut(32) {
            let words = self.draw()?.map(u64::to_le_bytes);
            for (place, byte) in part.iter_mut().zip(words.as_flattened()) {
                *place = *byte;
            }
        }
        Ok(())
    }
}
