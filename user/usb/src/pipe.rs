//! An endpoint of a device, as the controller uses it: one job at a time, and what has to happen
//! after an error before the next one. All sections named here are of xHCI 1.2.
//!
//! **After an error or a late job, an endpoint needs several steps,** and each of them is a command
//! to the controller, or a request to a device. For endpoint 0 (section 4.6.8):
//!
//! 1. The controller resets the endpoint after an error, or stops it if a request is late.
//! 2. If the device is slow and behind a fast hub, the hub forgets the request.
//! 3. The controller goes on behind the job that has failed.
//!
//! Every other endpoint is cleared, as `docs/spec/usb-devices.md` says:
//!
//! 1. It must stand still in the controller. After an error it does. Otherwise the controller stops
//!    it. If the device is slow and behind a fast hub, the hub forgets a job of a stick.
//! 2. The device ends the halt, and counts its packets from 0 on.
//! 3. The controller does the same: it resets the endpoint after an error. An endpoint that it has
//!    only stopped, it drops and adds again.
//! 4. The controller goes on behind the job. If it has added the endpoint again, it knows that
//!    already.

use crate::ram::{Frame, Ram};
use crate::request::Request;
use crate::ring::{Event, Ring, entry};
use crate::timer::Timer;
use crate::trouble::Fault;

/// How many entries a ring has, without the last one.
const ENTRIES: u16 = 15;

/// The types of entries, in bits 10 to 15 (table 6-91).
const NORMAL: u32 = 1 << 10;
/// The first entry of a request.
const SETUP: u32 = 2 << 10;
/// The entry for its data.
const DATA: u32 = 3 << 10;
/// Its last entry.
const FINISH: u32 = 4 << 10;
/// ISP: there is an event if fewer bytes come than asked for (section 6.4.1).
const TELL_IF_SHORT: u32 = 1 << 2;
/// IOC: there is an event when this entry is done.
const TELL: u32 = 1 << 5;
/// IDT: the bytes are in the entry itself, and not in RAM.
const IS_INSIDE: u32 = 1 << 6;
/// TRT: data comes from the device (table 6-26).
const DATA_COMES: u32 = 3 << 16;
/// DIR: this entry goes from the device to the computer.
const TO_COMPUTER: u32 = 1 << 16;

/// The codes of events (table 6-90).
pub(crate) mod code {
    /// Everything went well.
    pub(crate) const SUCCESS: u8 = 1;
    /// The device has refused.
    pub(crate) const STALL: u8 = 6;
    /// Fewer bytes came than asked for.
    pub(crate) const SHORT: u8 = 13;
    /// The endpoint or the device is in another state than the command needs.
    pub(crate) const WRONG_STATE: u8 = 19;
    /// The slot is not in use.
    pub(crate) const NO_SLOT: u8 = 11;
    /// The driver has stopped the ring for commands.
    pub(crate) const RING_STOPPED: u8 = 24;
    /// The first of three that say that the driver has stopped an endpoint.
    pub(crate) const FIRST_STOPPED: u8 = 26;
    /// The last of them.
    pub(crate) const LAST_STOPPED: u8 = 28;
    /// The first of those that a maker can choose and that are no error.
    pub(crate) const FIRST_HARMLESS: u8 = 224;
}

/// Returns whether a job with this code went well.
pub(crate) fn check(code: u8) -> Result<(), Fault> {
    match code {
        code::SUCCESS | code::FIRST_HARMLESS.. => Ok(()),
        code::STALL => Err(Fault::Refused),
        code => Err(Fault::Code(code)),
    }
}

/// A part of a job: an entry, and how many bytes it moves.
#[derive(Clone, Copy, Debug, Default)]
struct Part {
    /// The address of the entry.
    entry: u64,
    /// The bytes. 0 if it moves none.
    bytes: u32,
}

/// How many parts a job can have.
const MOST_PARTS: usize = 3;

/// A job that the controller has.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Job {
    /// Its entries, in their order. Behind the last one, they are empty.
    parts: [Part; MOST_PARTS],
    /// The address of the last entry. With its event, the job is over.
    last: u64,
    /// How many bytes have moved, if there were fewer than there could be.
    moved: Option<u32>,
    /// Until when it must be done. A report has no such time.
    pub(crate) timer: Option<Timer>,
}

impl Job {
    /// Makes one from the addresses of its entries, and the bytes that each of them moves.
    fn new(entries: &[u64], bytes: &[u32], timer: Option<Timer>) -> Self {
        let mut parts = [Part::default(); MOST_PARTS];
        for (part, (entry, bytes)) in parts.iter_mut().zip(entries.iter().zip(bytes)) {
            (part.entry, part.bytes) = (*entry, *bytes);
        }
        Self {
            parts,
            last: entries.last().copied().unwrap_or_default(),
            moved: None,
            timer,
        }
    }

    /// Returns how many bytes the entries before this one move, and how many this one does. `None`
    /// if the job has no such entry.
    fn find(&self, entry: u64) -> Option<(u32, u32)> {
        let mut before = 0;
        for part in &self.parts {
            if part.entry == entry && entry != 0 {
                return Some((before, part.bytes));
            }
            before += part.bytes;
        }
        None
    }
}

/// What an endpoint does.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Flow {
    /// The controller does not know it yet.
    Off,
    /// It waits for a job.
    Idle,
    /// It has one.
    Busy(Job),
    /// The controller must stop it. The flag says that it was asked to reset it before.
    Stop(bool),
    /// It stands still. What comes next depends on the device, and on who wants to use it.
    Still,
    /// The hub must forget the job.
    Forget,
    /// The device must end the halt.
    Resume,
    /// The controller must reset it after an error. The flag says that it was asked to stop it
    /// before.
    Reset(bool),
    /// The controller must drop it and add it again.
    Renew,
    /// The controller must go on behind the job.
    Move,
}

/// Why an endpoint stands still, as far as the driver knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Halt {
    /// The controller has stopped it.
    Stopped,
    /// There was an error.
    Failed,
    /// The controller has refused to stop it. So it has made an error meanwhile, or stood still
    /// already.
    Unknown,
}

/// What has happened since an endpoint stands still.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Progress {
    /// The hub has nothing of the job any more.
    pub(crate) is_forgotten: bool,
    /// The device has ended the halt.
    pub(crate) is_resumed: bool,
    /// The controller has reset the endpoint.
    pub(crate) is_reset: bool,
}

/// An endpoint.
#[derive(Debug)]
pub(crate) struct Pipe {
    /// The ring with its jobs.
    pub(crate) ring: Ring,
    /// Its number for the controller (section 4.5.1). 0 if the device does not have it.
    pub(crate) index: u8,
    /// What it does.
    pub(crate) flow: Flow,
    /// Why it stands still, if it does.
    pub(crate) halt: Halt,
    /// What has happened since then.
    pub(crate) progress: Progress,
}

impl Pipe {
    /// Makes one, whose ring starts at this place.
    pub(crate) fn new(ram: &Ram, frame: Frame, start: u16, index: u8) -> Self {
        Self {
            ring: Ring::new(ram, frame, start, ENTRIES),
            index,
            flow: Flow::Off,
            halt: Halt::Stopped,
            progress: Progress::default(),
        }
    }

    /// Makes it empty, for a new device.
    pub(crate) fn begin_anew(&mut self, ram: &Ram) {
        self.ring.begin_anew(ram);
        self.flow = Flow::Off;
        self.progress = Progress::default();
    }

    /// Returns whether it can take a job.
    pub(crate) const fn is_idle(&self) -> bool {
        matches!(self.flow, Flow::Idle)
    }

    /// Writes a request (section 4.11.2.2). The answer goes to `buffer`.
    pub(crate) fn ask(&mut self, ram: &Ram, request: Request, buffer: u64, timer: Timer) {
        let [low, high] = request.words();
        let length = u32::from(request.length());
        let setup = |answer| [low, high, 8, SETUP | IS_INSIDE | answer];
        // The last entry goes the other way than the data, and without data to the computer.
        let job = if length == 0 {
            let finish = [0, 0, 0, FINISH | TELL | TO_COMPUTER];
            let entries = self.ring.push(ram, [setup(0), finish]);
            Job::new(&entries, &[0, 0], Some(timer))
        } else {
            let data = entry(buffer, length, DATA | TELL_IF_SHORT | TO_COMPUTER);
            let finish = [0, 0, 0, FINISH | TELL];
            let entries = self.ring.push(ram, [setup(DATA_COMES), data, finish]);
            Job::new(&entries, &[0, length, 0], Some(timer))
        };
        self.flow = Flow::Busy(job);
    }

    /// Writes an order for one report (section 4.11.2.1), which goes to `buffer`.
    pub(crate) fn wait_for_report(&mut self, ram: &Ram, buffer: u64, length: u16) {
        let length = u32::from(length);
        let report = entry(buffer, length, NORMAL | TELL | TELL_IF_SHORT);
        let entries = self.ring.push(ram, [report]);
        self.flow = Flow::Busy(Job::new(&entries, &[length], None));
    }

    /// Reads an event for this endpoint. If the job is over with it, returns how many bytes have
    /// come.
    pub(crate) fn finish(&mut self, event: Event) -> Option<Result<u32, Fault>> {
        let Flow::Busy(job) = &mut self.flow else {
            return None;
        };
        let (before, bytes) = job.find(event.pointer)?;
        if (code::FIRST_STOPPED..=code::LAST_STOPPED).contains(&event.code) {
            // Nobody has stopped it, because it would not be busy then.
            return None;
        }
        let is_short = event.code == code::SHORT;
        if !is_short && let Err(fault) = check(event.code) {
            self.stand_still(Halt::Failed);
            return Some(Err(fault));
        }
        // Section 6.4.2.1: how many bytes of this entry are missing. After a packet that was not
        // full, a later entry only repeats this.
        if bytes != 0 && job.moved.is_none() && event.left != 0 {
            let Some(moved) = bytes.checked_sub(event.left) else {
                self.flow = Flow::Stop(false);
                return Some(Err(Fault::Senseless));
            };
            job.moved = Some(before + moved);
        }
        if event.pointer != job.last {
            return None;
        }
        let moved = job.moved.unwrap_or(before + bytes);
        self.flow = Flow::Idle;
        Some(Ok(moved))
    }

    /// Gives up the job, if there is one.
    pub(crate) const fn give_up(&mut self) {
        if let Flow::Busy(_) = self.flow {
            self.flow = Flow::Stop(false);
        }
    }

    /// Notes that it stands still from now on.
    pub(crate) fn stand_still(&mut self, halt: Halt) {
        self.flow = Flow::Still;
        self.halt = halt;
        self.progress = Progress::default();
    }

    /// Goes on after the controller has reset or stopped the endpoint, or refused that. Returns
    /// `false` if the endpoint cannot be used any more.
    pub(crate) fn has_stopped(&mut self, result: Result<(), Fault>) -> bool {
        let wrong_state = Err(Fault::Code(code::WRONG_STATE));
        match self.flow {
            Flow::Reset(_) if result.is_ok() => {
                self.flow = Flow::Still;
                self.halt = Halt::Stopped;
                self.progress.is_reset = true;
            }
            // It has made an error before it could be stopped, or the error does not halt it. So
            // the other command is the right one. If neither is, it stands still already
            // (section 4.8.3).
            Flow::Stop(false) if result == wrong_state => self.stand_still(Halt::Unknown),
            Flow::Reset(false) if result == wrong_state => self.flow = Flow::Stop(true),
            // Here the steps before the reset stay done.
            Flow::Stop(true) | Flow::Reset(_) if result.is_ok() || result == wrong_state => {
                self.flow = Flow::Still;
                self.halt = Halt::Stopped;
            }
            Flow::Stop(_) if result.is_ok() => self.stand_still(Halt::Stopped),
            _ => return false,
        }
        true
    }

    /// Notes that the hub has nothing of the job any more.
    pub(crate) const fn has_forgotten(&mut self) {
        self.flow = Flow::Still;
        self.progress.is_forgotten = true;
    }

    /// Returns the command that resets the endpoint, if it can stand still because of an error.
    pub(crate) const fn reset(&self) -> Option<Flow> {
        match self.halt {
            Halt::Stopped => None,
            Halt::Failed => Some(Flow::Reset(false)),
            Halt::Unknown => Some(Flow::Reset(true)),
        }
    }
}
