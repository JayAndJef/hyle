//! The server for pipes, as `docs/spec/pipes.md` and `docs/spec/streams.md` specify it. What
//! one program writes into a pipe, another one reads.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call: the clients, and who waits |
//! | `src/table.rs` | All pipes with their numbers |
//! | `src/bytes.rs` | The bytes in one pipe |
//! | `src/bin/server.rs` | The program around the server |
//! | `tests/` | Its tests from the outside, for any system |
//!
//! `docs/design/pipes.md` explains how it works. In short:
//!
//! - **Every `read` and `write` goes into one list,** also if it need not wait. After each
//!   request and each signal, [`wake`](PipeServer::wake) answers whoever can go on. So no other
//!   part has to know who waits for what.
//! - **Bytes count only if the client has got its answer.** Those that a program has read, but
//!   never heard of, stay for the next reader. Those of a writer that has ended meanwhile never
//!   get into the pipe.
//! - **The bytes of a waiting `write` stay in the buffer of the client** until there is room.
//!   Only the client can change them there, and it harms nobody but itself.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod bytes;
mod table;

use alloc::collections::VecDeque;

use abi::SlotName;
use protocol::common::Buffer;
use protocol::memory::Pages;
use protocol::pipes::{self, BUFFER_PAGES, FULL, MAX_WAITING};
use protocol::streams::{self, Direction, Kind, MAX_STREAMS};
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::reserve::has_memory;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Kept, Outcome, Server};
use runtime::users::Users;

use bytes::in_64_bits;
use table::Pipes;

/// The most programs for which the server keeps something. The root program does not tell it of
/// the end of more, and does not let it share more buffers.
pub const MAX_CLIENTS: usize = 128;

/// How many Replies the server needs: one for each program that can wait, and one for the request
/// that it handles. Together with its Notification, these are all the objects that a program can
/// have, so it keeps only requests that really have to wait.
pub const REPLIES: usize = MAX_WAITING + 1;

/// How many bytes in a row must be free before the server keeps something for a client. All that
/// one request adds to the lists of users needs far less.
const RESERVE: usize = 1 << 14;

/// The size of each buffer.
const PAGES: Pages = Pages::new(BUFFER_PAGES).unwrap();

/// Everything that a client can ask, in both protocols.
type Request = Either<pipes::Request, streams::Request>;

/// The answers.
type Answer = Either<pipes::Answer, streams::Answer>;

/// A `read` or `write` without an answer.
#[derive(Debug)]
struct Waiting {
    /// Who asks.
    program: ProgramNumber,
    /// The stream, which also says whether it is a `read` or a `write`.
    stream: u64,
    /// How many bytes at most. The buffer has as many.
    most: usize,
    /// For the answer.
    kept: Kept,
}

/// The server. `C` is the kernel, or its stand-in in a test.
///
/// Every program that uses a stream is one of the clients, so the server hears of its end.
#[derive(Debug)]
pub struct PipeServer<C = SystemCalls> {
    /// The programs that have a buffer or a stream.
    clients: Clients<(), MAX_CLIENTS, C>,
    /// Who uses which stream, and which admissions wait.
    users: Users,
    /// The pipes.
    pipes: Pipes<C>,
    /// The requests without an answer, the oldest one first. Between two requests, all of them
    /// have to wait. It has its memory from the start.
    waiting: VecDeque<Waiting>,
}

impl<C: RootCalls> PipeServer<C> {
    /// Starts without a pipe. The root program signals `notification` when a client ends.
    ///
    /// # Errors
    /// - As for [`Root::listen`].
    /// - [`Error::OutOfMemory`] if there is no memory for the list of those who wait.
    pub fn new(root: Root<C>, notification: SlotName) -> Result<Self, Failure> {
        let mut waiting = VecDeque::new();
        waiting
            .try_reserve_exact(MAX_WAITING)
            .map_err(|_| Failure::Error(Error::OutOfMemory))?;
        Ok(Self {
            clients: Clients::new(root, notification)?,
            users: Users::new(),
            pipes: Pipes::new(root),
            waiting,
        })
    }

    /// Carries out the admissions that wait for a client.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if there is no place or no memory for the client. The admissions
    /// stay then.
    fn arrive(&mut self, client: ProgramNumber) -> Result<(), Error> {
        if !self.users.has_waiting(client) {
            return Ok(());
        }
        if !has_memory(RESERVE) {
            return Err(Error::LimitReached);
        }
        let Self {
            clients,
            users,
            pipes,
            ..
        } = self;
        users
            .arrive(client, clients, |stream| pipes.end(stream))
            .map(drop)
    }

    /// Carries out a request. One to read or write is only put into the list.
    fn carry_out(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        let (stream, direction, count) = match request {
            Either::Second(streams::Request::Read { stream, most }) => {
                (stream, Direction::Read, most)
            }
            Either::Second(streams::Request::Write { stream, count }) => {
                (stream, Direction::Write, count)
            }
            Either::Second(request) => {
                let answer = self.streams(client, request)?;
                return Ok(Outcome::Answer(Either::Second(answer)));
            }
            Either::First(request) => {
                let answer = self.pipes(client, request)?;
                return Ok(Outcome::Answer(Either::First(answer)));
            }
        };
        let most = self.check(client, (stream, direction), count)?;
        if !self.pipes.must_wait(stream) {
            self.move_bytes(client, stream, most, |answer| call.answer_now(answer));
            return Ok(Outcome::NoAnswer);
        }
        if self.waiting.len() >= MAX_WAITING {
            return Err(Error::LimitReached);
        }
        self.waiting.push_back(Waiting {
            program: client,
            stream,
            most,
            kept: call.keep()?,
        });
        Ok(Outcome::Kept)
    }

    /// Carries out a request of the protocol for pipes.
    fn pipes(
        &mut self,
        client: ProgramNumber,
        request: pipes::Request,
    ) -> Result<pipes::Answer, Error> {
        use pipes::{Answer, Request};
        Ok(match request {
            Request::Describe => Answer::Describe {
                version: pipes::VERSION,
            },
            Request::Buffer => Answer::Buffer(self.open_buffer(client)?),
            Request::Make => {
                let (reading, writing) = self.make(client)?;
                Answer::Make { reading, writing }
            }
        })
    }

    /// Carries out a request about streams, apart from `read` and `write`.
    fn streams(
        &mut self,
        client: ProgramNumber,
        request: streams::Request,
    ) -> Result<streams::Answer, Error> {
        use streams::{Answer, Request};
        let Self { users, pipes, .. } = self;
        Ok(match request {
            Request::Describe => Answer::Describe {
                version: streams::VERSION,
            },
            // It is the same one for both protocols.
            Request::Buffer => Answer::Buffer(self.open_buffer(client)?),
            // `carry_out` has done them already.
            Request::Read { .. } | Request::Write { .. } => return Err(Error::UnknownOperation),
            Request::Close { stream } => {
                users.close(client, stream, |stream| pipes.end(stream))?;
                Answer::Close
            }
            Request::Admit { stream, program } => {
                // Other mistakes count before the missing memory. `let_in` finds them.
                let is_right = program != client && users.uses(client, stream);
                if is_right && !has_memory(RESERVE) {
                    return Err(Error::LimitReached);
                }
                users.let_in(client, program, stream)?;
                Answer::Admit
            }
            Request::TakeBack { program } => {
                users.take_back(client, program, |stream| pipes.end(stream));
                Answer::TakeBack
            }
            Request::Kind { stream } => Answer::Kind {
                kind: Kind::Pipe,
                direction: self.direction(client, stream)?,
            },
        })
    }

    /// Returns the buffer of a client.
    fn open_buffer(&mut self, client: ProgramNumber) -> Result<Buffer, Error> {
        self.clients.open_buffer(client, PAGES)
    }

    /// Makes a pipe with the client as its only user. Returns the streams for reading and for
    /// writing.
    fn make(&mut self, client: ProgramNumber) -> Result<(u64, u64), Error> {
        let streams = self.pipes.streams();
        let used = streams.filter(|stream| self.users.uses(client, *stream));
        if used.count() > MAX_STREAMS - 2 || !self.pipes.has_place() {
            return Err(Error::LimitReached);
        }
        // Before the pipe takes its memory, because the lists need some too.
        if !has_memory(RESERVE) {
            return Err(FULL);
        }
        let (reading, writing) = self.pipes.make()?;
        // Otherwise nobody would say when the client has ended.
        if let Err(error) = self.clients.find_or_add(client) {
            self.pipes.end(reading);
            self.pipes.end(writing);
            return Err(error);
        }
        for stream in [reading, writing] {
            // There is room, as checked above.
            self.users.add(client, stream)?;
        }
        Ok((reading, writing))
    }

    /// Returns what a stream is for.
    ///
    /// # Errors
    /// [`Error::NotFound`] if the program does not use it.
    fn direction(&self, program: ProgramNumber, stream: u64) -> Result<Direction, Error> {
        if self.users.uses(program, stream) {
            self.pipes.direction(stream)
        } else {
            Err(Error::NotFound)
        }
    }

    /// Checks a request to read or write, up to the question whether it must wait. Returns the
    /// number of bytes.
    fn check(
        &mut self,
        client: ProgramNumber,
        (stream, direction): (u64, Direction),
        count: u64,
    ) -> Result<usize, Error> {
        let size = self.clients.buffer(client)?.size();
        let count = usize::try_from(count).ok();
        let count = count.filter(|count| (1..=size).contains(count));
        let count = count.ok_or(Error::InvalidArgument(Argument::Word2))?;
        if self.direction(client, stream)? == direction {
            Ok(count)
        } else {
            Err(Error::NotAllowed)
        }
    }

    /// Carries out a `read` or `write` that need not wait. `send` answers, and returns whether the
    /// program has got the answer. If not, nothing has happened.
    fn move_bytes(
        &mut self,
        program: ProgramNumber,
        stream: u64,
        most: usize,
        send: impl FnOnce(Result<Answer, Error>) -> bool,
    ) {
        // `check` has found the buffer, and it stays as long as the program.
        let buffer = self.clients.buffer(program);
        let result = buffer.and_then(|buffer| self.pipes.copy(stream, buffer, most));
        let is_read = self.pipes.direction(stream) == Ok(Direction::Read);
        let answer = result.map(|count| {
            let count = in_64_bits(count);
            Either::Second(if is_read {
                streams::Answer::Read { count }
            } else {
                streams::Answer::Write { count }
            })
        });
        if send(answer)
            && let Ok(count) = result
        {
            self.pipes.finish(stream, count);
        }
    }

    /// Answers all requests in the list that need not wait any more, the oldest one first. What
    /// one program has read or written can let another one go on, so it starts again after each.
    ///
    /// At most 128 KiB go in and out in one call, because a pipe can be emptied once and filled
    /// once. For a program that has ended a moment ago, up to 64 KiB more are copied, and do not
    /// count.
    fn wake(&mut self, context: &mut Context<'_, Request>) {
        loop {
            let mut waiting = self.waiting.iter();
            let index = waiting.position(|one| !self.pipes.must_wait(one.stream));
            let Some(one) = index.and_then(|index| self.waiting.remove(index)) else {
                return;
            };
            let Waiting {
                program,
                stream,
                most,
                kept,
            } = one;
            self.move_bytes(program, stream, most, |answer| context.answer(kept, answer));
        }
    }

    /// Forgets the clients that have ended.
    fn forget_ended(&mut self, context: &mut Context<'_, Request>) {
        let Self {
            clients,
            users,
            pipes,
            waiting,
        } = self;
        clients.forget_ended(|program, ()| {
            let index = waiting.iter().position(|one| one.program == program);
            if let Some(one) = index.and_then(|index| waiting.remove(index)) {
                // Nobody gets it, but it frees the Reply.
                context.answer(one.kept, Err(Error::Gone));
            }
            users.forget(program, |stream| pipes.end(stream));
        });
    }
}

impl<C: RootCalls> Server for PipeServer<C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let arrived = self.arrive(call.client());
        // A stream can have ended with an admission that did not count, also if the request
        // fails.
        self.wake(call);
        let result = arrived.and_then(|()| self.carry_out(request, call));
        self.wake(call);
        result
    }

    /// The root program signals when a client has ended.
    fn signal(&mut self, _bits: u64, context: &mut Context<'_, Request>) {
        self.forget_ended(context);
        self.wake(context);
    }

    fn given_up(&mut self, client: ProgramNumber) {
        // The loop has answered already.
        self.waiting.retain(|one| one.program != client);
    }
}
