//! The secret state, from which all answers come.

use sha2::{Digest, Sha256};

use crate::source::NUMBERS;

/// How many new numbers go into the state with each request.
pub(crate) const FRESH: usize = 4;

/// Begins the input for an answer.
const FOR_ANSWER: u8 = 1;

/// Begins the input for the next state.
const FOR_STATE: u8 = 2;

/// The state. Whoever knows it knows all answers until the next good number of the processor.
pub(crate) struct State([u8; 32]);

impl State {
    /// Makes the first state from the numbers of the check and the counter of the processor.
    pub(crate) fn new(numbers: &[u64; NUMBERS], counter: u64) -> Self {
        let bytes = numbers.map(u64::to_le_bytes);
        let hash = Sha256::new()
            .chain_update(bytes.as_flattened())
            .chain_update(counter.to_le_bytes());
        Self(hash.finalize().into())
    }

    /// Returns the answer that belongs to this state, as four words.
    pub(crate) fn answer(&self) -> [u64; 4] {
        let hash = Sha256::new()
            .chain_update([FOR_ANSWER])
            .chain_update(self.0);
        let bytes: [u8; 32] = hash.finalize().into();
        let mut words = [0; 4];
        let (parts, _) = bytes.as_chunks();
        for (word, part) in words.iter_mut().zip(parts) {
            *word = u64::from_le_bytes(*part);
        }
        words
    }

    /// Returns the next state. Each number that is missing counts as 0, so that the input always
    /// has the same length. No good number is 0, so this cannot be confused with one.
    pub(crate) fn next(&self, fresh: [Option<u64>; FRESH], counter: u64) -> Self {
        let fresh = fresh.map(|number| number.unwrap_or(0).to_le_bytes());
        let hash = Sha256::new()
            .chain_update([FOR_STATE])
            .chain_update(self.0)
            .chain_update(fresh.as_flattened())
            .chain_update(counter.to_le_bytes());
        Self(hash.finalize().into())
    }
}
