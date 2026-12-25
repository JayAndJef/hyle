//! A simple program that does the same as the server. It follows the pages, sentence by sentence.
//!
//! It keeps no counts and no marks. Whether a stream has a user, for example, it finds out by
//! looking at all uses and admissions each time. So it can hardly be wrong in the same way as
//! the server.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use protocol::Error;

use crate::common::{FULL, NO_READER, PAGES, SIZE, own, wrong};

/// Something that a program asks. The numbers can be wrong.
#[derive(Clone, Debug)]
pub enum Request {
    /// `describe` of the protocol 5 or 14.
    Describe(u64),
    /// `buffer` of the protocol 5 or 14.
    Buffer(u64),
    Make,
    Read {
        stream: u64,
        most: u64,
    },
    /// The bytes are in the buffer already.
    Write {
        stream: u64,
        count: u64,
    },
    Close {
        stream: u64,
    },
    Admit {
        stream: u64,
        program: u64,
    },
    TakeBack {
        program: u64,
    },
    Kind {
        stream: u64,
    },
    /// An operation that does not exist.
    Unknown(u64),
    /// The same request, but with the last word 1.
    Spoiled(Box<Request>),
}

/// What a program gets as its answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// These four words.
    Words([u64; 4]),
    /// These bytes, at the start of the buffer.
    Bytes(Vec<u8>),
    /// The buffer. Its number is the same each time.
    Buffer,
    Error(Error),
}

/// Success without results.
const DONE: Outcome = Outcome::Words([0; 4]);

/// A pipe.
#[derive(Clone, Debug)]
struct Pipe {
    reading: u64,
    writing: u64,
    bytes: VecDeque<u8>,
}

/// A program that waits.
#[derive(Clone, Debug)]
struct Waiting {
    program: u64,
    stream: u64,
    /// How many bytes it wants to read at most, or what it wants to write.
    what: What,
}

#[derive(Clone, Debug)]
enum What {
    Read(usize),
    Write(Vec<u8>),
}

/// An admission that has not been used yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Admission {
    by: u64,
    program: u64,
    stream: u64,
}

/// All that the server has to know.
#[derive(Clone, Debug)]
pub struct Model {
    /// How many Pages the server can have for pipes and buffers.
    limit: u64,
    /// Every program, with its creator.
    creators: BTreeMap<u64, u64>,
    /// Those that have ended, but of which the server has not heard yet.
    ended: BTreeSet<u64>,
    /// Those with a buffer.
    buffers: BTreeSet<u64>,
    /// Those that have ever used something here. So the server hears of their end.
    known: BTreeSet<u64>,
    /// Program and stream.
    uses: BTreeSet<(u64, u64)>,
    admissions: Vec<Admission>,
    pipes: Vec<Pipe>,
    /// The number of the next stream.
    next: u64,
    /// The first one has waited longest.
    waiting: Vec<Waiting>,
}

impl Model {
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            creators: BTreeMap::new(),
            ended: BTreeSet::new(),
            buffers: BTreeSet::new(),
            known: BTreeSet::new(),
            uses: BTreeSet::new(),
            admissions: Vec::new(),
            pipes: Vec::new(),
            next: 1,
            waiting: Vec::new(),
        }
    }

    /// A program begins.
    pub fn begin(&mut self, program: u64, creator: u64) {
        self.creators.insert(program, creator);
    }

    pub fn waits(&self, program: u64) -> bool {
        self.waiting
            .iter()
            .any(|waiting| waiting.program == program)
    }

    pub fn has_buffer(&self, program: u64) -> bool {
        self.buffers.contains(&program)
    }

    /// Returns all streams of a program.
    pub fn streams_of(&self, program: u64) -> Vec<u64> {
        let own = self.uses.iter().filter(|(user, _)| *user == program);
        own.map(|(_, stream)| *stream).collect()
    }

    /// Returns all streams that have not ended.
    pub fn streams(&self) -> Vec<u64> {
        let both = self
            .pipes
            .iter()
            .flat_map(|pipe| [pipe.reading, pipe.writing]);
        both.filter(|stream| self.has_user(*stream)).collect()
    }

    /// Returns how many Pages are in use.
    pub fn used(&self) -> u64 {
        (self.pipes.len() + self.buffers.len()) as u64 * PAGES
    }

    /// An admission counts as a user until it is used or taken back.
    fn has_user(&self, stream: u64) -> bool {
        self.uses.iter().any(|(_, used)| *used == stream)
            || self.admissions.iter().any(|one| one.stream == stream)
    }

    /// Carries out a request. `buffer` is what the program has in its buffer. Returns who gets an
    /// answer now, and which one. If the program itself is missing there, it waits.
    pub fn ask(&mut self, program: u64, request: &Request, buffer: &[u8]) -> Vec<(u64, Outcome)> {
        // Nobody waits for the answer to the older request any more. The caller knows that it
        // was `Gone`.
        self.waiting.retain(|waiting| waiting.program != program);
        let mut answers = Vec::new();
        if let Err(error) = Self::check(request) {
            answers.push((program, Outcome::Error(error)));
            return answers;
        }
        self.use_admissions(program);
        self.settle(&mut answers);
        match self.carry_out(program, request, buffer) {
            Ok(Some(outcome)) => answers.push((program, outcome)),
            // It is in the list now.
            Ok(None) => {}
            Err(error) => answers.push((program, Outcome::Error(error))),
        }
        self.settle(&mut answers);
        answers
    }

    /// Finds the errors that can be seen without knowing the state of the server.
    fn check(request: &Request) -> Result<(), Error> {
        match request {
            Request::Unknown(_) => Err(Error::UnknownOperation),
            Request::Spoiled(request) => match **request {
                Request::Unknown(_) => Err(Error::UnknownOperation),
                _ => Err(wrong(0)),
            },
            Request::Admit { program, .. } if *program == 0 || *program >= 1 << 48 => Err(wrong(2)),
            _ => Ok(()),
        }
    }

    /// "Then it carries out those from the creator, and forgets all others for this program."
    fn use_admissions(&mut self, program: u64) {
        let (mut mine, others): (Vec<_>, Vec<_>) = self
            .admissions
            .iter()
            .partition(|admission| admission.program == program);
        if mine.is_empty() {
            return;
        }
        self.admissions = others;
        self.known.insert(program);
        // The page leaves open which ones count, if only some have room. The server begins with
        // the lowest number.
        mine.sort_by_key(|admission| admission.stream);
        for admission in mine {
            let is_right = self.creators.get(&program) == Some(&admission.by);
            // "If it is a user of 32 streams, the server forgets the admission."
            if is_right && self.streams_of(program).len() < 32 {
                self.uses.insert((program, admission.stream));
            }
        }
        self.remove_pipes();
    }

    /// "Both ends have no user: the pipe is gone."
    fn remove_pipes(&mut self) {
        let mut pipes = std::mem::take(&mut self.pipes);
        pipes.retain(|pipe| self.has_user(pipe.reading) || self.has_user(pipe.writing));
        self.pipes = pipes;
    }

    /// Returns `None` if the program has to wait.
    fn carry_out(
        &mut self,
        program: u64,
        request: &Request,
        buffer: &[u8],
    ) -> Result<Option<Outcome>, Error> {
        Ok(Some(match *request {
            Request::Describe(14) => Outcome::Words([14, 1, 0, 0]),
            Request::Describe(protocol) => Outcome::Words([protocol, 2, 0, 0]),
            Request::Buffer(_) => {
                if !self.has_buffer(program) {
                    if self.used() + PAGES > self.limit {
                        return Err(Error::LimitReached);
                    }
                    self.buffers.insert(program);
                    self.known.insert(program);
                }
                Outcome::Buffer
            }
            Request::Make => {
                if self.streams_of(program).len() > 30 || self.pipes.len() >= 128 {
                    return Err(Error::LimitReached);
                }
                if self.used() + PAGES > self.limit {
                    return Err(own(FULL));
                }
                let (reading, writing) = (self.next, self.next + 1);
                self.next += 2;
                self.pipes.push(Pipe {
                    reading,
                    writing,
                    bytes: VecDeque::new(),
                });
                self.uses.extend([(program, reading), (program, writing)]);
                self.known.insert(program);
                Outcome::Words([reading, writing, 0, 0])
            }
            Request::Read { stream, most } => {
                self.check_bytes(program, stream, most, true)?;
                return self.transfer(program, stream, What::Read(most as usize));
            }
            Request::Write { stream, count } => {
                self.check_bytes(program, stream, count, false)?;
                let bytes = buffer[..count as usize].to_vec();
                return self.transfer(program, stream, What::Write(bytes));
            }
            Request::Close { stream } => {
                if !self.uses.remove(&(program, stream)) {
                    return Err(Error::NotFound);
                }
                self.remove_pipes();
                DONE
            }
            Request::Admit {
                stream,
                program: other,
            } => {
                if other == program {
                    return Err(wrong(2));
                }
                self.check_use(program, stream)?;
                let admission = Admission {
                    by: program,
                    program: other,
                    stream,
                };
                // "Admitting the same program twice changes nothing."
                if !self.admissions.contains(&admission) {
                    let own = self.admissions.iter().filter(|one| one.by == program);
                    if own.count() >= 64 {
                        return Err(Error::LimitReached);
                    }
                    self.admissions.push(admission);
                }
                DONE
            }
            Request::TakeBack { program: other } => {
                self.admissions
                    .retain(|one| (one.by, one.program) != (program, other));
                self.remove_pipes();
                DONE
            }
            Request::Kind { stream } => {
                self.check_use(program, stream)?;
                let direction = if self.is_for_reading(stream) { 1 } else { 2 };
                Outcome::Words([3, direction, 0, 0])
            }
            Request::Unknown(_) | Request::Spoiled(_) => unreachable!("`check` has refused it"),
        }))
    }

    fn check_use(&self, program: u64, stream: u64) -> Result<(), Error> {
        let uses = self.uses.contains(&(program, stream));
        uses.then_some(()).ok_or(Error::NotFound)
    }

    fn is_for_reading(&self, stream: u64) -> bool {
        self.pipes.iter().any(|pipe| pipe.reading == stream)
    }

    /// The first four errors of `read` and `write`.
    fn check_bytes(&self, program: u64, stream: u64, count: u64, reads: bool) -> Result<(), Error> {
        if !self.has_buffer(program) {
            return Err(Error::NotAllowed);
        }
        if count == 0 || count > SIZE {
            return Err(wrong(2));
        }
        self.check_use(program, stream)?;
        if self.is_for_reading(stream) == reads {
            Ok(())
        } else {
            Err(Error::NotAllowed)
        }
    }

    /// Reads or writes, or puts the program into the list if that is not possible yet.
    fn transfer(
        &mut self,
        program: u64,
        stream: u64,
        what: What,
    ) -> Result<Option<Outcome>, Error> {
        // Whoever waits already could go on otherwise, so nobody is overtaken.
        let outcome = self.attempt(stream, &what);
        if outcome.is_none() {
            if self.waiting.len() >= 30 {
                return Err(Error::LimitReached);
            }
            self.waiting.push(Waiting {
                program,
                stream,
                what,
            });
        }
        Ok(outcome)
    }

    /// Reads or writes if that is possible now, by the first table of the page about pipes.
    fn attempt(&mut self, stream: u64, what: &What) -> Option<Outcome> {
        let mut pipes = self.pipes.iter();
        let index = pipes.position(|pipe| [pipe.reading, pipe.writing].contains(&stream))?;
        let has_reader = self.has_user(self.pipes[index].reading);
        let has_writer = self.has_user(self.pipes[index].writing);
        let bytes = &mut self.pipes[index].bytes;
        match what {
            What::Read(_) if bytes.is_empty() && has_writer => None,
            What::Read(most) => {
                let count = bytes.len().min(*most);
                Some(Outcome::Bytes(bytes.drain(..count).collect()))
            }
            What::Write(_) if !has_reader => Some(Outcome::Error(own(NO_READER))),
            What::Write(new) => {
                let count = (SIZE as usize - bytes.len()).min(new.len());
                bytes.extend(&new[..count]);
                (count > 0).then_some(Outcome::Words([count as u64, 0, 0, 0]))
            }
        }
    }

    /// Answers those who wait, the first one first, as long as one of them can go on.
    fn settle(&mut self, answers: &mut Vec<(u64, Outcome)>) {
        let mut index = 0;
        while let Some(waiting) = self.waiting.get(index).cloned() {
            // The page leaves open what happens to the request of a program that has ended, as
            // long as the server has not heard of it. The server notices it when it could answer.
            // Then nobody has read or written anything.
            let is_gone = self.ended.contains(&waiting.program);
            let before = is_gone.then(|| self.pipes.clone());
            let Some(outcome) = self.attempt(waiting.stream, &waiting.what) else {
                index += 1;
                continue;
            };
            self.waiting.remove(index);
            if let Some(before) = before {
                self.pipes = before;
            } else {
                answers.push((waiting.program, outcome));
            }
            // Others at the same pipe can go on by now.
            index = 0;
        }
    }

    /// A program ends. The server does not know it yet.
    pub fn end(&mut self, program: u64) {
        self.ended.insert(program);
    }

    /// The server hears of all that have ended. Returns who gets an answer now.
    pub fn hear(&mut self) -> Vec<(u64, Outcome)> {
        for program in std::mem::take(&mut self.ended) {
            // "A program that never uses its stream keeps its admission, also after its end." The
            // page leaves open whether that also goes for a program that has used others.
            let is_known = self.known.remove(&program);
            self.waiting.retain(|waiting| waiting.program != program);
            self.uses.retain(|(user, _)| *user != program);
            self.buffers.remove(&program);
            self.admissions
                .retain(|one| one.by != program && !(is_known && one.program == program));
        }
        self.remove_pipes();
        let mut answers = Vec::new();
        self.settle(&mut answers);
        answers
    }
}
