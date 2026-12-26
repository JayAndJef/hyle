//! What the work needs from the server around it, carried out by the [`Pump`].

use alloc::vec::Vec;
use core::fmt;

use protocol::Error;
use runtime::calls::ServerCalls;
use runtime::root::RootCalls;
use stick_common::{Desk, Device, Leave, Lost, Pump, Time, Unlimited};

use crate::front::Front;
use crate::host::{Host, Release, Work};
use crate::jobs::Finding;

/// How long a job of the file server may take. Finding the file system at the start, and marking
/// it as clean, have the same limit.
const JOB_LIMIT: u32 = 90_000;

/// Lets the time for the next piece of work begin.
fn begin_limit<C, K, T, W>(pump: &mut Pump<Front<C>, K, T, W, 1>)
where
    C: RootCalls,
    K: ServerCalls,
    T: Time,
    W: FnMut(fmt::Arguments<'_>),
{
    let until = pump.time().now().saturating_add(JOB_LIMIT.into());
    pump.set_limit(Some(until));
}

impl<C, K, T, W> Host for Pump<Front<C>, K, T, W, 1>
where
    C: RootCalls,
    K: ServerCalls,
    T: Time,
    W: FnMut(fmt::Arguments<'_>),
{
    fn next_device(&mut self) -> Result<Device, Lost> {
        let next = |front: &mut Front<C>| front.drivers().use_next().map(|(_, device)| device);
        let device = self.wait(None, Unlimited::Wait, next)?;
        self.begin_device();
        begin_limit(self);
        // Without a limit, `wait` always returns something.
        device.ok_or(Lost::Gone)
    }

    fn open_stick(&mut self, is_writable: bool) {
        for listener in self.desk().open_stick(is_writable) {
            self.signal(Some(listener));
        }
        self.write_notes();
    }

    fn protect_stick(&mut self) {
        self.desk().protect_stick();
    }

    fn close_stick(&mut self, release: Release) {
        let listener = self.desk().close_stick();
        self.signal(listener);
        match release {
            Release::Keep => begin_limit(self),
            Release::Forget => {
                let listener = self.desk().drivers().release(Leave::Forget);
                self.signal(listener);
            }
        }
    }

    fn next_job(&mut self, milliseconds: Option<u32>) -> Result<Option<Work>, Lost> {
        self.set_limit(None);
        self.check()?;
        let now = self.time().now();
        let end = milliseconds.map(|time| now.saturating_add(time.into()));
        let work = self.wait(end, Unlimited::GoOn, |front| {
            if front.drivers().has_device() {
                front.take_job().map(Ok)
            } else {
                Some(Err(Lost::Gone))
            }
        })?;
        match work {
            Some(Err(lost)) => self.lose(lost),
            Some(Ok(work)) => {
                begin_limit(self);
                Ok(Some(work))
            }
            None => {
                begin_limit(self);
                Ok(None)
            }
        }
    }

    fn finish_job(&mut self, result: Result<Finding, Error>, data: Vec<u8>) {
        let listener = self.desk().finish_job(result, data);
        self.signal(listener);
    }

    fn date(&mut self) -> (Option<u64>, i16) {
        self.time().date()
    }

    fn log(&mut self, line: fmt::Arguments<'_>) {
        self.write_line(line);
    }
}
