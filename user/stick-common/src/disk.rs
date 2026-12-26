//! The commands that Hyle gives to a stick, and what it does when one fails.
//!
//! The tables under "Commands for the stick" in `docs/spec/stick.md` are carried out here.

use crate::command::{Command, OwnSectors, Span};
use crate::line::{Line, Lost, Order};
use crate::transport::{Broken, Data, Status, Transport};
use crate::trouble::Trouble;

use protocol::usb_devices::Ending;

/// How long a stick may take to get ready, in thousandths of a second.
pub const READY_LIMIT: u64 = 5_000;

/// How long to wait before it is asked again.
pub const READY_STEP: u32 = 100;

/// How often a command is tried if nobody knows how it has ended.
const ATTEMPTS: u32 = 2;

/// How often in a row a stick may refuse the command for its cache in a way that needs a reset.
const MOST_REFUSALS: u32 = 2;

/// How often a stick may say about one command that somebody has reset it. A real one says so
/// once.
pub const MOST_RESETS: u32 = 8;

/// The number of sectors of a stick that does not say it.
const UNKNOWN: u64 = u64::MAX;

/// Why a command has not worked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    /// The device is not there any more.
    Lost(Lost),
    /// The device does not work, and must be given up.
    Broken(Trouble),
    /// Somebody has changed the card.
    Changed,
    /// There is no card.
    NoCard,
    /// It is protected against writing.
    Protected,
    /// It does not get ready.
    NotReady,
    /// The device does not know this command.
    Unknown,
    /// Only this command has failed, for example because a sector cannot be read.
    Command,
}

/// Why one attempt has not worked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotDone {
    /// Somebody has reset the device. The command can be repeated.
    Reset,
    /// Something else has happened to the device: the sense key 6 with any other code. The next
    /// attempt can work.
    Event,
    /// An earlier command has failed, and the device says so only now. It has not carried out this
    /// one, which can be repeated. What the earlier one has written is lost. The value is what the
    /// reason would mean for this command.
    Earlier(Failed),
    /// The device has reported a failure, but not said what it was: it does not know, nobody can
    /// read the answer, or the question itself has failed. The value is what that means for this
    /// command. After [`Failed::Broken`], the device must be reset, as below.
    Unexplained(Failed),
    /// It needs more time.
    GettingReady,
    /// Every other reason. After [`Failed::Broken`], the device must be reset before anything else.
    Failed(Failed),
}

/// What the device answers to REQUEST SENSE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sense {
    /// What that means.
    reason: NotDone,
    /// Whether something has happened to the device of which nobody has told Hyle: the sense key
    /// is 6, the reason is about an earlier command, or nobody can read it.
    ends_era: bool,
    /// Whether the reason is about an earlier command.
    is_late: bool,
}

impl Sense {
    /// Reads the answer. The numbers are in section 4.5 of SPC-4.
    fn read(answer: &[u8]) -> Self {
        let byte = |place: usize| answer.get(place).copied();
        // Hyle asks for the form of 0x70 and 0x71. The other one only matters if it says that
        // something is lost.
        let (key, code, is_earlier) = match byte(0).map(|form| form & 0x7f) {
            Some(0x70) => (byte(2), byte(12), false),
            Some(0x71) => (byte(2), byte(12), true),
            Some(0x73) => (byte(1), byte(2), true),
            _ => (None, None, false),
        };
        let Some(key) = key.map(|byte| byte & 0x0f) else {
            let failed = Failed::Command;
            return Self {
                reason: if is_earlier {
                    NotDone::Earlier(failed)
                } else {
                    NotDone::Unexplained(failed)
                },
                ends_era: true,
                is_late: is_earlier,
            };
        };
        let reason = match (key, code.unwrap_or(0)) {
            (6, 0x29) => NotDone::Reset,
            (6, 0x28) => NotDone::Failed(Failed::Changed),
            (2, 0x3a) => NotDone::Failed(Failed::NoCard),
            (2, 0x04) => NotDone::GettingReady,
            (7, _) | (_, 0x27) => NotDone::Failed(Failed::Protected),
            (5, _) => NotDone::Failed(Failed::Unknown),
            (6, _) => NotDone::Event,
            // Neither the key nor the code says anything.
            (0, 0) if !is_earlier => NotDone::Unexplained(Failed::Command),
            _ => NotDone::Failed(Failed::Command),
        };
        let reason = match reason {
            // Another card, or none, matters more than the command that has failed.
            NotDone::Failed(failed)
                if is_earlier && !matches!(failed, Failed::Changed | Failed::NoCard) =>
            {
                NotDone::Earlier(failed)
            }
            NotDone::Event if is_earlier => NotDone::Earlier(Failed::Command),
            reason => reason,
        };
        Self {
            reason,
            ends_era: key == 6 || is_earlier,
            is_late: is_earlier,
        }
    }
}

/// A time in which nothing has happened to the stick behind the back of Hyle. It ends with each
/// reset, with each sense key 6, and when the stick says that an earlier command has failed.
///
/// After the end of an era, the card can be another one, and what was only in the cache can be
/// lost. So whoever knows something about a stick notes the era too, and compares it later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Era(u64);

/// A stick that gets each command once. Whoever uses it decides what happens after a failure.
#[derive(Debug)]
pub struct Attempts<L> {
    /// The way to it.
    line: L,
    /// Counts the commands.
    transport: Transport,
    /// How many bytes a sector has.
    sector_size: u32,
    /// How many sectors there are.
    count: u64,
    /// Whether it lets anybody write.
    is_writable: bool,
    /// Whether it says about complete answers that something is missing. Then this number means
    /// nothing.
    counts_wrong: bool,
    /// Whether the last reason for a failure came with a wrong number of missing bytes.
    is_doubtful: bool,
    /// How often it has said that an earlier command has failed.
    late_errors: u64,
    /// The present one.
    era: Era,
}

impl<L: Line> Attempts<L> {
    /// Returns the way to the device.
    pub const fn line(&mut self) -> &mut L {
        &mut self.line
    }

    /// Returns how many bytes a sector has.
    pub const fn sector_size(&self) -> u32 {
        self.sector_size
    }

    /// Returns how many sectors the stick has, or 2^64 - 1 if nobody knows, because
    /// [it is too large](Self::is_too_large).
    pub const fn count(&self) -> u64 {
        self.count
    }

    /// Returns whether the stick has more sectors than READ CAPACITY (10) can tell.
    pub const fn is_too_large(&self) -> bool {
        self.count == UNKNOWN
    }

    /// Returns the present era.
    pub const fn era(&self) -> Era {
        self.era
    }

    /// Returns how often the stick has said that an earlier command has failed. After each of
    /// these, nobody knows what it has lost.
    pub const fn late_errors(&self) -> u64 {
        self.late_errors
    }

    /// Reads sectors. `bytes` has exactly their size.
    ///
    /// # Errors
    /// Every reason in [`NotDone`].
    pub fn read(&mut self, span: Span, bytes: &mut [u8]) -> Result<(), NotDone> {
        let size = bytes.len();
        let command = self.reading(span).map_err(NotDone::Failed)?;
        let moved = self.once(&command, &mut Data::In(bytes))?;
        self.check_complete(moved, size).map_err(NotDone::Failed)
    }

    /// Writes sectors. `bytes` has exactly their size.
    ///
    /// # Errors
    /// Every reason in [`NotDone`]. [`Failed::Command`] also if a sector is not among `own`. Then
    /// the stick hears nothing of it.
    pub fn write(
        &mut self,
        own: &impl OwnSectors,
        span: Span,
        bytes: &[u8],
    ) -> Result<(), NotDone> {
        let command = self.writing(own, span).map_err(NotDone::Failed)?;
        let moved = self.once(&command, &mut Data::Out(bytes))?;
        let complete = self.check_complete(moved, bytes.len());
        complete.map_err(NotDone::Failed)
    }

    /// Tells the stick to store everything that it has only in its cache.
    ///
    /// # Errors
    /// Every reason in [`NotDone`].
    pub fn store_cache(&mut self) -> Result<(), NotDone> {
        self.once(&Command::SYNCHRONIZE_CACHE, &mut Data::None)
            .map(drop)
    }

    /// Resets the device, which ends the era. It is the only way back when nobody knows what it
    /// waits for.
    ///
    /// # Errors
    /// [`Failed::Lost`], and [`Trouble::NoReset`].
    pub fn recover(&mut self) -> Result<(), Failed> {
        self.end_era();
        let done = self.line.order(Order::Reset).map_err(Failed::Lost)?;
        if done.ending == Ending::Worked {
            Ok(())
        } else {
            Err(Failed::Broken(Trouble::NoReset))
        }
    }

    /// Begins the next era.
    const fn end_era(&mut self) {
        self.era.0 = self.era.0.saturating_add(1);
    }

    /// Builds the command for [`read`](Self::read).
    fn reading(&self, span: Span) -> Result<Command, Failed> {
        Command::read(span, self.sector_size).ok_or(Failed::Command)
    }

    /// Builds the command for [`write`](Self::write).
    fn writing(&self, own: &impl OwnSectors, span: Span) -> Result<Command, Failed> {
        if !self.is_writable {
            return Err(Failed::Protected);
        }
        Command::write(own, span).ok_or(Failed::Command)
    }

    /// Checks that everything has moved.
    fn check_complete(&self, (moved, missing): (usize, u32), size: usize) -> Result<(), Failed> {
        if moved == size && (missing == 0 || self.counts_wrong) {
            Ok(())
        } else {
            Err(Failed::Command)
        }
    }

    /// Gives a command, and asks for the reason if it fails. Returns how many bytes have moved, and
    /// how many are missing.
    fn once(&mut self, command: &Command, data: &mut Data<'_>) -> Result<(usize, u32), NotDone> {
        let status = self.transport.carry_out(&mut self.line, command, data);
        if let Status::Passed { moved, missing } = status.map_err(failed)? {
            return Ok((moved, missing));
        }
        let reason = self.ask_for_reason()?;
        if let NotDone::Failed(Failed::Protected) | NotDone::Earlier(Failed::Protected) = reason {
            self.is_writable = false;
        }
        Err(reason)
    }

    /// Returns whether the status contradicts the number of bytes that have moved.
    fn contradicts(&self, (moved, missing): (usize, u32), size: usize) -> bool {
        let missing = usize::try_from(missing).unwrap_or(usize::MAX);
        !self.counts_wrong && moved.checked_add(missing) != Some(size)
    }

    /// Asks why the last command has failed. If the answer gets lost, a reset is necessary, and
    /// after that the device does not know it any more. So then nobody ever learns the reason.
    fn ask_for_reason(&mut self) -> Result<NotDone, NotDone> {
        let mut answer = [0; 18];
        let mut data = Data::In(&mut answer);
        let command = &Command::REQUEST_SENSE;
        let status = self.transport.carry_out(&mut self.line, command, &mut data);
        let status = status.map_err(|broken| match failed(broken) {
            NotDone::Failed(failed @ Failed::Broken(_)) => NotDone::Unexplained(failed),
            lost => lost,
        })?;
        let (moved, missing) = match status {
            Status::Passed { moved, missing } => (moved, missing),
            Status::Failed => (0, 0),
        };
        self.is_doubtful = self.contradicts((moved, missing), answer.len());
        let sense = Sense::read(answer.get(..moved).unwrap_or_default());
        if sense.ends_era {
            self.end_era();
        }
        if sense.is_late {
            self.late_errors = self.late_errors.saturating_add(1);
        }
        Ok(sense.reason)
    }
}

impl<L> Attempts<L> {
    /// Returns whether the stick lets anybody write, as far as is known.
    pub const fn is_writable(&self) -> bool {
        self.is_writable
    }

    /// Uses another way to the same stick from now on.
    pub fn with_line<M>(self, line: M) -> Attempts<M> {
        Attempts {
            line,
            transport: self.transport,
            sector_size: self.sector_size,
            count: self.count,
            is_writable: self.is_writable,
            counts_wrong: self.counts_wrong,
            is_doubtful: self.is_doubtful,
            late_errors: self.late_errors,
            era: self.era,
        }
    }
}

/// What a server demands of a stick when it gets that ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Demands {
    /// How long the stick may take, in thousandths of a second.
    pub ready_limit: u64,
    /// How long it may say that it has no card.
    pub card_limit: u64,
    /// Whether it may have more sectors than READ CAPACITY (10) can tell.
    pub takes_too_large: bool,
    /// Whether an answer does not count if its status contradicts the number of its bytes. A stick
    /// that also counts wrong for a complete answer to INQUIRY always does so, and is no worse for
    /// it.
    pub wants_true_counts: bool,
}

/// When these times are over.
#[derive(Clone, Copy, Debug)]
struct Until {
    /// For getting ready.
    ready: u64,
    /// For a card.
    card: u64,
    /// The same as in [`Demands`].
    wants_true_counts: bool,
}

/// A stick that gets a command again if that makes sense.
#[derive(Debug)]
pub struct Disk<L> {
    /// The stick.
    attempts: Attempts<L>,
    /// Whether it carries out SYNCHRONIZE CACHE.
    has_cache_command: bool,
    /// Whether it has carried that command out at least once.
    has_stored: bool,
    /// Until when the device may take to get ready at the start.
    ready_until: Option<u64>,
}

impl<L: Line> Disk<L> {
    /// Finds out what the device is, and waits until it is ready.
    ///
    /// # Errors
    /// Why it cannot be used.
    pub fn begin(line: L, demands: Demands) -> Result<Self, Failed> {
        let mut disk = Self {
            attempts: Attempts {
                line,
                transport: Transport::default(),
                sector_size: 0,
                count: 0,
                is_writable: true,
                counts_wrong: false,
                is_doubtful: false,
                late_errors: 0,
                era: Era(0),
            },
            has_cache_command: true,
            has_stored: false,
            ready_until: None,
        };
        disk.get_ready(demands)?;
        Ok(disk)
    }

    /// Returns the stick for somebody who wants to decide about each command after a failure.
    pub fn into_attempts(self) -> Attempts<L> {
        self.attempts
    }

    /// Returns the way to the device.
    pub const fn line(&mut self) -> &mut L {
        self.attempts.line()
    }

    /// Returns how many bytes a sector has.
    pub const fn sector_size(&self) -> u32 {
        self.attempts.sector_size()
    }

    /// Returns how many sectors the stick has, as [`Attempts::count`] does.
    pub const fn count(&self) -> u64 {
        self.attempts.count()
    }

    /// Returns whether the stick lets anybody write, as far as is known.
    pub const fn is_writable(&self) -> bool {
        self.attempts.is_writable()
    }

    /// Does the work of [`begin`](Self::begin).
    fn get_ready(&mut self, demands: Demands) -> Result<(), Failed> {
        let now = self.line().now();
        let until = Until {
            ready: now.saturating_add(demands.ready_limit),
            card: now.saturating_add(demands.card_limit),
            wants_true_counts: demands.wants_true_counts,
        };
        self.ready_until = Some(until.ready);

        let mut answer = [0; 36];
        let (moved, missing) = self.run_patiently(&Command::INQUIRY, &mut answer, until)?;
        self.attempts.counts_wrong = moved == answer.len() && missing > 0;
        let is_doubtful =
            demands.wants_true_counts && self.attempts.contradicts((moved, missing), answer.len());
        if moved == 0 || is_doubtful {
            return Err(Failed::Broken(Trouble::NoKind));
        }
        // The upper three bits say whether there is such a unit at all.
        if answer.first() != Some(&0) {
            return Err(Failed::Broken(Trouble::NoDisk));
        }
        while let Err(failed) = self.run(&Command::TEST_UNIT_READY, &mut Data::None) {
            if matches!(failed, Failed::Lost(_) | Failed::Broken(_)) {
                return Err(failed);
            }
            self.wait_until(until, failed)?;
        }

        let mut answer = [0; 8];
        let (moved, missing) = self.run_patiently(&Command::READ_CAPACITY, &mut answer, until)?;
        let is_complete = moved == answer.len()
            && !(demands.wants_true_counts
                && self.attempts.contradicts((moved, missing), answer.len()));
        let numbers = answer.split_first_chunk().zip(answer.last_chunk());
        let Some(((last, _), size)) = numbers.filter(|_| is_complete) else {
            return Err(Failed::Broken(Trouble::Refuses));
        };
        let sector_size = u32::from_be_bytes(*size);
        self.attempts.sector_size = sector_size;
        if !matches!(sector_size, 512 | 1_024 | 2_048 | 4_096) {
            return Err(Failed::Broken(Trouble::SectorSize));
        }
        // The highest number means that the real one needs more bits.
        self.attempts.count = match u32::from_be_bytes(*last) {
            u32::MAX if demands.takes_too_large => UNKNOWN,
            u32::MAX => return Err(Failed::Broken(Trouble::TooLarge)),
            last => u64::from(last).saturating_add(1),
        };
        self.attempts.is_writable = !self.is_protected()?;
        self.ready_until = None;
        Ok(())
    }

    /// Asks for the settings, and returns whether they forbid writing. A device that does not
    /// answer this question allows it.
    fn is_protected(&mut self) -> Result<bool, Failed> {
        for _ in 0..ATTEMPTS {
            let mut settings = [0; 192];
            match self.attempt(&Command::MODE_SENSE, &mut Data::In(&mut settings)) {
                // Bit 7 of the third byte.
                Ok((moved, _)) => {
                    let byte = settings.get(..moved).and_then(|bytes| bytes.get(2));
                    return Ok(byte.is_some_and(|byte| byte & 0x80 != 0));
                }
                Err(Failed::Broken(_)) => self.attempts.recover()?,
                Err(failed @ (Failed::Lost(_) | Failed::Changed | Failed::NoCard)) => {
                    return Err(failed);
                }
                Err(_) => return Ok(false),
            }
        }
        Ok(false)
    }

    /// Gives a command at the start. A card that has changed is no failure then, because nobody
    /// has used the old one.
    fn run_patiently(
        &mut self,
        command: &Command,
        answer: &mut [u8],
        until: Until,
    ) -> Result<(usize, u32), Failed> {
        loop {
            match self.run(command, &mut Data::In(answer)) {
                Err(failed @ (Failed::Changed | Failed::NoCard)) => {
                    self.wait_until(until, failed)?;
                }
                Err(Failed::Command | Failed::Unknown | Failed::Protected) => {
                    return Err(Failed::Broken(Trouble::Refuses));
                }
                result => return result,
            }
        }
    }

    /// Waits a moment, unless the time for getting ready is over.
    fn wait_until(&mut self, until: Until, failed: Failed) -> Result<(), Failed> {
        let now = self.line().now();
        let is_doubtful = until.wants_true_counts && self.attempts.is_doubtful;
        let has_card = failed != Failed::NoCard || is_doubtful;
        if now >= until.ready || (!has_card && now >= until.card) {
            return Err(Failed::Broken(if has_card {
                Trouble::NotReady
            } else {
                Trouble::NoCard
            }));
        }
        self.line().pause(READY_STEP).map_err(Failed::Lost)
    }

    /// Reads sectors. `bytes` has exactly their size.
    ///
    /// # Errors
    /// Every reason in [`Failed`].
    pub fn read(&mut self, span: Span, bytes: &mut [u8]) -> Result<(), Failed> {
        let size = bytes.len();
        let command = self.attempts.reading(span)?;
        let moved = self.run(&command, &mut Data::In(bytes))?;
        self.attempts.check_complete(moved, size)
    }

    /// Writes sectors. `bytes` has exactly their size.
    ///
    /// # Errors
    /// Every reason in [`Failed`]. [`Failed::Command`] also if a sector is not among `own`.
    pub fn write(&mut self, own: &impl OwnSectors, span: Span, bytes: &[u8]) -> Result<(), Failed> {
        let command = self.attempts.writing(own, span)?;
        let moved = self.run(&command, &mut Data::Out(bytes))?;
        self.attempts.check_complete(moved, bytes.len())
    }

    /// Tells the stick to store everything that it has only in its cache.
    ///
    /// # Errors
    /// Every reason in [`Failed`], apart from [`Failed::Unknown`] for a stick that has never carried
    /// this out.
    pub fn store_cache(&mut self) -> Result<(), Failed> {
        if !self.has_cache_command {
            return Ok(());
        }
        let command = Command::SYNCHRONIZE_CACHE;
        if self.has_stored {
            // It knows the command, so whatever it says now is about the cache.
            let result = self.run(&command, &mut Data::None);
            return result.map(drop);
        }
        let mut result = self.attempt(&command, &mut Data::None);
        let mut refusals = 0_u32;
        for is_last in [false, true] {
            let Err(Failed::Broken(trouble)) = result else {
                break;
            };
            refusals = refusals.saturating_add(u32::from(trouble.is_refusal()));
            let is_known = trouble != Trouble::NoAnswer && refusals < MOST_REFUSALS;
            if is_known && is_last {
                break;
            }
            self.attempts.recover()?;
            if !is_known {
                // Some sticks never answer, and others refuse it like something that is no command
                // at all. They count like those that say that they do not know it.
                result = Err(Failed::Unknown);
                break;
            }
            result = self.attempt(&command, &mut Data::None);
        }
        match result {
            Ok(_) => {
                self.has_stored = true;
                Ok(())
            }
            Err(Failed::Unknown) => {
                self.has_cache_command = false;
                Ok(())
            }
            Err(failed) => Err(failed),
        }
    }

    /// Carries out a command. If nobody knows how it has ended, this resets the device and tries
    /// once more. Returns how many bytes have moved, and how many are missing.
    fn run(&mut self, command: &Command, data: &mut Data<'_>) -> Result<(usize, u32), Failed> {
        match self.attempt(command, data) {
            Err(Failed::Broken(_)) => {
                self.attempts.recover()?;
                self.attempt(command, data)
            }
            result => result,
        }
    }

    /// Carries out a command, without a second attempt if both sides lose step. The device may
    /// say that it needs time, or that somebody has reset it.
    fn attempt(&mut self, command: &Command, data: &mut Data<'_>) -> Result<(usize, u32), Failed> {
        let mut resets = 0_u32;
        let mut until = self.ready_until;
        loop {
            match self.attempts.once(command, data) {
                Ok(moved) => return Ok(moved),
                Err(NotDone::Reset) if resets < MOST_RESETS => resets = resets.saturating_add(1),
                Err(NotDone::Reset) => return Err(Failed::Command),
                Err(NotDone::GettingReady) => {
                    let now = self.line().now();
                    if now >= *until.get_or_insert(now.saturating_add(READY_LIMIT)) {
                        return Err(Failed::NotReady);
                    }
                    self.line().pause(READY_STEP).map_err(Failed::Lost)?;
                }
                Err(NotDone::Event) => return Err(Failed::Command),
                Err(
                    NotDone::Failed(failed)
                    | NotDone::Earlier(failed)
                    | NotDone::Unexplained(failed),
                ) => return Err(failed),
            }
        }
    }
}

/// Turns a failure of the transport into one of the command.
const fn failed(broken: Broken) -> NotDone {
    NotDone::Failed(match broken {
        Broken::Lost(lost) => Failed::Lost(lost),
        Broken::OutOfStep(trouble) => Failed::Broken(trouble),
    })
}
