//! The life of the server: looking at sticks, choosing one, and serving its blocks.
//!
//! Everything here is written as if there were nobody else. It waits for the device, and meanwhile
//! the [`Pump`] answers the clients.
//!
//! The three parts follow each other, and nothing leads back. [`Home`] is the only thing that can
//! read or write blocks, and [`serve`](Worker::serve) uses it up. So a stick that is gone stays
//! gone.

use alloc::vec::Vec;
use core::fmt;

use block_server::Kind;
use partitions::Reason;
use protocol::Failure as Refusal;
use protocol::disk::BLOCK_SIZE;
use runtime::calls::ServerCalls;
use runtime::root::RootCalls;
use stick_common::number::Thousands;
use stick_common::{
    Demands, Desk, Device, Disk, Failed, Key, Leave, Lost, Pump, READY_LIMIT, Time, Trouble,
    Unlimited,
};

use crate::borders::NotFound;
use crate::cache::knows_cache;
use crate::front::{Front, Job};
use crate::home::{Failure, Found, Home};
use crate::search::{NoStick, Verdict};

/// How long the search takes at most, in thousandths of a second.
const SEARCH_LIMIT: u64 = 20_000;

/// How long the look at one stick takes at most.
const LOOK_LIMIT: u64 = 5_000;

/// How long a reader may say that it has no card.
const CARD_LIMIT: u64 = 2_000;

/// How long it takes at most to find out whether the chosen stick knows the command for its cache.
/// This comes after the search.
const CACHE_LIMIT: u64 = 10_000;

/// How the program ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// It uses no stick.
    NoStick,
    /// It cannot start.
    CannotStart,
    /// It cannot receive anything any more, for this reason.
    Stopped(abi::Error),
}

impl End {
    /// Returns the code with which the program ends. `docs/spec/stick-disk.md` lists them.
    #[must_use]
    pub const fn code(self) -> u64 {
        match self {
            Self::NoStick => 2,
            Self::CannotStart | Self::Stopped(_) => 3,
        }
    }
}

/// Looks for the stick with `/home`, and serves its blocks. `offer` offers the service `disk`. This
/// calls it once, after it has chosen a stick.
///
/// Returns only if there is no such stick, or if the server cannot go on. If the stick is gone, it
/// goes on, and tells everybody that.
pub fn work<C, K, T, W>(
    pump: &mut Pump<Front<C>, K, T, W, 2>,
    offer: impl FnOnce() -> Result<(), Refusal>,
) -> End
where
    C: RootCalls,
    K: ServerCalls,
    T: Time,
    W: FnMut(fmt::Arguments<'_>),
{
    let mut worker = Worker { pump };
    let chosen = match worker.find() {
        Ok(chosen) => chosen,
        Err(end) => return end,
    };
    if let Err(failure) = offer() {
        let pump = worker.pump;
        pump.write_line(format_args!(
            "ERROR stick-disk: it cannot offer its service: {failure:?}"
        ));
        return End::CannotStart;
    }
    let (Ok(error) | Err(error)) = worker.serve(chosen).map(|()| worker.refuse());
    End::Stopped(error)
}

/// The stick for `/home`, before anybody uses it.
struct Chosen {
    /// The stick with its partition.
    stick: Found<()>,
    /// Whether it knows SYNCHRONIZE CACHE.
    knows_cache: bool,
}

/// What to do next in the search.
enum Next {
    /// Look at this stick.
    Look(Key, Device),
    /// Everything is known that will ever be.
    Decide,
}

/// The server, as the work sees it.
struct Worker<'p, C, K, T, W> {
    /// Talks to the sticks and the clients.
    pump: &'p mut Pump<Front<C>, K, T, W, 2>,
}

impl<C, K, T, W> Worker<'_, C, K, T, W>
where
    C: RootCalls,
    K: ServerCalls,
    T: Time,
    W: FnMut(fmt::Arguments<'_>),
{
    // The search.

    /// Looks at all sticks, and chooses one.
    fn find(&mut self) -> Result<Chosen, End> {
        let end = self.pump.time().now().saturating_add(SEARCH_LIMIT);
        let mut fitting = Vec::new();
        while let Next::Look(key, device) = self.next(end)? {
            self.pump.begin_device();
            let now = self.pump.time().now();
            self.pump
                .set_limit(Some(now.saturating_add(LOOK_LIMIT).min(end)));
            let result = self.look();
            self.pump.set_limit(None);
            let verdict = match result {
                Ok(stick) => {
                    fitting.push((key, stick));
                    Verdict::Fits
                }
                Err(NotFound::Failed(Failed::Lost(Lost::Stopped(error)))) => {
                    return Err(End::Stopped(error));
                }
                Err(not_found) => {
                    self.report_wrong(device, not_found);
                    verdict_of(not_found)
                }
            };
            self.pump.desk().judge(key, verdict);
        }

        let search = self.pump.desk().search();
        let choice = search.map_or_else(|| Err(NoStick::default()), |search| search.decide());
        let (key, device) = choice.map_err(|reasons| {
            self.report_none(&reasons);
            End::NoStick
        })?;
        let mut sticks = fitting.into_iter();
        // Both are there, because this stick fits, and nobody was asked since then.
        let stick = sticks.find_map(|(own, stick)| (own == key).then_some(stick));
        let stick = stick.ok_or(End::NoStick)?;
        let blocks = stick.blocks();
        let listeners = self.pump.desk().open(key, blocks, stick.is_writable());
        for listener in listeners.ok_or(End::NoStick)? {
            self.pump.signal(Some(listener));
        }
        let chosen = self.ask_for_cache(stick).map_err(|failure| {
            if let Failure::Stopped(error) = failure {
                return End::Stopped(error);
            }
            self.report_none(&NoStick {
                unknown: Vec::from([device]),
                ..NoStick::default()
            });
            End::NoStick
        })?;
        let size = Thousands(blocks.saturating_mul(BLOCK_SIZE) >> 20);
        let limit = if chosen.stick.is_writable() {
            ""
        } else {
            // The clients must hear of it too, if only the last command has shown it.
            self.pump.desk().protect();
            ", only for reading"
        };
        self.pump.write_line(format_args!(
            "stick-disk: /home is on the stick {device}, {size} MiB{limit}"
        ));
        if !chosen.knows_cache {
            self.pump.write_line(format_args!(
                "WARN stick-disk: the stick does not say when files are stored, so a power cut can damage them"
            ));
        }
        Ok(chosen)
    }

    /// Waits until there is something to do in the search, which ends at the time `end`.
    fn next(&mut self, end: u64) -> Result<Next, End> {
        if self.pump.time().now() >= end {
            return Ok(Next::Decide);
        }
        let next = self.pump.wait(Some(end), Unlimited::Wait, |front| {
            let search = front.search()?;
            if search.is_hopeless() || search.is_complete() {
                return Some(Next::Decide);
            }
            let (key, device) = front.drivers().use_next()?;
            Some(Next::Look(key, device))
        });
        match next {
            Ok(next) => Ok(next.unwrap_or(Next::Decide)),
            Err(Lost::Stopped(error)) => Err(End::Stopped(error)),
            // Without a device, nothing else can happen.
            Err(_) => Ok(Next::Decide),
        }
    }

    /// Looks at the stick in use. It only reads.
    fn look(&mut self) -> Result<Found<()>, NotFound> {
        let demands = Demands {
            ready_limit: READY_LIMIT,
            card_limit: CARD_LIMIT,
            takes_too_large: true,
            wants_true_counts: true,
        };
        let wanted = self.pump.desk().settings().wanted;
        let disk = Disk::begin(&mut *self.pump, demands).map_err(NotFound::Failed)?;
        let disk = disk.into_attempts();
        let is_too_large = disk.is_too_large();
        let stick = Found::find(disk, wanted)?;
        if is_too_large {
            return Err(NotFound::TooLarge);
        }
        Ok(stick.with_line(()))
    }

    /// Finds out whether the chosen stick knows the command for its cache.
    fn ask_for_cache(&mut self, stick: Found<()>) -> Result<Chosen, Failure> {
        self.pump.begin_device();
        let until = self.pump.time().now().saturating_add(CACHE_LIMIT);
        self.pump.set_limit(Some(until));
        let mut stick = stick.with_line(&mut *self.pump);
        let result = knows_cache(&mut stick, |pump, until| pump.set_order_limit(until));
        stick.line().set_limit(None);
        Ok(Chosen {
            stick: stick.with_line(()),
            knows_cache: result?,
        })
    }

    /// Writes to the log why a stick does not fit, if somebody could expect that it does.
    fn report_wrong(&mut self, device: Device, not_found: NotFound) {
        let start =
            format_args!("WARN stick-disk: Hyle does not use the stick {device} for /home:");
        match not_found {
            NotFound::TooLarge => {
                let trouble = Trouble::TooLarge;
                self.pump.write_line(format_args!("{start} {trouble}"));
            }
            NotFound::Rule {
                reason,
                is_meant: true,
            } => self.pump.write_line(format_args!("{start} {reason}")),
            NotFound::Rule { .. } | NotFound::Failed(_) => {}
        }
    }

    /// Writes to the log why there is no stick for `/home`.
    fn report_none(&mut self, reasons: &NoStick) {
        if *reasons == NoStick::default() {
            self.pump.write_line(format_args!(
                "stick-disk: no stick has a partition for /home"
            ));
        }
        if reasons.are_several {
            self.pump.write_line(format_args!(
                "WARN stick-disk: two sticks fit, so Hyle uses none of them for /home"
            ));
        }
        for device in &reasons.unknown {
            self.pump.write_line(format_args!(
                "WARN stick-disk: the stick {device} cannot be read, so Hyle uses none for /home"
            ));
        }
        if reasons.misses_driver {
            self.pump.write_line(format_args!(
                "WARN stick-disk: a driver for USB does not answer, so Hyle uses no stick for /home"
            ));
        }
    }

    // The blocks.

    /// Carries out one job after the other, until the stick is gone.
    fn serve(&mut self, chosen: Chosen) -> Result<(), abi::Error> {
        let stick = chosen.stick.with_line(&mut *self.pump);
        let mut home = Home::new(stick, chosen.knows_cache);
        let failure = loop {
            let mut job = match next_job(home.line()) {
                Ok(Some(job)) => job,
                Ok(None) => continue,
                Err(lost) => break Failure::from(Failed::Lost(lost)),
            };
            let result = match &mut job {
                Job::Blocks {
                    kind,
                    first,
                    count,
                    bytes,
                    ..
                } => match kind {
                    Kind::Read => home.read(*first, bytes, *count),
                    Kind::Write => home.write(*first, bytes, *count),
                },
                Job::Flush { .. } => home.flush(),
            };
            let is_writable = home.is_writable();
            let front = home.line().desk();
            front.end_job(job, result.is_ok());
            if !is_writable {
                front.protect();
            }
            match result {
                Ok(()) | Err(Failure::Request) => {}
                Err(failure) => break failure,
            }
        };

        let front = self.pump.desk();
        front.close();
        let listener = front.drivers().release(Leave::Forget);
        self.pump.signal(listener);
        if let Failure::Stopped(error) = failure {
            return Err(error);
        }
        self.pump.write_line(format_args!(
            "ERROR stick-disk: the stick with /home is gone. Its files come back after a restart"
        ));
        Ok(())
    }

    /// Answers everybody that there is no stick any more. Returns only if the server cannot receive
    /// anything.
    fn refuse(&mut self) -> abi::Error {
        loop {
            let never = |_: &mut Front<C>| None::<()>;
            if let Err(Lost::Stopped(error)) = self.pump.wait(None, Unlimited::Wait, never) {
                return error;
            }
        }
    }
}

/// Waits for the next job, or for the end of the stick.
fn next_job<C, K, T, W>(pump: &mut Pump<Front<C>, K, T, W, 2>) -> Result<Option<Job>, Lost>
where
    C: RootCalls,
    K: ServerCalls,
    T: Time,
    W: FnMut(fmt::Arguments<'_>),
{
    pump.check()?;
    let job = pump.wait(None, Unlimited::Wait, |front| {
        if front.drivers().has_device() {
            front.take_job().map(Ok)
        } else {
            Some(Err(Lost::Gone))
        }
    })?;
    match job {
        Some(Err(lost)) => pump.lose(lost),
        Some(Ok(job)) => Ok(Some(job)),
        None => Ok(None),
    }
}

/// Returns what a failed look says about a stick. **"Does not fit" is the exception,** because then
/// the decision can fall on another one.
const fn verdict_of(not_found: NotFound) -> Verdict {
    match not_found {
        NotFound::TooLarge
        | NotFound::Failed(Failed::Broken(
            Trouble::NoDisk | Trouble::SectorSize | Trouble::NoCard,
        )) => Verdict::DoesNotFit,
        NotFound::Rule { reason, .. } if !matches!(reason, Reason::Read(())) => Verdict::DoesNotFit,
        NotFound::Rule { .. } | NotFound::Failed(_) => Verdict::Unknown,
    }
}
