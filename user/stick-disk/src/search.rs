//! What the server knows about each stick, and which one it chooses.
//!
//! `docs/spec/stick-disk.md` has the table with the decisions. This module is that table.

use alloc::vec::Vec;

use stick_common::{Device, Key};

/// What the look at a stick has shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The partition for `/home` is on it.
    Fits,
    /// It is certain that the partition is not there, or cannot be used.
    DoesNotFit,
    /// Nobody knows.
    Unknown,
}

/// A stick that has arrived before the decision.
#[derive(Clone, Copy, Debug)]
struct Entry {
    /// Which one it is at its driver.
    key: Key,
    /// What it says it is.
    device: Device,
    /// The result, if there is one.
    verdict: Option<Verdict>,
}

/// Why the server uses no stick. Several can be true at once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct NoStick {
    /// Several sticks fit.
    pub(crate) are_several: bool,
    /// Nobody knows what is on these.
    pub(crate) unknown: Vec<Device>,
    /// A driver has not said that it has looked.
    pub(crate) misses_driver: bool,
}

/// Everything that counts for the decision.
#[derive(Debug)]
pub(crate) struct Search {
    /// All sticks that have arrived.
    entries: Vec<Entry>,
    /// How many of them there can be.
    most: usize,
    /// One for which there was no room.
    excess: Option<Device>,
    /// How many drivers must look.
    drivers: usize,
    /// How many have said that they have.
    looked: usize,
    /// Whether a driver has ended without saying so.
    misses_driver: bool,
}

impl Search {
    /// Waits for so many drivers, and remembers at most so many sticks.
    pub(crate) const fn new(drivers: usize, most: usize) -> Self {
        Self {
            entries: Vec::new(),
            most,
            excess: None,
            drivers,
            looked: 0,
            misses_driver: false,
        }
    }

    /// Returns whether there is room for another stick.
    pub(crate) const fn has_room(&self) -> bool {
        self.entries.len() < self.most
    }

    /// Notes a stick that has arrived. `key` is `None` if there is no room for it.
    pub(crate) fn add(&mut self, key: Option<Key>, device: Device) {
        match key {
            Some(key) => self.entries.push(Entry {
                key,
                device,
                verdict: None,
            }),
            None => self.excess = Some(device),
        }
    }

    /// Notes what the look at a stick has shown.
    pub(crate) fn judge(&mut self, key: Key, verdict: Verdict) {
        let mut entries = self.entries.iter_mut();
        // The last one, if a driver has used a number twice.
        if let Some(entry) = entries.rfind(|entry| entry.key == key) {
            entry.verdict = Some(verdict);
        }
    }

    /// Notes which sticks are not there any more. Only "does not fit" outlives the stick: this one
    /// cannot be the right one. Any other could have been.
    pub(crate) fn settle(&mut self, is_there: impl Fn(Key) -> bool) {
        for entry in &mut self.entries {
            if entry.verdict != Some(Verdict::DoesNotFit) && !is_there(entry.key) {
                entry.verdict = Some(Verdict::Unknown);
            }
        }
    }

    /// A driver has looked at everything.
    pub(crate) const fn hear_looked(&mut self) {
        self.looked = self.looked.saturating_add(1);
    }

    /// A driver has ended before that.
    pub(crate) const fn miss_driver(&mut self) {
        self.misses_driver = true;
    }

    /// Returns whether no stick can be chosen any more, because a driver has ended. Then the
    /// decision comes at once.
    pub(crate) const fn is_hopeless(&self) -> bool {
        self.misses_driver
    }

    /// Returns whether every driver has looked, and every stick has a result.
    pub(crate) fn is_complete(&self) -> bool {
        self.looked >= self.drivers && self.entries.iter().all(|entry| entry.verdict.is_some())
    }

    /// Returns the stick for `/home`. Whatever is missing now counts against all of them.
    pub(crate) fn decide(&self) -> Result<(Key, Device), NoStick> {
        let mut fitting = self
            .entries
            .iter()
            .filter(|entry| entry.verdict == Some(Verdict::Fits));
        let (first, second) = (fitting.next(), fitting.next());
        let unknown = self
            .entries
            .iter()
            .filter(|entry| matches!(entry.verdict, None | Some(Verdict::Unknown)));
        let unknown = unknown.map(|entry| entry.device);
        let reasons = NoStick {
            are_several: second.is_some(),
            unknown: unknown.chain(self.excess).collect(),
            misses_driver: self.misses_driver || self.looked < self.drivers,
        };
        match first {
            Some(entry) if reasons == NoStick::default() => Ok((entry.key, entry.device)),
            _ => Err(reasons),
        }
    }
}
