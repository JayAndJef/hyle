//! An endpoint of a device, as the controller uses it: one job at a time, and what has to happen
//! after an error before the next one. All sections named here are of xHCI 1.2.
//!
//! **After an error or a late request, an endpoint needs several steps** (section 4.6.8), and each
//! of them is a command to the controller, or a request to a device:
//!
//! 1. The controller resets the endpoint after an error, or stops it if a request is late.
//! 2. Endpoint 0 of a slow device behind a fast hub: the hub forgets the request.
//! 3. The endpoint for reports: the device ends the halt.
//! 4. The controller goes on behind the job that has failed.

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

/// A job that the controller has.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Job {
    /// The addresses of its entries: the first one, that for the data, and the last one. Some can
    /// be the same.
    entries: [u64; 3],
    /// How many bytes may come.
    length: u16,
    /// How many of them have not come.
    left: u16,
    /// Until when it must be done. A report has no such time.
    pub(crate) timer: Option<Timer>,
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
    /// It stands still after an error, and the controller must reset it. The flag says that it
    /// was asked to stop it before.
    Reset(bool),
    /// The controller must stop it. The flag says that it was asked to reset it before.
    Stop(bool),
    /// The hub must forget the request.
    Forget,
    /// The device must end the halt.
    Resume,
    /// The controller must go on behind the job.
    Move,
}

/// An endpoint.
#[derive(Debug)]
pub(crate) struct Pipe {
    /// The ring with its jobs.
    pub(crate) ring: Ring,
    /// Its number for the controller (section 4.5.1).
    pub(crate) index: u8,
    /// What it does.
    pub(crate) flow: Flow,
}

impl Pipe {
    /// Makes one, whose ring starts at this place.
    pub(crate) fn new(ram: &Ram, frame: Frame, start: u16, index: u8) -> Self {
        Self {
            ring: Ring::new(ram, frame, start, ENTRIES),
            index,
            flow: Flow::Off,
        }
    }

    /// Returns whether it can take a job.
    pub(crate) const fn is_idle(&self) -> bool {
        matches!(self.flow, Flow::Idle)
    }

    /// Writes a request (section 4.11.2.2). The answer goes to `buffer`.
    pub(crate) fn ask(&mut self, ram: &Ram, request: Request, buffer: u64, timer: Timer) {
        let [low, high] = request.words();
        let length = request.length();
        let setup = |answer| [low, high, 8, SETUP | IS_INSIDE | answer];
        // The last entry goes the other way than the data, and without data to the computer.
        let entries = if length == 0 {
            let finish = [0, 0, 0, FINISH | TELL | TO_COMPUTER];
            let [first, last] = self.ring.push(ram, [setup(0), finish]);
            [first, last, last]
        } else {
            let data = entry(buffer, length.into(), DATA | TELL_IF_SHORT | TO_COMPUTER);
            let finish = [0, 0, 0, FINISH | TELL];
            self.ring.push(ram, [setup(DATA_COMES), data, finish])
        };
        self.flow = Flow::Busy(Job {
            entries,
            length,
            left: 0,
            timer: Some(timer),
        });
    }

    /// Writes an order for one report (section 4.11.2.1), which goes to `buffer`.
    pub(crate) fn wait_for_report(&mut self, ram: &Ram, buffer: u64, length: u16) {
        let report = entry(buffer, length.into(), NORMAL | TELL | TELL_IF_SHORT);
        let [entry] = self.ring.push(ram, [report]);
        self.flow = Flow::Busy(Job {
            entries: [entry; 3],
            length,
            left: 0,
            timer: None,
        });
    }

    /// Reads an event for this endpoint. If the job is over with it, returns how many bytes have
    /// come.
    pub(crate) fn finish(&mut self, event: Event) -> Option<Result<u16, Fault>> {
        let Flow::Busy(job) = &mut self.flow else {
            return None;
        };
        let [_, data, last] = job.entries;
        if !job.entries.contains(&event.pointer) {
            return None;
        }
        if (code::FIRST_STOPPED..=code::LAST_STOPPED).contains(&event.code) {
            // Nobody has stopped it, because it would not be busy then.
            return None;
        }
        let is_short = event.code == code::SHORT;
        if !is_short && let Err(fault) = check(event.code) {
            self.flow = Flow::Reset(false);
            return Some(Err(fault));
        }
        if event.pointer == data && job.length != 0 {
            // Section 6.4.2.1: how many bytes are missing.
            match u16::try_from(event.left) {
                Ok(left) if left <= job.length => job.left = left,
                _ => {
                    self.flow = Flow::Stop(false);
                    return Some(Err(Fault::Senseless));
                }
            }
        }
        if event.pointer != last {
            return None;
        }
        let length = job.length - job.left;
        self.flow = Flow::Idle;
        Some(Ok(length))
    }

    /// Gives up the job, if there is one.
    pub(crate) const fn give_up(&mut self) {
        if let Flow::Busy(_) = self.flow {
            self.flow = Flow::Stop(false);
        }
    }

    /// Goes on after the controller has reset or stopped the endpoint, or refused that. Returns
    /// `false` if the endpoint cannot be used any more.
    pub(crate) fn has_stopped(&mut self, result: Result<(), Fault>, next: Flow) -> bool {
        self.flow = match (self.flow, result) {
            (_, Ok(())) => next,
            // It has made an error before it could be stopped, or the error does not halt it. So
            // the other command is the right one. If neither is, it stands still already
            // (section 4.8.3).
            (Flow::Stop(false), Err(Fault::Code(code::WRONG_STATE))) => Flow::Reset(true),
            (Flow::Reset(false), Err(Fault::Code(code::WRONG_STATE))) => Flow::Stop(true),
            (_, Err(Fault::Code(code::WRONG_STATE))) => next,
            _ => return false,
        };
        true
    }
}
