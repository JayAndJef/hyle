//! The commands that Hyle gives to a stick, and what it does when one fails.
//!
//! The tables under "Commands for the stick" in `docs/spec/stick.md` are carried out here.

use crate::borders::Borders;
use crate::command::{Command, Span};
use crate::line::{Line, Lost, Order};
use crate::transport::{Broken, Data, Status, Transport};
use crate::trouble::Trouble;

use protocol::usb_devices::Ending;

/// How long a stick may take to get ready, in thousandths of a second.
const READY_LIMIT: u64 = 5_000;

/// How long to wait before it is asked again.
const READY_STEP: u32 = 100;

/// How often a command is tried if nobody knows how it has ended.
const ATTEMPTS: u32 = 2;

/// How often in a row a stick may refuse the command for its cache in a way that needs a reset.
const MOST_REFUSALS: u32 = 2;

/// How often a stick may say about one command that somebody has reset it. A real one says so
/// once.
const MOST_RESETS: u32 = 8;

/// Why a command has not worked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failed {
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

/// Why the device has refused a command, from its answer to REQUEST SENSE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sense {
    /// It has been reset. The command can be repeated.
    Reset,
    /// It needs more time.
    GettingReady,
    /// Every other reason.
    Failed(Failed),
}

impl Sense {
    /// Reads the answer. The numbers are in section 4.5 of SPC-4.
    fn read(answer: &[u8]) -> Self {
        let other = Self::Failed(Failed::Command);
        // Only this form has been asked for.
        let Some(0x70 | 0x71) = answer.first().map(|form| form & 0x7f) else {
            return other;
        };
        let key = answer.get(2).map_or(0, |byte| byte & 0x0f);
        let code = answer.get(12).copied().unwrap_or(0);
        match (key, code) {
            (6, 0x29) => Self::Reset,
            (6, 0x28) => Self::Failed(Failed::Changed),
            (2, 0x3a) => Self::Failed(Failed::NoCard),
            (2, 0x04) => Self::GettingReady,
            (7, _) | (_, 0x27) => Self::Failed(Failed::Protected),
            (5, _) => Self::Failed(Failed::Unknown),
            _ => other,
        }
    }
}

/// A stick to which commands can be given.
#[derive(Debug)]
pub(crate) struct Disk<L> {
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
    /// Whether it carries out SYNCHRONIZE CACHE.
    has_cache_command: bool,
    /// Whether it has carried that command out at least once.
    has_stored: bool,
    /// Until when the device may take to get ready at the start.
    ready_until: Option<u64>,
}

impl<L: Line> Disk<L> {
    /// Finds out what the device is, and waits until it is ready.
    pub(crate) fn begin(line: L) -> Result<Self, Failed> {
        let mut disk = Self {
            line,
            transport: Transport::default(),
            sector_size: 0,
            count: 0,
            is_writable: true,
            counts_wrong: false,
            has_cache_command: true,
            has_stored: false,
            ready_until: None,
        };
        disk.get_ready()?;
        Ok(disk)
    }

    /// Returns the way to the device.
    pub(crate) const fn line(&mut self) -> &mut L {
        &mut self.line
    }

    /// Returns how many bytes a sector has.
    pub(crate) const fn sector_size(&self) -> u32 {
        self.sector_size
    }

    /// Returns how many sectors the stick has.
    pub(crate) const fn count(&self) -> u64 {
        self.count
    }

    /// Returns whether the stick lets anybody write, as far as is known.
    pub(crate) const fn is_writable(&self) -> bool {
        self.is_writable
    }

    /// Does the work of [`begin`](Self::begin).
    fn get_ready(&mut self) -> Result<(), Failed> {
        let until = self.line.now().saturating_add(READY_LIMIT);
        self.ready_until = Some(until);

        let mut answer = [0; 36];
        let (moved, missing) = self.run_patiently(&Command::INQUIRY, &mut answer, until)?;
        self.counts_wrong = moved == answer.len() && missing > 0;
        // The upper three bits say whether there is such a unit at all.
        if moved == 0 || answer.first() != Some(&0) {
            return Err(Failed::Broken(Trouble::NoDisk));
        }
        while let Err(failed) = self.run(&Command::TEST_UNIT_READY, &mut Data::None) {
            if matches!(failed, Failed::Lost(_) | Failed::Broken(_)) {
                return Err(failed);
            }
            self.wait_until(until, failed)?;
        }

        let mut answer = [0; 8];
        let (moved, _) = self.run_patiently(&Command::READ_CAPACITY, &mut answer, until)?;
        let numbers = answer.split_first_chunk().zip(answer.last_chunk());
        let Some(((last, _), size)) = numbers.filter(|_| moved == answer.len()) else {
            return Err(Failed::Broken(Trouble::Refuses));
        };
        self.sector_size = u32::from_be_bytes(*size);
        if !matches!(self.sector_size, 512 | 1_024 | 2_048 | 4_096) {
            return Err(Failed::Broken(Trouble::SectorSize));
        }
        let last = u32::from_be_bytes(*last);
        // This number means that the real one needs more bits.
        if last == u32::MAX {
            return Err(Failed::Broken(Trouble::TooLarge));
        }
        self.count = u64::from(last).saturating_add(1);
        self.is_writable = !self.is_protected()?;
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
                Err(Failed::Broken(_)) => self.recover()?,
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
        until: u64,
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
    fn wait_until(&mut self, until: u64, failed: Failed) -> Result<(), Failed> {
        if self.line.now() >= until {
            return Err(Failed::Broken(match failed {
                Failed::NoCard => Trouble::NoCard,
                _ => Trouble::NotReady,
            }));
        }
        self.line.pause(READY_STEP).map_err(Failed::Lost)
    }

    /// Reads sectors. `bytes` has exactly their size.
    pub(crate) fn read(&mut self, span: Span, bytes: &mut [u8]) -> Result<(), Failed> {
        let command = Command::read(span, self.sector_size).ok_or(Failed::Command)?;
        let result = self.run(&command, &mut Data::In(bytes))?;
        self.check_complete(result, bytes.len())
    }

    /// Writes sectors of a file system. `bytes` has exactly their size.
    pub(crate) fn write(
        &mut self,
        borders: &Borders,
        span: Span,
        bytes: &[u8],
    ) -> Result<(), Failed> {
        if !self.is_writable {
            return Err(Failed::Protected);
        }
        let command = Command::write(borders, span).ok_or(Failed::Command)?;
        let result = self.run(&command, &mut Data::Out(bytes))?;
        self.check_complete(result, bytes.len())
    }

    /// Checks that everything has moved.
    fn check_complete(&self, (moved, missing): (usize, u32), size: usize) -> Result<(), Failed> {
        if moved == size && (missing == 0 || self.counts_wrong) {
            Ok(())
        } else {
            Err(Failed::Command)
        }
    }

    /// Tells the stick to store everything that it has only in its cache.
    pub(crate) fn store_cache(&mut self) -> Result<(), Failed> {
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
            refusals = refusals.saturating_add(u32::from(is_refusal(trouble)));
            let is_known = trouble != Trouble::NoAnswer && refusals < MOST_REFUSALS;
            if is_known && is_last {
                break;
            }
            self.recover()?;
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
                self.recover()?;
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
            let status = self
                .transport
                .carry_out(&mut self.line, command, data)
                .map_err(failed)?;
            if let Status::Passed { moved, missing } = status {
                return Ok((moved, missing));
            }
            match self.ask_for_reason()? {
                Sense::Reset if resets < MOST_RESETS => resets = resets.saturating_add(1),
                Sense::Reset => return Err(Failed::Command),
                Sense::GettingReady => {
                    let now = self.line.now();
                    if now >= *until.get_or_insert(now.saturating_add(READY_LIMIT)) {
                        return Err(Failed::NotReady);
                    }
                    self.line.pause(READY_STEP).map_err(Failed::Lost)?;
                }
                Sense::Failed(failed) => {
                    if failed == Failed::Protected {
                        self.is_writable = false;
                    }
                    return Err(failed);
                }
            }
        }
    }

    /// Asks why the last command has failed. If the answer gets lost, a reset is necessary, and
    /// after that the device does not know it any more. So then the last command counts as one of
    /// which nobody knows how it has ended.
    fn ask_for_reason(&mut self) -> Result<Sense, Failed> {
        let mut answer = [0; 18];
        let mut data = Data::In(&mut answer);
        let command = &Command::REQUEST_SENSE;
        let status = self.transport.carry_out(&mut self.line, command, &mut data);
        Ok(match status.map_err(failed)? {
            Status::Passed { moved, .. } => Sense::read(answer.get(..moved).unwrap_or_default()),
            Status::Failed => Sense::Failed(Failed::Command),
        })
    }

    /// Resets the device. It is the only way back when nobody knows what it waits for.
    fn recover(&mut self) -> Result<(), Failed> {
        let done = self.line.order(Order::Reset).map_err(Failed::Lost)?;
        if done.ending == Ending::Worked {
            Ok(())
        } else {
            Err(Failed::Broken(Trouble::NoReset))
        }
    }
}

/// Returns whether a device has refused a command in a way that needs a reset. An error on the line
/// says nothing about the command, and neither does a status that could be of another one.
const fn is_refusal(trouble: Trouble) -> bool {
    matches!(trouble, Trouble::Stalls | Trouble::LostStep)
}

/// Turns a failure of the transport into one of the command.
const fn failed(broken: Broken) -> Failed {
    match broken {
        Broken::Lost(lost) => Failed::Lost(lost),
        Broken::OutOfStep(trouble) => Failed::Broken(trouble),
    }
}
