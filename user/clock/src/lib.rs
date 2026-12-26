//! The clock server, as `docs/spec/clock.md` specifies it: date and time, pauses and alarms.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call |
//! | `src/chip.rs` | Reading the date from the clock chip |
//! | `src/date.rs` | Turning a date into seconds since 1970 |
//! | `src/time.rs` | What time it is, and when the kernel's timer must signal |
//! | `src/bin/server.rs` | The program around the server, with the real devices |
//! | `tests/server.rs` | Its tests, for any system |
//!
//! **Waiting** works with the timer of the kernel, which has only one time running. So the
//! server asks for a signal at the moment when the next of its clients is due. At each signal,
//! it looks at all of them. So nothing has to be sorted, and the longest list has 94 programs.
//!
//! **A time that nobody needs any more goes on.** The server asks the kernel only if somebody is
//! due earlier than the signal comes. Many programs set an alarm for something that hardly ever
//! happens, and end it again soon. That costs one signal without a reason after a while, instead
//! of two calls each time.
//!
//! **Without a steady counter, only the kernel knows the time,** and tells it to those who set the
//! timer. So each new pause costs one call, or two if somebody else is due earlier. A signal
//! costs two if somebody still waits afterwards. To end an alarm costs none here either.
#![no_std]
#![forbid(unsafe_code)]

mod chip;
mod date;
mod time;

pub use time::{Device, TIMER};

use core::mem;

use abi::SlotName;
use protocol::clock::{Answer, MAX_LISTENING, MAX_SLEEPING, Request, VERSION, Zone};
use protocol::programs::ClockRate;
use protocol::{Error, Failure, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Kept, Outcome, Server};
use runtime::slots::FreeSlots;

use time::{Pause, Time};

/// How many programs can wait at once, each for something else.
const PLACES: usize = MAX_SLEEPING + MAX_LISTENING;

/// What the server keeps for a program. It is a client only as long as there is something.
#[derive(Debug, Default)]
struct Client {
    /// The request that is answered later, and when.
    sleep: Option<(Kept, Pause)>,
    /// Where it hears of its alarm.
    notification: Option<SlotName>,
    /// When its alarm is due. Only a program with a Notification has one.
    alarm: Option<Pause>,
}

impl Client {
    /// Returns when it is due next, if it waits.
    fn due(&self) -> Option<Pause> {
        let sleep = self.sleep.as_ref().map(|(_, pause)| *pause);
        [sleep, self.alarm].into_iter().flatten().min()
    }
}

/// The server. `D` is the chip with the counter and the timer, and `C` the kernel, or their
/// stand-ins in a test.
#[derive(Debug)]
pub struct ClockServer<D, C = SystemCalls> {
    /// The date and the pauses.
    time: Time<D>,
    /// Those who wait, or can be signalled.
    clients: Clients<Client, PLACES, C>,
    /// Slots for their Notifications.
    slots: FreeSlots,
    /// The time zone of the user. The server itself never needs it.
    zone: Zone,
}

impl<D: Device, C: RootCalls> ClockServer<D, C> {
    /// Reads the date. The root program signals `notification` when a client ends. The timer
    /// signals the same one with the badge [`TIMER`], and the other signal must not have this
    /// bit. The server takes the slots for its clients out of `slots`.
    ///
    /// # Errors
    /// As for [`Root::listen`].
    pub fn new(
        root: Root<C>,
        notification: SlotName,
        slots: FreeSlots,
        device: D,
        rate: ClockRate,
    ) -> Result<Self, Failure> {
        Ok(Self {
            time: Time::new(device, rate),
            clients: Clients::new(root, notification)?,
            slots,
            zone: Zone::default(),
        })
    }

    /// Lets a program wait. Returns `None` if it need not.
    fn sleep(
        &mut self,
        milliseconds: u32,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        if milliseconds == 0 {
            return Ok(Outcome::Answer(Answer::Sleep));
        }
        // The caller is not one of them: the loop has ended its older request already.
        let sleeping = self.clients.iter().filter(|client| client.sleep.is_some());
        if sleeping.count() >= MAX_SLEEPING {
            return Err(Error::LimitReached);
        }
        let client = self.clients.find_or_add(call.client())?;
        // This comes first. If it fails, the time that runs must go on.
        let kept = call.keep()?;
        client.sleep = Some((kept, self.time.pause(milliseconds)));
        self.ask_for_signal();
        Ok(Outcome::Kept)
    }

    /// Takes the Notification of a program.
    fn listen(&mut self, call: &mut Call<'_, Request>) -> Result<Answer, Error> {
        let program = call.client();
        let known = self.clients.find(program);
        let known = known.and_then(|client| client.notification);
        let slot = match known {
            Some(slot) => slot,
            None => self.slots.take().ok_or(Error::LimitReached)?,
        };
        if let Err(error) = call.take_notification(slot) {
            // The one from before stays, if there is one.
            if known.is_none() {
                self.slots.give_back(slot);
            }
            return Err(error);
        }
        if known.is_some() {
            return Ok(Answer::Listen);
        }
        let listening = self.clients.iter();
        let listening = listening.filter(|client| client.notification.is_some());
        let result = if listening.count() < MAX_LISTENING {
            self.clients.find_or_add(program)
        } else {
            Err(Error::LimitReached)
        };
        match result {
            Ok(client) => {
                client.notification = Some(slot);
                Ok(Answer::Listen)
            }
            Err(error) => {
                call.delete(slot);
                self.slots.give_back(slot);
                Err(error)
            }
        }
    }

    /// Sets the alarm of a program, or ends it.
    fn alarm(&mut self, program: ProgramNumber, milliseconds: u32) -> Result<Answer, Error> {
        let client = self.clients.find(program);
        let client = client.filter(|client| client.notification.is_some());
        let client = client.ok_or(Error::NotAllowed)?;
        client.alarm = None;
        if milliseconds > 0 {
            client.alarm = Some(self.time.pause(milliseconds));
            self.ask_for_signal();
        }
        Ok(Answer::Alarm)
    }

    /// Answers and signals everybody who is due, and asks for the next signal if somebody still
    /// waits.
    fn wake(&mut self, context: &mut Context<'_, Request>) {
        if self.next_due().is_none() {
            return;
        }
        let now = self.time.passed();
        let mut idle = [None; PLACES];
        for ((program, client), idle) in self.clients.iter_mut().zip(&mut idle) {
            if let Some((_, pause)) = &client.sleep
                && pause.is_over(now)
                && let Some((kept, _)) = client.sleep.take()
            {
                context.answer(kept, Ok(Answer::Sleep));
            }
            if client.alarm.is_some_and(|pause| pause.is_over(now)) {
                client.alarm = None;
                if let Some(slot) = client.notification
                    && !context.signal(slot)
                {
                    // The program has taken it back.
                    client.notification = None;
                    context.delete(slot);
                    self.slots.give_back(slot);
                }
            }
            if client.due().is_none() && client.notification.is_none() {
                *idle = Some(program);
            }
        }
        for program in idle.into_iter().flatten() {
            self.clients.forget(program);
        }
        self.ask_for_signal();
    }

    /// Returns when the next client is due, if anybody waits.
    fn next_due(&self) -> Option<Pause> {
        self.clients.iter().filter_map(Client::due).min()
    }

    /// Makes sure that a signal comes when the next client is due.
    fn ask_for_signal(&mut self) {
        if let Some(next) = self.next_due() {
            self.time.signal_at(next);
        }
    }
}

impl<D: Device, C: RootCalls> Server for ClockServer<D, C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let answer = match request {
            Request::Describe => Answer::Describe { version: VERSION },
            Request::Now => Answer::Now(self.time.now()),
            Request::Sleep { milliseconds } => return self.sleep(milliseconds, call),
            Request::Listen { .. } => self.listen(call)?,
            Request::Alarm { milliseconds } => self.alarm(call.client(), milliseconds)?,
            Request::Zone => Answer::Zone(self.zone),
            Request::SetZone(zone) => {
                if call.client() != ProgramNumber::INIT {
                    return Err(Error::NotAllowed);
                }
                self.zone = zone;
                Answer::SetZone
            }
        };
        Ok(Outcome::Answer(answer))
    }

    fn signal(&mut self, bits: u64, context: &mut Context<'_, Request>) {
        let slots = &mut self.slots;
        self.clients.forget_ended(|_, client| {
            if let Some((kept, _)) = client.sleep {
                // Nobody gets it, but it frees the Reply.
                context.answer(kept, Err(Error::Gone));
            }
            if let Some(slot) = client.notification {
                context.delete(slot);
                slots.give_back(slot);
            }
        });
        // The end of a program changes nothing for the others. Their signal still comes.
        if bits & TIMER != 0 {
            self.time.has_signalled();
            self.wake(context);
        }
    }

    fn given_up(&mut self, client: ProgramNumber) {
        // Another request of the same program follows directly.
        if let Some(kept) = self.clients.find(client)
            && mem::take(&mut kept.sleep).is_some()
            && kept.notification.is_none()
        {
            self.clients.forget(client);
        }
    }
}
