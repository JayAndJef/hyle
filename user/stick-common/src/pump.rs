//! The only place where a server waits and takes messages.
//!
//! The work with a stick is one long function, which reads and writes. Whenever it waits for the
//! device, it ends up in [`Pump::wait`]. This runs the loop of the server until something has
//! happened, and looks whether it was what the work waits for:
//!
//! ```text
//!  work ─► … ─► commands ─► Pump::wait ─► Loop::run ─► Server::request
//!                           ▲        │
//!                           └────────┘ until the order has ended
//! ```
//!
//! So a client gets its answer although the work is in the middle of something. The [`Desk`]
//! never calls the work, so this cannot begin twice.

use alloc::collections::vec_deque::VecDeque;
use core::fmt;

use abi::SlotName;
use protocol::Message;
use protocol::usb_devices::Task;
use runtime::calls::{Receiver, ServerCalls};
use runtime::kernel::Received;
use runtime::root::RootCalls;
use runtime::server::{Loop, Server, Slots};

use crate::drivers::{Drivers, News};
use crate::line::{Done, Line, Lost, Order};
use crate::number::wide;
use crate::watch::Time;

/// How long the driver may take after the time of an order is over, in thousandths of a second.
const DRIVER_LIMIT: u32 = 5_000;

/// For how long the server takes messages if the work does not wait for anything.
const MESSAGES_TIME: u32 = 1;

/// How many lines the server writes to the log within [`LOG_TIME`].
const MOST_LINES: usize = 20;

/// A minute.
const LOG_TIME: u64 = 60_000;

/// What to do without a clock if a wait should end after some time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unlimited {
    /// Wait all the same, and look at the time whenever a message comes. Something else ends the
    /// wait, if nothing hangs.
    Wait,
    /// Count the time as over.
    GoOn,
}

/// What the clients of a server see, while the work goes on elsewhere. It answers every request at
/// once or keeps it, and calls [`News::set`] whenever the work could wait for what has happened.
pub trait Desk: Server {
    /// How it reaches the root program.
    type Calls: RootCalls;

    /// Something for the log.
    type Note: fmt::Display;

    /// Returns the half that the drivers see.
    fn drivers(&mut self) -> &mut Drivers<Self::Calls>;

    /// Returns the signals that have come since the last call.
    fn take_signals(&mut self) -> u64;

    /// Returns something for the log.
    fn take_note(&mut self) -> Option<Self::Note>;

    /// A Notification cannot be signalled any more. Its slot is empty.
    fn lose_listener(&mut self, slot: SlotName);

    /// Returns how long the next order may take, in thousandths of a second. `left` is how much
    /// time the work has, if that has a limit.
    fn order_time(&self, left: Option<u64>) -> u32;

    /// Hears what time it is, before the server waits and after each message.
    fn tick(&mut self, now: u64) {
        let _ = now;
    }

    /// Returns until when the work must be done because of what the clients want.
    fn deadline(&self) -> Option<u64> {
        None
    }

    /// Returns whether it wants to answer requests that it has kept. The server then calls
    /// [`Server::signal`] without any bits before it waits, because only there it can do that.
    fn wants_turn(&self) -> bool {
        false
    }
}

/// The server around the work: its clients, the kernel, the time, and the log.
pub struct Pump<D, K, T, W, const REPLIES: usize> {
    /// What the clients see.
    desk: D,
    /// Receives their messages.
    server_loop: Loop<REPLIES>,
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
    /// Until when orders may run.
    orders_until: Option<u64>,
}

impl<D, K, T, W, const REPLIES: usize> Pump<D, K, T, W, REPLIES>
where
    D: Desk,
    K: ServerCalls,
    T: Time,
    W: FnMut(fmt::Arguments<'_>),
{
    /// Receives nothing yet. `slots` are those for the messages of all clients.
    pub fn new(desk: D, slots: Slots<REPLIES>, calls: K, time: T, write: W) -> Self {
        Self {
            desk,
            server_loop: Loop::new(slots),
            calls,
            time,
            write,
            lines: VecDeque::new(),
            lost: None,
            until: None,
            orders_until: None,
        }
    }

    /// Returns what the clients see.
    pub const fn desk(&mut self) -> &mut D {
        &mut self.desk
    }

    /// Returns the time.
    pub const fn time(&mut self) -> &mut T {
        &mut self.time
    }

    /// Takes messages until `ready` returns something, or until the time `until`, or
    /// [the one of the clients](Desk::deadline). Then it returns `None`.
    ///
    /// # Errors
    /// [`Lost::Stopped`].
    pub fn wait<R>(
        &mut self,
        until: Option<u64>,
        without_clock: Unlimited,
        mut ready: impl FnMut(&mut D) -> Option<R>,
    ) -> Result<Option<R>, Lost> {
        let news = self.desk.drivers().news();
        loop {
            self.write_notes();
            news.clear();
            let now = self.time.now();
            self.desk.tick(now);
            if let Some(result) = ready(&mut self.desk) {
                return Ok(Some(result));
            }
            let mut has_alarm = true;
            if let Some(until) = earlier(until, self.desk.deadline()) {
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
                wants_turn: self.desk.wants_turn(),
                has_alarm,
                has_received: false,
                has_stopped: false,
            };
            let error = self.server_loop.run(&mut self.desk, &mut calls);
            let has_stopped = calls.has_stopped;
            let signals = self.desk.take_signals();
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

    /// Returns until when the work has to be done.
    fn limit(&self) -> Option<u64> {
        earlier(self.until, self.desk.deadline())
    }

    /// Checks that the work can go on.
    ///
    /// # Errors
    /// Why it cannot.
    pub fn check(&mut self) -> Result<(), Lost> {
        if self.lost.is_none() {
            let now = self.time.now();
            if !self.desk.drivers().has_device() {
                self.lost = Some(Lost::Gone);
            } else if self.limit().is_some_and(|until| now >= until) {
                self.lost = Some(Lost::Late);
            }
        }
        self.lost.map_or(Ok(()), Err)
    }

    /// Notes that the device cannot be used any more.
    ///
    /// # Errors
    /// `lost`, always.
    pub fn lose<R>(&mut self, lost: Lost) -> Result<R, Lost> {
        if lost == Lost::Silent {
            self.desk.drivers().ignore_driver();
        }
        Err(*self.lost.insert(lost))
    }

    /// Begins with another device.
    pub const fn begin_device(&mut self) {
        self.lost = None;
    }

    /// Says until when the next piece of work has to be done, if there is a limit.
    pub const fn set_limit(&mut self, until: Option<u64>) {
        self.until = until;
    }

    /// Says until when the next orders may run. An order that needs longer fails with a time limit,
    /// and the device stays. After [`set_limit`](Self::set_limit), it would be lost.
    pub const fn set_order_limit(&mut self, until: Option<u64>) {
        self.orders_until = until;
    }

    /// Waits for some time, and also for the end of the device.
    fn pass(&mut self, milliseconds: u32) -> Result<(), Lost> {
        self.check()?;
        let end = self.time.now().saturating_add(milliseconds.into());
        let gone = |desk: &mut D| (!desk.drivers().has_device()).then_some(());
        self.wait(earlier(Some(end), self.until), Unlimited::GoOn, gone)?;
        self.check()
    }

    /// Gives an order, and waits until the driver says how it has ended.
    fn carry_out(&mut self, task: Task, bytes: &[u8]) -> Result<Done, Lost> {
        self.check()?;
        // The driver can be busy with an order for a device that is not used any more.
        if let Some(until) = self.desk.drivers().busy_until() {
            let is_free = |desk: &mut D| desk.drivers().busy_until().is_none().then_some(());
            let end = earlier(Some(until), self.until);
            let is_free = self.wait(end, Unlimited::Wait, is_free)?;
            self.check()?;
            if is_free.is_none() {
                return self.lose(Lost::Silent);
            }
        }
        let now = self.time.now();
        let end = earlier(self.orders_until, self.limit());
        let left = end.map(|until| until.saturating_sub(now));
        let time = self.desk.order_time(left);
        let until = now.saturating_add(time.saturating_add(DRIVER_LIMIT).into());
        let Some(listener) = self.desk.drivers().give(task, bytes, time, until) else {
            // It has taken its Notification or its memory back.
            return self.lose(Lost::Silent);
        };
        self.signal(Some(listener));

        let end = earlier(Some(until), self.until);
        let ended = self.wait(end, Unlimited::Wait, |desk| {
            let drivers = desk.drivers();
            if drivers.has_device() {
                drivers.take_ended().map(Ok)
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
            None if self.limit().is_some_and(|own| own < until) => self.lose(Lost::Late),
            None => self.lose(Lost::Silent),
        }
    }

    /// Signals a client. If that is not possible, its slot is empty from then on.
    pub fn signal(&mut self, listener: Option<SlotName>) {
        if let Some(slot) = listener
            && self.calls.signal(slot).is_err()
        {
            self.calls.delete(slot);
            self.desk.lose_listener(slot);
        }
    }

    /// Writes to the log what the desk has noted.
    pub fn write_notes(&mut self) {
        while let Some(note) = self.desk.take_note() {
            self.write_line(format_args!("{note}"));
        }
    }

    /// Writes a line, unless there were too many within the last minute.
    pub fn write_line(&mut self, line: fmt::Arguments<'_>) {
        let now = self.time.now();
        let is_old = |time: &u64| now.saturating_sub(*time) >= LOG_TIME;
        while self.lines.pop_front_if(|time| is_old(time)).is_some() {}
        if self.lines.len() < MOST_LINES {
            self.lines.push_back(now);
            (self.write)(line);
        }
    }
}

/// Returns the earlier one of two times, of which each can be missing.
fn earlier(one: Option<u64>, other: Option<u64>) -> Option<u64> {
    one.into_iter().chain(other).min()
}

impl<D, K, T, W, const REPLIES: usize> Line for Pump<D, K, T, W, REPLIES>
where
    D: Desk,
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
        match self.desk.drivers().copy_received(received) {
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

/// The system calls of the loop. They end it as soon as something has happened, and before it
/// waits again. The last answer has been sent then.
struct Stopping<'a, K> {
    /// The real ones.
    calls: &'a mut K,
    /// Says whether something has happened.
    news: &'a News,
    /// Whether the desk wants to answer somebody first.
    wants_turn: bool,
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
        // The loop always begins with this call.
        if core::mem::take(&mut self.wants_turn) {
            return Ok(Received {
                badge: 0,
                label: 0,
                words: [0; 4],
                has_capability: false,
                is_signal: true,
            });
        }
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
