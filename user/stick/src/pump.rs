//! The only place where the server waits and takes messages.
//!
//! The work with a stick is one long function, which calls the library, which reads and writes.
//! Whenever it waits for the device, it ends up in [`Pump::wait`]. This runs the loop of the server
//! until something has happened, and looks whether it was what the work waits for:
//!
//! ```text
//!  work ─► library ─► sectors ─► commands ─► Pump::wait ─► Loop::run ─► Front::request
//!                                            ▲        │
//!                                            └────────┘ until the order has ended
//! ```
//!
//! So a client gets its answer although the work is in the middle of a file. [`Front`] never calls
//! the work, so this cannot begin twice.

use alloc::collections::vec_deque::VecDeque;
use alloc::vec::Vec;
use core::fmt;

use abi::SlotName;
use protocol::usb_devices::Task;
use protocol::{Error, Message};
use runtime::calls::{Receiver, ServerCalls};
use runtime::kernel::Received;
use runtime::root::RootCalls;
use runtime::server::{Loop, Slots};

use crate::front::{Front, News, Note};
use crate::host::{Device, Host, Release, Work};
use crate::jobs::Finding;
use crate::line::{Done, Line, Lost, ORDER_LIMIT, Order};
use crate::number::wide;
use crate::watch::Time;

/// How long the driver may take after the time of an order is over, in thousandths of a second.
const DRIVER_LIMIT: u32 = 5_000;

/// How long a job of the file server may take. Finding the file system at the start, and marking
/// it as clean, have the same limit.
const JOB_LIMIT: u32 = 90_000;

/// For how long the server takes messages if the work does not wait for anything.
const MESSAGES_TIME: u32 = 1;

/// How many lines the server writes to the log within [`LOG_TIME`].
const MOST_LINES: usize = 20;

/// A minute.
const LOG_TIME: u64 = 60_000;

/// What to do without a clock if a wait should end after some time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unlimited {
    /// Wait all the same, and look at the time whenever a message comes. Something else ends the
    /// wait, if nothing hangs.
    Wait,
    /// Count the time as over.
    GoOn,
}

/// The server around the work: its clients, the kernel, the time, and the log.
pub struct Pump<C, K, T, W> {
    /// What the clients see.
    front: Front<C>,
    /// Receives their messages.
    server_loop: Loop<1>,
    /// The system calls below that.
    calls: K,
    /// The time.
    time: T,
    /// Writes a line to the log.
    write: W,
    /// When the last lines were written.
    lines: VecDeque<u64>,
    /// Why the device cannot be used any more.
    lost: Option<Lost>,
    /// Until when the work has to be done.
    until: Option<u64>,
}

impl<C, K, T, W> Pump<C, K, T, W>
where
    C: RootCalls,
    K: ServerCalls,
    T: Time,
    W: FnMut(fmt::Arguments<'_>),
{
    /// Receives nothing yet. `slots` are those for the messages of both kinds of clients.
    pub fn new(front: Front<C>, slots: Slots<1>, calls: K, time: T, write: W) -> Self {
        Self {
            front,
            server_loop: Loop::new(slots),
            calls,
            time,
            write,
            lines: VecDeque::new(),
            lost: None,
            until: None,
        }
    }

    /// Takes messages until `ready` returns something, or until the time `until`. In the second
    /// case it returns `None`.
    ///
    /// # Errors
    /// [`Lost::Stopped`].
    fn wait<R>(
        &mut self,
        until: Option<u64>,
        without_clock: Unlimited,
        mut ready: impl FnMut(&mut Front<C>) -> Option<R>,
    ) -> Result<Option<R>, Lost> {
        let news = self.front.news();
        loop {
            self.write_notes();
            news.clear();
            if let Some(result) = ready(&mut self.front) {
                return Ok(Some(result));
            }
            let mut has_alarm = true;
            if let Some(until) = until {
                let left = until.saturating_sub(self.time.now());
                if left == 0 {
                    return Ok(None);
                }
                let left = u32::try_from(left).unwrap_or(u32::MAX);
                has_alarm = self.time.wake_in(left);
                if !has_alarm && without_clock == Unlimited::GoOn {
                    return Ok(None);
                }
            }
            let mut calls = Stopping {
                calls: &mut self.calls,
                news: &news,
                has_alarm,
                has_received: false,
                has_stopped: false,
            };
            let error = self.server_loop.run(&mut self.front, &mut calls);
            let has_stopped = calls.has_stopped;
            let signals = self.front.take_signals();
            if signals != 0 {
                self.time.hear(signals);
            }
            if !has_stopped {
                // It was the kernel.
                self.lost = Some(Lost::Stopped(error));
                return Err(Lost::Stopped(error));
            }
        }
    }

    /// Returns why the work cannot go on.
    fn check(&mut self) -> Result<(), Lost> {
        if self.lost.is_none() {
            let now = self.time.now();
            if !self.front.has_device() {
                self.lost = Some(Lost::Gone);
            } else if self.until.is_some_and(|until| now >= until) {
                self.lost = Some(Lost::Late);
            }
        }
        self.lost.map_or(Ok(()), Err)
    }

    /// Notes that the device cannot be used any more.
    fn lose<R>(&mut self, lost: Lost) -> Result<R, Lost> {
        if lost == Lost::Silent {
            self.front.ignore_driver();
        }
        Err(*self.lost.insert(lost))
    }

    /// Lets the time for the next piece of work begin.
    fn begin_limit(&mut self) {
        self.until = Some(self.time.now().saturating_add(JOB_LIMIT.into()));
    }

    /// Waits for some time, and also for the end of the device.
    fn pass(&mut self, milliseconds: u32) -> Result<(), Lost> {
        self.check()?;
        let end = self.time.now().saturating_add(milliseconds.into());
        let end = self.until.map_or(end, |until| until.min(end));
        let gone = |front: &mut Front<C>| (!front.has_device()).then_some(());
        self.wait(Some(end), Unlimited::GoOn, gone)?;
        self.check()
    }

    /// Gives an order, and waits until the driver says how it has ended.
    fn carry_out(&mut self, task: Task, bytes: &[u8]) -> Result<Done, Lost> {
        self.check()?;
        // The driver can be busy with an order for a device that is not used any more.
        if let Some(until) = self.front.busy_until() {
            let is_free = |front: &mut Front<C>| front.busy_until().is_none().then_some(());
            let end = self.until.map_or(until, |own| own.min(until));
            let is_free = self.wait(Some(end), Unlimited::Wait, is_free)?;
            self.check()?;
            if is_free.is_none() {
                return self.lose(Lost::Silent);
            }
        }
        let limit = ORDER_LIMIT.saturating_add(DRIVER_LIMIT);
        let until = self.time.now().saturating_add(limit.into());
        let Some(listener) = self.front.give(task, bytes, until) else {
            // It has taken its Notification or its memory back.
            return self.lose(Lost::Silent);
        };
        self.signal(Some(listener));

        let end = self.until.map_or(until, |own| own.min(until));
        let ended = self.wait(Some(end), Unlimited::Wait, |front| {
            if front.has_device() {
                front.take_ended().map(Ok)
            } else {
                Some(Err(Lost::Gone))
            }
        })?;
        match ended {
            Some(Ok(ended)) => Ok(Done {
                ending: ended.ending,
                bytes: ended.bytes,
            }),
            Some(Err(lost)) => self.lose(lost),
            // The one that has ended first.
            None if end < until => self.lose(Lost::Late),
            None => self.lose(Lost::Silent),
        }
    }

    /// Signals a client. If that is not possible, its slot is empty from then on.
    fn signal(&mut self, listener: Option<SlotName>) {
        if let Some(slot) = listener
            && self.calls.signal(slot).is_err()
        {
            self.calls.delete(slot);
            self.front.lose_listener(slot);
        }
    }

    /// Writes to the log what the front has noted.
    fn write_notes(&mut self) {
        while let Some(note) = self.front.take_note() {
            match note {
                Note::Ignored(device) => self.write_line(format_args!(
                    "stick: ignored {device}, because there is one already"
                )),
            }
        }
    }

    /// Writes a line, unless there were too many within the last minute.
    fn write_line(&mut self, line: fmt::Arguments<'_>) {
        let now = self.time.now();
        let is_old = |time: &u64| now.saturating_sub(*time) >= LOG_TIME;
        while self.lines.pop_front_if(|time| is_old(time)).is_some() {}
        if self.lines.len() < MOST_LINES {
            self.lines.push_back(now);
            (self.write)(line);
        }
    }
}

impl<C, K, T, W> Line for Pump<C, K, T, W>
where
    C: RootCalls,
    K: ServerCalls,
    T: Time,
    W: FnMut(fmt::Arguments<'_>),
{
    fn order(&mut self, order: Order<'_>) -> Result<Done, Lost> {
        let (task, room) = match order {
            Order::Send(bytes) => {
                let task = Task::Send {
                    bytes: wide(bytes.len()),
                };
                return self.carry_out(task, bytes);
            }
            Order::Receive(room) => {
                let bytes = wide(room.len());
                (Task::Receive { bytes }, room)
            }
            Order::Reset => return self.carry_out(Task::Reset, &[]),
            Order::ClearSending => return self.carry_out(Task::ClearSending, &[]),
            Order::ClearReceiving => return self.carry_out(Task::ClearReceiving, &[]),
        };
        let done = self.carry_out(task, &[])?;
        let received = room.get_mut(..done.bytes).unwrap_or_default();
        match self.front.copy_received(received) {
            Ok(()) => Ok(done),
            Err(_) => self.lose(Lost::Silent),
        }
    }

    fn pause(&mut self, milliseconds: u32) -> Result<(), Lost> {
        self.pass(milliseconds)
    }

    fn take_messages(&mut self) -> Result<(), Lost> {
        // The kernel cannot say whether a message waits. So the alarm says when to go on.
        self.pass(MESSAGES_TIME)
    }

    fn now(&mut self) -> u64 {
        self.time.now()
    }
}

impl<C, K, T, W> Host for Pump<C, K, T, W>
where
    C: RootCalls,
    K: ServerCalls,
    T: Time,
    W: FnMut(fmt::Arguments<'_>),
{
    fn next_device(&mut self) -> Result<Device, Lost> {
        let device = self.wait(None, Unlimited::Wait, Front::use_next)?;
        self.lost = None;
        self.begin_limit();
        // Without a limit, `wait` always returns something.
        device.ok_or(Lost::Gone)
    }

    fn open_stick(&mut self, is_writable: bool) {
        for listener in self.front.open_stick(is_writable) {
            self.signal(Some(listener));
        }
        self.write_notes();
    }

    fn protect_stick(&mut self) {
        self.front.protect_stick();
    }

    fn close_stick(&mut self, release: Release) {
        let listener = self.front.close_stick();
        self.signal(listener);
        match release {
            Release::Keep => self.begin_limit(),
            Release::Forget => {
                let listener = self.front.release();
                self.signal(listener);
            }
        }
    }

    fn next_job(&mut self, milliseconds: Option<u32>) -> Result<Option<Work>, Lost> {
        self.until = None;
        self.check()?;
        let now = self.time.now();
        let end = milliseconds.map(|time| now.saturating_add(time.into()));
        let work = self.wait(end, Unlimited::GoOn, |front| {
            if front.has_device() {
                front.take_job().map(Ok)
            } else {
                Some(Err(Lost::Gone))
            }
        })?;
        match work {
            Some(Err(lost)) => self.lose(lost),
            Some(Ok(work)) => {
                self.begin_limit();
                Ok(Some(work))
            }
            None => {
                self.begin_limit();
                Ok(None)
            }
        }
    }

    fn finish_job(&mut self, result: Result<Finding, Error>, data: Vec<u8>) {
        let listener = self.front.finish_job(result, data);
        self.signal(listener);
    }

    fn date(&mut self) -> (Option<u64>, i16) {
        self.time.date()
    }

    fn log(&mut self, line: fmt::Arguments<'_>) {
        self.write_line(line);
    }
}

/// The system calls of the loop. They end it as soon as something has happened, and before it
/// waits again. The last answer has been sent then.
struct Stopping<'a, K> {
    /// The real ones.
    calls: &'a mut K,
    /// Says whether something has happened.
    news: &'a News,
    /// Whether an alarm comes when the time is over. Otherwise each message is a chance to look.
    has_alarm: bool,
    /// Whether a message or a signal has come.
    has_received: bool,
    /// Whether this has ended the loop, and not the kernel.
    has_stopped: bool,
}

impl<K> Stopping<'_, K> {
    /// Returns whether the loop ends now.
    fn stops(&mut self) -> bool {
        self.has_stopped = self.news.is_set() || (self.has_received && !self.has_alarm);
        self.has_received = true;
        self.has_stopped
    }
}

impl<K: ServerCalls> ServerCalls for Stopping<'_, K> {
    fn recv(&mut self, receiver: Receiver) -> Result<Received, abi::Error> {
        if self.stops() {
            return Err(abi::Error::Cancelled);
        }
        self.calls.recv(receiver)
    }

    fn reply_recv(&mut self, receiver: Receiver, answer: Message) -> Result<Received, abi::Error> {
        if !self.stops() {
            return self.calls.reply_recv(receiver, answer);
        }
        match self.calls.reply(receiver.reply, answer) {
            // Without a caller, nobody misses the answer.
            Ok(()) | Err(abi::Error::NoCaller) => Err(abi::Error::Cancelled),
            Err(error) => Err(error),
        }
    }

    fn reply(&mut self, reply: SlotName, answer: Message) -> Result<(), abi::Error> {
        self.calls.reply(reply, answer)
    }

    fn signal(&mut self, notification: SlotName) -> Result<(), abi::Error> {
        self.calls.signal(notification)
    }

    fn move_capability(&mut self, from: SlotName, to: SlotName) -> Result<(), abi::Error> {
        self.calls.move_capability(from, to)
    }

    fn delete(&mut self, slot: SlotName) {
        self.calls.delete(slot);
    }
}
