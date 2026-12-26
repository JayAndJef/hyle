//! The stick with `/home`, and what happens when one of its commands fails.
//!
//! **Every command that reads, writes or stores blocks goes through [`Home::carry_out`].** It is the
//! only place that repeats one. Before each attempt, it makes sure that the table of the partitions
//! was read in the present [`Era`], so after everything that can have happened to the stick.

use partitions::Wanted;
use stick_common::{Attempts, Era, Failed, Line, Lost, MOST_RESETS, NotDone, Span};

use crate::borders::{Borders, NotFound, wait_for_ready};
use crate::ledger::Ledger;

/// Why a request has failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// Only this request is concerned.
    Request,
    /// The stick must not be used any more.
    Gone,
    /// The server cannot receive anything any more, so the program must end.
    Stopped(abi::Error),
}

impl From<Failed> for Failure {
    fn from(failed: Failed) -> Self {
        match failed {
            Failed::Lost(Lost::Stopped(error)) => Self::Stopped(error),
            Failed::Lost(_) | Failed::Broken(_) | Failed::Changed | Failed::NoCard => Self::Gone,
            Failed::Protected | Failed::NotReady | Failed::Unknown | Failed::Command => {
                Self::Request
            }
        }
    }
}

/// A command for blocks.
#[derive(Debug)]
enum Step<'a> {
    /// Reads sectors.
    Read(Span, &'a mut [u8]),
    /// Writes sectors.
    Write(Span, &'a [u8]),
    /// Stores the cache.
    Store,
}

/// A stick on which the partition was found. Nobody can read or write its blocks yet.
#[derive(Debug)]
pub(crate) struct Found<L> {
    /// The stick, which gets each command once.
    disk: Attempts<L>,
    /// Which partition is meant.
    wanted: Wanted,
    /// The partition, as it was found first.
    borders: Borders,
    /// In which era the table was read last.
    checked: Era,
}

/// The stick with `/home`.
///
/// After [`Failure::Gone`], the caller drops it. Nothing can make another one then, so the stick
/// stays gone.
#[derive(Debug)]
pub(crate) struct Home<L> {
    /// The stick with its partition.
    stick: Found<L>,
    /// What the next `flush` has to report.
    ledger: Ledger,
    /// Whether it knows SYNCHRONIZE CACHE. This never changes.
    knows_cache: bool,
}

impl<L: Line> Found<L> {
    /// Finds the partition on a stick that is ready.
    pub(crate) fn find(mut disk: Attempts<L>, wanted: Wanted) -> Result<Self, NotFound> {
        let (borders, checked) = Borders::find(&mut disk, wanted)?;
        Ok(Self {
            disk,
            wanted,
            borders,
            checked,
        })
    }

    /// Returns the way to the stick.
    pub(crate) const fn line(&mut self) -> &mut L {
        self.disk.line()
    }

    /// Tells the stick once to store its cache.
    pub(crate) fn store_cache(&mut self) -> Result<(), NotDone> {
        self.disk.store_cache()
    }

    /// Resets the stick.
    pub(crate) fn recover(&mut self) -> Result<(), Failure> {
        Ok(self.disk.recover()?)
    }

    /// Makes sure that the table was read in the present era, and that it is still the same.
    pub(crate) fn check_table(&mut self) -> Result<(), Failure> {
        if self.checked == self.disk.era() {
            return Ok(());
        }
        match Borders::find(&mut self.disk, self.wanted) {
            Ok((borders, era)) if borders == self.borders => {
                self.checked = era;
                Ok(())
            }
            Err(NotFound::Failed(Failed::Lost(Lost::Stopped(error)))) => {
                Err(Failure::Stopped(error))
            }
            // Whatever it is: another card, or one that nobody can read.
            Ok(_) | Err(_) => Err(Failure::Gone),
        }
    }
}

impl<L> Found<L> {
    /// Returns how many blocks the partition has.
    pub(crate) fn blocks(&self) -> u64 {
        self.borders.blocks()
    }

    /// Returns whether the stick lets anybody write, as far as is known.
    pub(crate) const fn is_writable(&self) -> bool {
        self.disk.is_writable()
    }

    /// Uses another way to the same stick from now on.
    pub(crate) fn with_line<M>(self, line: M) -> Found<M> {
        Found {
            disk: self.disk.with_line(line),
            wanted: self.wanted,
            borders: self.borders,
            checked: self.checked,
        }
    }
}

impl<L: Line> Home<L> {
    /// Serves this stick. `knows_cache` says whether it knows SYNCHRONIZE CACHE. If not, it never
    /// gets that.
    pub(crate) fn new(stick: Found<L>, knows_cache: bool) -> Self {
        Self {
            ledger: Ledger::new(stick.disk.late_errors()),
            stick,
            knows_cache,
        }
    }

    /// Returns the way to the stick.
    pub(crate) const fn line(&mut self) -> &mut L {
        self.stick.line()
    }

    /// Returns whether the stick lets anybody write, as far as is known.
    pub(crate) const fn is_writable(&self) -> bool {
        self.stick.is_writable()
    }

    /// Reads blocks. `bytes` has exactly their size.
    pub(crate) fn read(&mut self, first: u64, bytes: &mut [u8], count: u64) -> Result<(), Failure> {
        let span = self
            .stick
            .borders
            .span(first, count)
            .ok_or(Failure::Request)?;
        self.carry_out(Step::Read(span, bytes))
    }

    /// Writes blocks. `bytes` has exactly their size.
    pub(crate) fn write(&mut self, first: u64, bytes: &[u8], count: u64) -> Result<(), Failure> {
        let span = self
            .stick
            .borders
            .span(first, count)
            .ok_or(Failure::Request);
        let result = span.and_then(|span| self.carry_out(Step::Write(span, bytes)));
        self.ledger
            .note_write(result.is_ok(), self.stick.disk.era());
        result
    }

    /// Stores everything that was written since the last call. After [`Failure::Request`], nobody
    /// knows which of it is stored.
    pub(crate) fn flush(&mut self) -> Result<(), Failure> {
        let result = if self.knows_cache {
            self.carry_out(Step::Store)
        } else {
            Ok(())
        };
        let disk = &self.stick.disk;
        let is_kept = self
            .ledger
            .end_flush(self.knows_cache, disk.era(), disk.late_errors());
        result.and(is_kept.then_some(()).ok_or(Failure::Request))
    }

    /// Carries out a command. If nobody knows how it has ended, this resets the stick and tries once
    /// more. A stick that needs time gets that. One that was reset gets the command again, and so
    /// does one that had to report an earlier failure first.
    fn carry_out(&mut self, mut step: Step<'_>) -> Result<(), Failure> {
        let stick = &mut self.stick;
        let mut has_recovered = false;
        let mut repeats = 0_u32;
        let mut until = None;
        loop {
            stick.check_table()?;
            let result = match &mut step {
                Step::Read(span, bytes) => stick.disk.read(*span, bytes),
                Step::Write(span, bytes) => stick.disk.write(&stick.borders, *span, bytes),
                Step::Store => stick.disk.store_cache(),
            };
            match result {
                Ok(()) => return Ok(()),
                Err(NotDone::Reset | NotDone::Earlier(_)) if repeats < MOST_RESETS => {
                    repeats = repeats.saturating_add(1);
                }
                Err(NotDone::Reset | NotDone::Earlier(_) | NotDone::Event) => {
                    return Err(Failure::Request);
                }
                Err(NotDone::GettingReady) => {
                    if let Err(NotDone::Failed(failed)) =
                        wait_for_ready(&mut stick.disk, &mut until)
                    {
                        return Err(failed.into());
                    }
                }
                Err(
                    NotDone::Failed(Failed::Broken(_)) | NotDone::Unexplained(Failed::Broken(_)),
                ) if !has_recovered => {
                    stick.recover()?;
                    has_recovered = true;
                }
                Err(NotDone::Failed(failed) | NotDone::Unexplained(failed)) => {
                    return Err(failed.into());
                }
            }
        }
    }
}
