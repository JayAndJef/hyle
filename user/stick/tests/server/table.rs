//! Everything around the work, without clients: it takes the jobs from a list, one after the other.

use std::collections::VecDeque;
use std::fmt;

use protocol::Error;
use protocol::files::{Create, Entries, EntryKind, How};
use stick::{
    Device, Done, Finding, Host, Job, Line, Lost, ORDER_LIMIT, Order, Release, Work, work,
};

use super::paper::Stick;

/// What happens, one after the other.
pub enum Step {
    /// A job, with the bytes to write.
    Job(Job, Vec<u8>),
    /// Nobody wants anything for a while.
    Quiet,
    /// Somebody changes the stick.
    Do(Box<dyn FnOnce(&mut Stick)>),
}

/// How a job has ended, with the bytes that it has found.
pub type Ended = Result<(Finding, Vec<u8>), Error>;

/// Everything around the work.
pub struct Table {
    /// The devices that arrive, one after the other.
    pub sticks: VecDeque<Stick>,
    /// Those that have been used.
    pub used: Vec<Stick>,
    pub steps: VecDeque<Step>,
    pub results: Vec<Ended>,
    pub log: Vec<String>,
    /// Whether each stick that was opened could be written.
    pub opened: Vec<bool>,
    pub is_open: bool,
    pub released: Vec<Release>,
    /// The time in thousandths of a second.
    pub now: u64,
    /// The date, and the time zone.
    pub date: (Option<u64>, i16),
    /// Until when the job has to end.
    until: Option<u64>,
    /// How often the work has taken messages without a reason.
    pub messages: usize,
    /// Whether a job that has changed something must have stored it.
    pub checks_storing: bool,
    /// How many writes there were before the job.
    writes: usize,
    lost: Option<Lost>,
}

/// The device of all tests.
pub const DEVICE: Device = Device {
    maker: 0x0781,
    model: 0x5567,
};

/// The date of all tests: 2026-12-26 12:34:56 in UTC.
pub const DATE: u64 = 1_798_288_496;

/// The error for the end of a test.
const END: abi::Error = abi::Error::EmptySlot;

impl Table {
    pub fn new(stick: Stick) -> Self {
        Self {
            sticks: VecDeque::from([stick]),
            used: Vec::new(),
            steps: VecDeque::new(),
            results: Vec::new(),
            log: Vec::new(),
            opened: Vec::new(),
            is_open: false,
            released: Vec::new(),
            now: 1_000,
            date: (Some(DATE), 0),
            until: None,
            messages: 0,
            checks_storing: true,
            writes: 0,
            lost: None,
        }
    }

    /// Adds a job.
    pub fn job(&mut self, job: Job) -> &mut Self {
        self.steps.push_back(Step::Job(job, Vec::new()));
        self
    }

    /// Adds a write.
    pub fn write(&mut self, path: &str, position: Option<u64>, data: &[u8]) -> &mut Self {
        let path = path.into();
        let step = Step::Job(Job::Write { path, position }, data.to_vec());
        self.steps.push_back(step);
        self
    }

    /// Adds a pause of a second.
    pub fn quiet(&mut self) -> &mut Self {
        self.steps.push_back(Step::Quiet);
        self
    }

    /// Adds a change of the stick.
    pub fn change(&mut self, change: impl FnOnce(&mut Stick) + 'static) -> &mut Self {
        self.steps.push_back(Step::Do(Box::new(change)));
        self
    }

    /// Lets the work run until all steps and all sticks are used up. Returns the results since the
    /// last call.
    pub fn run(&mut self) -> Vec<Ended> {
        assert_eq!(work(&mut *self), END);
        std::mem::take(&mut self.results)
    }

    /// Does the same if there is one job.
    pub fn run_one(&mut self) -> Ended {
        let mut results = self.run();
        assert_eq!(results.len(), 1, "{:?}", self.log);
        results.remove(0)
    }

    /// Puts the last stick in again.
    pub fn again(&mut self) -> &mut Self {
        let stick = self.used.pop().unwrap().plugged_in_again();
        self.sticks.push_back(stick);
        self
    }

    fn stick(&mut self) -> &mut Stick {
        self.used.last_mut().unwrap()
    }

    fn check(&mut self) -> Result<(), Lost> {
        if self.until.is_some_and(|until| self.now >= until) {
            self.lost.get_or_insert(Lost::Late);
        }
        self.lost.map_or(Ok(()), Err)
    }
}

impl Line for Table {
    fn order(&mut self, order: Order<'_>) -> Result<Done, Lost> {
        self.check()?;
        self.now += 1;
        let Some(done) = self.stick().order(order) else {
            self.lost = Some(Lost::Gone);
            return Err(Lost::Gone);
        };
        if done.ending == protocol::usb_devices::Ending::TookTooLong {
            self.now += u64::from(ORDER_LIMIT);
        }
        self.check()?;
        Ok(done)
    }

    fn pause(&mut self, milliseconds: u32) -> Result<(), Lost> {
        self.check()?;
        self.now += u64::from(milliseconds);
        self.check()
    }

    fn take_messages(&mut self) -> Result<(), Lost> {
        self.messages += 1;
        self.pause(1)
    }

    fn now(&mut self) -> u64 {
        self.now
    }
}

impl Host for Table {
    fn next_device(&mut self) -> Result<Device, Lost> {
        assert!(!self.is_open, "there is a stick already");
        let stick = self.sticks.pop_front().ok_or(Lost::Stopped(END))?;
        self.used.push(stick);
        self.lost = None;
        self.until = Some(self.now + 90_000);
        Ok(DEVICE)
    }

    fn open_stick(&mut self, is_writable: bool) {
        assert!(!self.is_open);
        self.is_open = true;
        self.opened.push(is_writable);
    }

    fn protect_stick(&mut self) {
        assert!(self.is_open);
        *self.opened.last_mut().unwrap() = false;
    }

    fn close_stick(&mut self, release: Release) {
        self.is_open = false;
        self.released.push(release);
        self.until = Some(self.now + 90_000);
    }

    fn next_job(&mut self, milliseconds: Option<u32>) -> Result<Option<Work>, Lost> {
        self.until = None;
        self.check()?;
        loop {
            match self.steps.pop_front() {
                Some(Step::Job(job, data)) => {
                    self.until = Some(self.now + 90_000);
                    self.writes = self.stick().count(0x2a);
                    return Ok(Some(Work { job, data }));
                }
                Some(Step::Do(change)) => change(self.stick()),
                Some(Step::Quiet) if milliseconds.is_none() => {}
                step => {
                    // At the end, there is time for tidying up. Then somebody pulls the stick out.
                    if let Some(milliseconds) = milliseconds {
                        self.now += u64::from(milliseconds);
                        self.until = Some(self.now + 90_000);
                        return Ok(None);
                    }
                    assert!(step.is_none());
                    self.lost = Some(Lost::Gone);
                    return Err(Lost::Gone);
                }
            }
        }
    }

    fn finish_job(&mut self, result: Result<Finding, Error>, data: Vec<u8>) {
        let (checks, writes) = (self.checks_storing && result.is_ok(), self.writes);
        let stick = self.stick();
        if checks && !stick.ignores_cache && stick.count(0x2a) > writes {
            assert_eq!(stick.unstored, 0, "something is only in the cache");
        }
        self.results.push(result.map(|finding| (finding, data)));
    }

    fn date(&mut self) -> (Option<u64>, i16) {
        self.date
    }

    fn log(&mut self, line: fmt::Arguments<'_>) {
        self.log.push(line.to_string());
    }
}

/// Opens a file.
pub fn open(path: &str, how: How) -> Job {
    Job::Open {
        path: path.into(),
        how,
    }
}

/// Opens a file, and makes it if there is none.
pub fn make(path: &str) -> Job {
    open(path, MAKE)
}

/// Writing, and making if there is none.
pub const MAKE: How = writing(Create::IfMissing, false);

/// Writing.
pub const fn writing(create: Create, empty: bool) -> How {
    How::Write {
        also_read: false,
        append: false,
        create,
        empty,
    }
}

pub fn look_up(path: &str) -> Job {
    Job::LookUp { path: path.into() }
}

pub fn list(path: &str) -> Job {
    Job::List {
        path: path.into(),
        after: None,
    }
}

pub fn make_folder(path: &str) -> Job {
    Job::MakeFolder { path: path.into() }
}

pub fn remove(path: &str, kind: EntryKind) -> Job {
    Job::Remove {
        path: path.into(),
        kind,
    }
}

pub fn rename(path: &str, new: &str) -> Job {
    Job::Rename {
        path: path.into(),
        new: new.into(),
    }
}

pub fn read(path: &str, position: u64, bytes: usize) -> Job {
    Job::Read {
        path: path.into(),
        position,
        bytes,
    }
}

/// Returns the three values and the path of a job that has worked.
pub fn values(ended: &Ended) -> Result<([u64; 3], Option<&str>), Error> {
    let (finding, _) = ended.as_ref().map_err(|error| *error)?;
    let outcome = finding.outcome;
    let values = [outcome.first, outcome.second, outcome.third];
    Ok((values, finding.path.as_deref()))
}

/// Returns the names in a list. Folders have a `/` at the end.
pub fn listed(ended: &Ended) -> Vec<String> {
    let (_, data) = ended.as_ref().unwrap();
    let entries = Entries::new(data).map(|entry| {
        let entry = entry.unwrap();
        let end = match entry.kind {
            EntryKind::File => "",
            EntryKind::Folder => "/",
        };
        format!("{}{end}", entry.name)
    });
    entries.collect()
}
