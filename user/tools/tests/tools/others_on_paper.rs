//! Stand-ins for the console, the clock, the power server and the log server.

use std::collections::VecDeque;
use std::rc::Rc;

use protocol::memory::Pages;
use protocol::streams::{self, Direction, Kind};
use protocol::terminal::{self, Size};
use protocol::{Error, clock, log, power};
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::root::RootCalls;
use runtime::server::{Call, Context, Outcome, Server};

/// The streams of the console. A real terminal has only the first two.
pub const INPUT: u64 = 1;
pub const OUTPUT: u64 = 2;
pub const ERRORS: u64 = 3;

/// The most bytes that the console takes at once, so that a program has to send the rest again.
const AT_ONCE: u64 = 5_000;

/// Where the text of a tool comes from and goes to.
pub struct Console<C: RootCalls> {
    pub clients: Clients<(), 8, C>,
    /// Whether it says that it is a terminal, and how wide.
    pub columns: Option<u64>,
    /// What each `read` returns. After that, it is the end.
    pub input: Box<dyn Iterator<Item = Rc<[u8]>>>,
    pub output: Vec<u8>,
    pub errors: Vec<u8>,
    /// With which error it refuses to print, and after how many bytes.
    pub refusal: Option<(Error, usize)>,
}

impl<C: RootCalls> Server for Console<C> {
    type Request = Either<streams::Request, terminal::Request>;

    fn request(
        &mut self,
        request: Self::Request,
        call: &mut Call<'_, Self::Request>,
    ) -> Result<Outcome<Either<streams::Answer, terminal::Answer>>, Error> {
        use streams::{Answer, Request};
        let client = call.client();
        let answer = match request {
            Either::First(Request::Buffer) => {
                let pages = Pages::new(streams::BUFFER_PAGES).unwrap();
                Answer::Buffer(self.clients.open_buffer(client, pages)?)
            }
            Either::First(Request::Read { stream, most }) => {
                assert_eq!(stream, INPUT);
                let bytes = self.input.next().unwrap_or_else(|| [].into());
                let count = bytes.len() as u64;
                assert!(count <= most);
                self.clients.buffer(client)?.write(0, &bytes).unwrap();
                Answer::Read { count }
            }
            Either::First(Request::Write { stream, count }) => {
                if let (Some((error, after)), OUTPUT) = (self.refusal, stream)
                    && self.output.len() >= after
                {
                    return Err(error);
                }
                let count = count.min(AT_ONCE);
                let mut bytes = vec![0; count as usize];
                self.clients.buffer(client)?.read(0, &mut bytes).unwrap();
                match stream {
                    OUTPUT => self.output.extend(bytes),
                    ERRORS => self.errors.extend(bytes),
                    _ => return Err(Error::NotAllowed),
                }
                Answer::Write { count }
            }
            Either::First(Request::Kind { .. }) => {
                let kind = match self.columns {
                    Some(_) => Kind::Terminal,
                    None => Kind::Pipe,
                };
                let direction = Direction::Both;
                Answer::Kind { kind, direction }
            }
            Either::Second(terminal::Request::Size) => {
                let columns = self.columns.ok_or(Error::NotAllowed)?;
                let size = Size { columns, rows: 25 };
                return Ok(Outcome::Answer(Either::Second(terminal::Answer::Size(
                    size,
                ))));
            }
            _ => return Err(Error::UnknownOperation),
        };
        Ok(Outcome::Answer(Either::First(answer)))
    }

    fn signal(&mut self, _: u64, _: &mut Context<'_, Self::Request>) {
        self.clients.forget_ended(|_, ()| {});
    }
}

/// Always shows the same time, and lets nobody wait.
#[derive(Default)]
pub struct Clock {
    pub now: u64,
    pub zone: clock::Zone,
    /// For how long programs wanted to sleep.
    pub pauses: Vec<u32>,
    /// With which error it refuses everything.
    pub refusal: Option<Error>,
}

impl Server for Clock {
    type Request = clock::Request;

    fn request(
        &mut self,
        request: clock::Request,
        _: &mut Call<'_, clock::Request>,
    ) -> Result<Outcome<clock::Answer>, Error> {
        if let Some(error) = self.refusal {
            return Err(error);
        }
        Ok(Outcome::Answer(match request {
            clock::Request::Now => {
                clock::Answer::Now(clock::Moment::new(self.now, 999_999_999).unwrap())
            }
            clock::Request::Zone => clock::Answer::Zone(self.zone),
            clock::Request::Sleep { milliseconds } => {
                self.pauses.push(milliseconds);
                clock::Answer::Sleep
            }
            _ => return Err(Error::UnknownOperation),
        }))
    }
}

/// Counts how often somebody wanted to restart the computer, or to switch it off.
pub struct Power {
    pub restarts: u32,
    pub switched_off: u32,
    /// The answer to `switch_off`. Without it, that is an answer to another request.
    pub refusal: Option<Error>,
}

impl Default for Power {
    /// As on a computer that cannot do either.
    fn default() -> Self {
        Self {
            restarts: 0,
            switched_off: 0,
            refusal: Some(Error::NotFound),
        }
    }
}

impl Server for Power {
    type Request = power::Request;

    fn request(
        &mut self,
        request: power::Request,
        _: &mut Call<'_, power::Request>,
    ) -> Result<Outcome<power::Answer>, Error> {
        let version = power::VERSION;
        let described = Outcome::Answer(power::Answer::Describe { version });
        match request {
            // As on a computer without the port.
            power::Request::Restart => {
                self.restarts += 1;
                Err(Error::NotFound)
            }
            power::Request::SwitchOff => {
                self.switched_off += 1;
                self.refusal.map_or(Ok(described), Err)
            }
            // This is how a tool can find out whether there is a server.
            power::Request::Describe => Ok(described),
        }
    }
}

/// Has old lines, and gets new ones or drops some at any moment.
pub struct LogServer<C: RootCalls> {
    pub clients: Clients<(), 8, C>,
    /// Everything that was ever written.
    pub text: Vec<u8>,
    /// Where the first line begins that is still kept.
    pub first: usize,
    /// For each `read` that comes, what happens before it: how many bytes are dropped from the
    /// start of the whole text on, and what is written.
    pub meanwhile: VecDeque<(usize, String)>,
    /// With which error it refuses to read, after so many answers.
    pub refusal: Option<(usize, Error)>,
}

impl<C: RootCalls> Server for LogServer<C> {
    type Request = log::Request;

    fn request(
        &mut self,
        request: log::Request,
        call: &mut Call<'_, log::Request>,
    ) -> Result<Outcome<log::Answer>, Error> {
        let client = call.client();
        Ok(Outcome::Answer(match request {
            log::Request::Buffer => {
                let pages = Pages::new(log::BUFFER_PAGES).unwrap();
                log::Answer::Buffer(self.clients.open_buffer(client, pages)?)
            }
            log::Request::Read { place } => {
                if let Some((after, error)) = &mut self.refusal {
                    let Some(rest) = after.checked_sub(1) else {
                        return Err(*error);
                    };
                    *after = rest;
                }
                if let Some((first, text)) = self.meanwhile.pop_front() {
                    self.first = self.first.max(first);
                    self.text.extend(text.as_bytes());
                }
                let place = usize::try_from(place).unwrap();
                assert!(place <= self.text.len());
                let start = place.max(self.first);
                let bytes = &self.text[start..];
                let bytes = &bytes[..bytes.len().min(4_096)];
                self.clients.buffer(client)?.write(0, bytes).unwrap();
                log::Answer::Read {
                    start: start as u64,
                    length: bytes.len() as u64,
                    end: self.text.len() as u64,
                }
            }
            _ => return Err(Error::UnknownOperation),
        }))
    }

    fn signal(&mut self, _: u64, _: &mut Context<'_, Self::Request>) {
        self.clients.forget_ended(|_, ()| {});
    }
}
