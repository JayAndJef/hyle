//! The places in the buffer, and what is in progress at each.

use runtime::server::Kept;

use crate::driver::{PLACES_HERE, Tag};

/// What a request does with its blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// It reads them.
    Read,
    /// It writes them.
    Write,
}

/// How far a request is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    /// The disk works on it.
    Working,
    /// It has worked.
    Done,
    /// It has failed.
    Failed,
}

/// A place that is taken.
#[derive(Debug)]
pub(crate) struct Taken {
    /// What the request does.
    pub(crate) kind: Kind,
    /// How many blocks it has.
    pub(crate) count: u64,
    /// How far it is.
    pub(crate) progress: Progress,
    /// The `finish` that waits for it.
    pub(crate) finish: Option<Kept>,
    /// Whether its client has ended. Then the place is free as soon as the disk is done.
    pub(crate) is_left: bool,
}

/// All places. The one with the number `p` uses the tag `p`.
#[derive(Debug, Default)]
pub(crate) struct Places([Option<Taken>; PLACES_HERE]);

impl Places {
    /// Returns a place, or `None` if there is none with this number.
    pub(crate) fn get(&mut self, place: usize) -> Option<&mut Option<Taken>> {
        self.0.get_mut(place)
    }

    /// Returns the tag of a place that a client names, or `None` if there is none.
    pub(crate) fn find(&self, place: u64) -> Option<Tag> {
        let tag = usize::try_from(place).ok()?;
        (tag < self.0.len()).then_some(tag)
    }

    /// Returns whether the disk works on any request.
    pub(crate) fn is_working(&self) -> bool {
        self.in_progress().next().is_some()
    }

    /// Returns whether the disk works on a write.
    pub(crate) fn is_writing(&self) -> bool {
        self.in_progress().any(|taken| taken.kind == Kind::Write)
    }

    /// Returns the requests on which the disk works.
    fn in_progress(&self) -> impl Iterator<Item = &Taken> {
        let taken = self.0.iter().flatten();
        taken.filter(|taken| taken.progress == Progress::Working)
    }

    /// Notes that the disk does not work on a request any more. Returns what it was, or `None` if
    /// there was none.
    pub(crate) fn end(&mut self, tag: Tag, has_worked: bool) -> Option<Kind> {
        let place = self.0.get_mut(tag)?;
        let taken = place.as_mut()?;
        if taken.progress != Progress::Working {
            return None;
        }
        taken.progress = if has_worked {
            Progress::Done
        } else {
            Progress::Failed
        };
        let kind = taken.kind;
        if taken.is_left {
            *place = None;
        }
        Some(kind)
    }

    /// Forgets the client. What the disk still works on stays. Returns the `finish` that has
    /// waited.
    pub(crate) fn leave(&mut self) -> Option<Kept> {
        let mut waited = None;
        for place in &mut self.0 {
            let Some(taken) = place else {
                continue;
            };
            waited = taken.finish.take().or(waited);
            taken.is_left = true;
            if taken.progress != Progress::Working {
                *place = None;
            }
        }
        waited
    }

    /// Forgets that a `finish` waits, because its client does not any more.
    pub(crate) fn stop_waiting(&mut self) {
        for taken in self.0.iter_mut().flatten() {
            taken.finish = None;
        }
    }
}
