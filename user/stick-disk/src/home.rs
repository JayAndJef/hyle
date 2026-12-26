//! The stick with `/home`, and what happens when one of its commands fails.
//!
//! **Every command that reads, writes or stores blocks goes through [`Home::carry_out`].** It is the
//! only place that repeats one. Before each attempt, it makes sure that the table of the partitions
//! was read in the present [`Era`], so after everything that can have happened to the stick.

use partitions::Wanted;
use stick_common::{Attempts, Era, Failed, Line, Lost, MOST_RESETS, NotDone, Span, Trouble};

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

/// What the stick knows about SYNCHRONIZE CACHE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cache {
    /// Nobody has tried.
    Untested,
    /// It has carried it out.
    Stores,
    /// It does not know the command, or cannot deal with it. It never gets it again.
    Unknown,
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

/// The stick with `/home`.
///
/// After [`Failure::Gone`], the caller drops it. Nothing can make another one then, so the stick
/// stays gone.
#[derive(Debug)]
pub(crate) struct Home<L> {
    /// The stick, which gets each command once.
    disk: Attempts<L>,
    /// Which partition is meant.
    wanted: Wanted,
    /// The partition, as it was found first.
    borders: Borders,
    /// In which era the table was read last.
    checked: Era,
    /// What the next `flush` has to report.
    ledger: Ledger,
    /// Whether it can store its cache.
    cache: Cache,
}

impl<L: Line> Home<L> {
    /// Finds the partition on a stick that is ready.
    pub(crate) fn find(mut disk: Attempts<L>, wanted: Wanted) -> Result<Self, NotFound> {
        let (borders, checked) = Borders::find(&mut disk, wanted)?;
        Ok(Self {
            disk,
            wanted,
            borders,
            checked,
            ledger: Ledger::default(),
            cache: Cache::Untested,
        })
    }

    /// Returns the way to the stick.
    pub(crate) const fn line(&mut self) -> &mut L {
        self.disk.line()
    }

    /// Tells the stick once to store its cache, to find out whether it can do that. Nothing was
    /// written yet. The caller passes the result to [`learn`](Self::learn).
    pub(crate) fn test_cache(&mut self) -> Result<(), NotDone> {
        self.check_table().map_err(|failure| {
            NotDone::Failed(match failure {
                Failure::Stopped(error) => Failed::Lost(Lost::Stopped(error)),
                Failure::Gone | Failure::Request => Failed::Changed,
            })
        })?;
        self.disk.store_cache()
    }

    /// Notes what [`test_cache`](Self::test_cache) has shown, and resets the stick if that is
    /// necessary. If the result says nothing about the command, the first `flush` finds it out.
    /// Fails only if the stick cannot be used any more.
    pub(crate) fn learn(&mut self, result: Result<(), NotDone>) -> Result<(), Failure> {
        let failed = match result {
            Ok(()) => {
                self.cache = Cache::Stores;
                return Ok(());
            }
            Err(NotDone::Reset | NotDone::GettingReady) => return Ok(()),
            Err(NotDone::Failed(failed)) => failed,
        };
        if let Failed::Broken(_) = failed {
            self.disk.recover()?;
        }
        if is_no_command(failed) {
            self.cache = Cache::Unknown;
            return Ok(());
        }
        match failed.into() {
            Failure::Gone if !matches!(failed, Failed::Broken(_)) => Err(Failure::Gone),
            Failure::Stopped(error) => Err(Failure::Stopped(error)),
            Failure::Gone | Failure::Request => Ok(()),
        }
    }

    /// Reads blocks. `bytes` has exactly their size.
    pub(crate) fn read(&mut self, first: u64, bytes: &mut [u8], count: u64) -> Result<(), Failure> {
        let span = self.borders.span(first, count).ok_or(Failure::Request)?;
        self.carry_out(Step::Read(span, bytes))
    }

    /// Writes blocks. `bytes` has exactly their size.
    pub(crate) fn write(&mut self, first: u64, bytes: &[u8], count: u64) -> Result<(), Failure> {
        let span = self.borders.span(first, count).ok_or(Failure::Request);
        let result = span.and_then(|span| self.carry_out(Step::Write(span, bytes)));
        self.ledger.note_write(result.is_ok(), self.disk.era());
        result
    }

    /// Stores everything that was written since the last call. After [`Failure::Request`], nobody
    /// knows which of it is stored.
    pub(crate) fn flush(&mut self) -> Result<(), Failure> {
        let result = match self.cache {
            Cache::Unknown => Ok(()),
            Cache::Untested | Cache::Stores => self.carry_out(Step::Store),
        };
        let is_stored = self.ledger.end_flush(result.is_ok(), self.disk.era());
        result.and(is_stored.then_some(()).ok_or(Failure::Request))
    }

    /// Makes sure that the table was read in the present era, and that it is still the same.
    fn check_table(&mut self) -> Result<(), Failure> {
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

    /// Carries out a command. If nobody knows how it has ended, this resets the stick and tries once
    /// more. A stick that needs time gets that, and one that was reset gets the command again.
    fn carry_out(&mut self, mut step: Step<'_>) -> Result<(), Failure> {
        let is_test = matches!(step, Step::Store) && self.cache == Cache::Untested;
        let mut has_recovered = false;
        let mut resets = 0_u32;
        let mut until = None;
        loop {
            self.check_table()?;
            let result = match &mut step {
                Step::Read(span, bytes) => self.disk.read(*span, bytes),
                Step::Write(span, bytes) => self.disk.write(&self.borders, *span, bytes),
                Step::Store => self.disk.store_cache(),
            };
            let failed = match result {
                Ok(()) => {
                    if is_test {
                        self.cache = Cache::Stores;
                    }
                    return Ok(());
                }
                Err(NotDone::Reset) => {
                    resets = resets.saturating_add(1);
                    if resets > MOST_RESETS {
                        return Err(Failure::Request);
                    }
                    continue;
                }
                Err(NotDone::GettingReady) => match wait_for_ready(&mut self.disk, &mut until) {
                    Err(NotDone::Failed(failed)) => return Err(failed.into()),
                    _ => continue,
                },
                Err(NotDone::Failed(failed)) => failed,
            };
            match failed {
                failed if is_test && is_no_command(failed) => {
                    return self.learn(Err(NotDone::Failed(failed)));
                }
                Failed::Broken(_) if !has_recovered => {
                    self.disk.recover()?;
                    has_recovered = true;
                }
                failed => return Err(failed.into()),
            }
        }
    }
}

/// Returns whether a stick that has never stored its cache cannot do that at all. Some say so,
/// some never answer this command, and others refuse it like something that is no command.
fn is_no_command(failed: Failed) -> bool {
    match failed {
        Failed::Unknown => true,
        Failed::Broken(trouble) => trouble == Trouble::NoAnswer || trouble.is_refusal(),
        _ => false,
    }
}

impl<L> Home<L> {
    /// Returns how many blocks the partition has.
    pub(crate) fn blocks(&self) -> u64 {
        self.borders.blocks()
    }

    /// Returns whether the stick lets anybody write, as far as is known.
    pub(crate) const fn is_writable(&self) -> bool {
        self.disk.is_writable()
    }

    /// Uses another way to the same stick from now on.
    pub(crate) fn with_line<M>(self, line: M) -> Home<M> {
        Home {
            disk: self.disk.with_line(line),
            wanted: self.wanted,
            borders: self.borders,
            checked: self.checked,
            ledger: self.ledger,
            cache: self.cache,
        }
    }
}
