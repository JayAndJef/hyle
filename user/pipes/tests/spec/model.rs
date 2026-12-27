//! The rules of the two pages in their simplest form: lists, and a search through all of them
//! after each step.
//!
//! **The server decides some things itself,** such as how many bytes of a `write` it takes. So
//! the model does not foretell each answer. It looks at the answers that have come, checks
//! that each one is allowed, and goes on from there. In the end, no answer may be left that it
//! cannot explain, and none may be missing.
#![expect(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use protocol::Error;

use crate::common::*;

/// An answer that a program has got.
#[derive(Clone, Debug)]
pub struct Seen {
    /// The words, or the error.
    pub result: Words,
    /// After `read`, the bytes in the buffer.
    pub bytes: Vec<u8>,
}

/// All answers since the last step, by the number of the program.
pub type Answers = BTreeMap<u64, Seen>;

/// One end of a pipe.
#[derive(Debug)]
struct Stream {
    /// The stream for reading of the same pipe, which stands for the pipe.
    pipe: u64,
    /// Whether it is for writing.
    writes: bool,
    /// Who uses it. Admissions are in a list of their own.
    users: BTreeSet<u64>,
}

/// A pipe.
#[derive(Debug)]
struct Pipe {
    writing: u64,
    bytes: VecDeque<u8>,
    /// Who waits for bytes, and for how many.
    readers: VecDeque<(u64, usize)>,
    /// Who waits for room, and what they write.
    writers: VecDeque<(u64, Vec<u8>)>,
}

/// An admission that waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Admission {
    pub giver: u64,
    pub target: u64,
    pub stream: u64,
}

/// What the server should know.
#[derive(Debug, Default)]
pub struct Model {
    /// The programs that run, and who has created them.
    pub creators: BTreeMap<u64, u64>,
    /// Those with a buffer.
    pub with_buffer: BTreeSet<u64>,
    streams: BTreeMap<u64, Stream>,
    pipes: BTreeMap<u64, Pipe>,
    pub admissions: BTreeSet<Admission>,
    /// The programs that have ended.
    ended: BTreeSet<u64>,
    /// Every number that a stream ever had.
    numbers: BTreeSet<u64>,
    /// How often each case has come.
    pub cases: BTreeMap<&'static str, u64>,
}

impl Model {
    /// Notes that a case has come.
    pub fn count(&mut self, case: &'static str) {
        *self.cases.entry(case).or_default() += 1;
    }

    /// Returns the streams that this program uses.
    pub fn streams_of(&self, program: u64) -> Vec<u64> {
        let streams = self.streams.iter();
        let used = streams.filter(|(_, stream)| stream.users.contains(&program));
        used.map(|(number, _)| *number).collect()
    }

    /// Returns those of them for this direction.
    pub fn ends_of(&self, program: u64, writes: bool) -> Vec<u64> {
        let mut streams = self.streams_of(program);
        streams.retain(|number| self.streams[number].writes == writes);
        streams
    }

    /// Returns all streams that exist.
    pub fn all_streams(&self) -> Vec<u64> {
        self.streams.keys().copied().collect()
    }

    /// Returns how many pipes exist.
    pub fn pipe_count(&self) -> usize {
        self.pipes.len()
    }

    /// Returns who waits for bytes or room.
    pub fn waiting(&self) -> BTreeSet<u64> {
        let mut waiting = BTreeSet::new();
        for pipe in self.pipes.values() {
            waiting.extend(pipe.readers.iter().map(|(program, _)| *program));
            waiting.extend(pipe.writers.iter().map(|(program, _)| *program));
        }
        waiting
    }

    /// Returns the end of the pipe at which this program does not wait, or 0 if it waits nowhere.
    pub fn other_end(&self, program: u64) -> u64 {
        for (reading, pipe) in &self.pipes {
            if pipe.readers.iter().any(|(number, _)| *number == program) {
                return pipe.writing;
            }
            if pipe.writers.iter().any(|(number, _)| *number == program) {
                return *reading;
            }
        }
        0
    }

    /// Returns whether this program waits for room.
    pub fn waits_for_room(&self, program: u64) -> bool {
        let mut pipes = self.pipes.values();
        pipes.any(|pipe| pipe.writers.iter().any(|(number, _)| *number == program))
    }

    /// Returns how many admissions of this program wait.
    pub fn given(&self, giver: u64) -> usize {
        let admissions = self.admissions.iter();
        admissions.filter(|one| one.giver == giver).count()
    }

    /// Returns whether this program has ended, and the server has heard of it.
    pub fn has_ended(&self, program: u64) -> bool {
        self.ended.contains(&program)
    }

    /// Returns whether a stream has no other user than an admission for this program.
    pub fn is_last_user(&self, target: u64) -> bool {
        let own = self.admissions.iter().filter(|one| one.target == target);
        let mut streams = own.map(|one| one.stream);
        streams.any(|stream| {
            let mut all = self.admissions.iter().filter(|one| one.stream == stream);
            self.streams[&stream].users.is_empty() && all.all(|one| one.target == target)
        })
    }

    /// Returns whether an admission waits for this program.
    pub fn is_admitted(&self, target: u64) -> bool {
        self.admissions.iter().any(|one| one.target == target)
    }

    /// Returns the streams that this program is about to become a user of: those to which its
    /// creator has admitted it.
    pub fn arriving(&self, target: u64) -> BTreeSet<u64> {
        let creator = self.creators.get(&target);
        let mut streams = BTreeSet::new();
        for one in &self.admissions {
            let is_new = || !self.streams[&one.stream].users.contains(&target);
            if one.target == target && Some(&one.giver) == creator && is_new() {
                streams.insert(one.stream);
            }
        }
        streams
    }

    /// Carries out the admissions for a program that sends a request: it uses `streams` from
    /// now on. All other admissions for it are forgotten.
    pub fn arrive(&mut self, target: u64, streams: &BTreeSet<u64>, answers: &mut Answers) {
        let before = self.admissions.len();
        self.admissions.retain(|one| one.target != target);
        if self.admissions.len() == before {
            return;
        }
        for stream in streams {
            self.streams.get_mut(stream).unwrap().users.insert(target);
        }
        self.count("a program uses its admissions");
        self.settle(answers);
    }

    /// Takes a program out of all queues.
    pub fn stop_waiting(&mut self, program: u64) {
        for pipe in self.pipes.values_mut() {
            pipe.readers.retain(|(number, _)| *number != program);
            pipe.writers.retain(|(number, _)| *number != program);
        }
    }

    /// Ends programs that have ended together.
    pub fn end(&mut self, programs: &[u64], answers: &mut Answers) {
        for program in programs {
            self.stop_waiting(*program);
            self.creators.remove(program);
            self.with_buffer.remove(program);
            self.ended.insert(*program);
            // "It ends with that program, and with the one that is admitted."
            self.admissions
                .retain(|one| ![one.giver, one.target].contains(program));
            for stream in self.streams.values_mut() {
                stream.users.remove(program);
            }
        }
        self.settle(answers);
    }

    /// Checks the answer to one request, and carries it out. The program must have arrived.
    /// `data` is what it writes.
    pub fn request(
        &mut self,
        program: u64,
        label: u64,
        words: [u64; 4],
        data: &[u8],
        answers: &mut Answers,
    ) {
        let own = answers.remove(&program);
        let outcome = self.outcome(program, label, words, data, own.as_ref(), answers);
        match (outcome, own) {
            (Outcome::Fails(error, case), Some(seen)) => {
                assert_eq!(seen.result, Err(error), "{case}");
                self.count(case);
            }
            (Outcome::Fails(error, _), None) => panic!("it waits instead of failing: {error:?}"),
            (Outcome::Succeeds, Some(_)) => {}
            (Outcome::Succeeds, None) => panic!("it waits, but there is an answer"),
            (Outcome::Waits, None) => {}
            (Outcome::Waits, Some(seen)) => panic!("it should wait, but there is {seen:?}"),
        }
        self.settle(answers);
    }

    /// Finds out what should happen to a request. If it should succeed, checks the answer, and
    /// changes the lists.
    fn outcome(
        &mut self,
        program: u64,
        label: u64,
        words: [u64; 4],
        data: &[u8],
        own: Option<&Seen>,
        answers: &mut Answers,
    ) -> Outcome {
        let used = match label {
            READ | WRITE | ADMIT => 2,
            CLOSE | TAKE_BACK | KIND => 1,
            MAKE | DESCRIBE | DESCRIBE_STREAMS | BUFFER | BUFFER_OF_STREAMS => 0,
            _ => return Outcome::Fails(Error::UnknownOperation, "unknown operation"),
        };
        if words[used..].iter().any(|word| *word != 0) {
            return Outcome::Fails(wrong(0), "a word that is not used");
        }
        let [first, second, ..] = words;
        let is_user = |model: &Self| {
            let stream = model.streams.get(&first);
            stream.is_some_and(|stream| stream.users.contains(&program))
        };
        let answer = match label {
            DESCRIBE => [14, 1, 0, 0],
            DESCRIBE_STREAMS => [5, 3, 0, 0],
            BUFFER | BUFFER_OF_STREAMS => {
                self.with_buffer.insert(program);
                [succeeds(own)[0], 16, 0, 0]
            }
            MAKE => {
                if self.streams_of(program).len() > 62 {
                    return Outcome::Fails(Error::LimitReached, "make: 63 streams");
                }
                if self.pipes.len() == MAX_PIPES {
                    return Outcome::Fails(Error::LimitReached, "make: 128 pipes");
                }
                let [reading, writing, ..] = succeeds(own);
                self.make(program, reading, writing);
                [reading, writing, 0, 0]
            }
            READ | WRITE => {
                return self.transfer(program, label == WRITE, (first, second), data, own);
            }
            CLOSE => {
                if !is_user(self) {
                    return Outcome::Fails(Error::NotFound, "close: not found");
                }
                let stream = self.streams.get_mut(&first).unwrap();
                stream.users.remove(&program);
                [0; 4]
            }
            ADMIT => {
                if second == 0 || second > LAST_PROGRAM || second == program {
                    return Outcome::Fails(wrong(2), "admit: wrong program");
                }
                if !is_user(self) {
                    return Outcome::Fails(Error::NotFound, "admit: not found");
                }
                if self.given(program) >= 256 {
                    return Outcome::Fails(Error::LimitReached, "admit: 256 wait");
                }
                if self.ended.contains(&second) {
                    // "This also succeeds [...]. Then the server keeps nothing."
                    self.count("admit: a program that has ended");
                } else {
                    self.admissions.insert(Admission {
                        giver: program,
                        target: second,
                        stream: first,
                    });
                    self.count("admit");
                }
                [0; 4]
            }
            TAKE_BACK => {
                let before = self.admissions.len();
                self.admissions
                    .retain(|one| (one.giver, one.target) != (program, first));
                if self.admissions.len() < before {
                    self.count("take_back ends something");
                }
                [0; 4]
            }
            _ => {
                if !is_user(self) {
                    return Outcome::Fails(Error::NotFound, "kind: not found");
                }
                let direction = 1 + u64::from(self.streams[&first].writes);
                [3, direction, 0, 0]
            }
        };
        assert_eq!(succeeds(own), answer);
        self.settle(answers);
        Outcome::Succeeds
    }

    /// Adds a new pipe.
    fn make(&mut self, program: u64, reading: u64, writing: u64) {
        self.count("make");
        for (number, writes) in [(reading, false), (writing, true)] {
            assert!(
                number != 0 && self.numbers.insert(number),
                "the number {number} is not new"
            );
            let stream = Stream {
                pipe: reading,
                writes,
                users: BTreeSet::from([program]),
            };
            self.streams.insert(number, stream);
        }
        let pipe = Pipe {
            writing,
            bytes: VecDeque::new(),
            readers: VecDeque::new(),
            writers: VecDeque::new(),
        };
        self.pipes.insert(reading, pipe);
    }

    /// `read` and `write`.
    fn transfer(
        &mut self,
        program: u64,
        writes: bool,
        (number, size): (u64, u64),
        data: &[u8],
        own: Option<&Seen>,
    ) -> Outcome {
        if !self.with_buffer.contains(&program) {
            return Outcome::Fails(Error::NotAllowed, "no buffer");
        }
        if size == 0 || size > BUFFER_SIZE as u64 {
            return Outcome::Fails(wrong(2), "wrong number of bytes");
        }
        let stream = self.streams.get(&number);
        let stream = stream.filter(|stream| stream.users.contains(&program));
        let Some(stream) = stream else {
            return Outcome::Fails(Error::NotFound, "read or write: not found");
        };
        if stream.writes != writes {
            return Outcome::Fails(Error::NotAllowed, "wrong direction");
        }
        let key = stream.pipe;
        let can_wait = self.waiting().len() < 30;
        let is_open = |number: &u64| self.is_open(*number);
        let (has_reader, has_writer) = (is_open(&key), is_open(&self.pipes[&key].writing));
        let pipe = self.pipes.get_mut(&key).unwrap();
        let size = usize::try_from(size).unwrap();
        if writes {
            if !has_reader {
                let error = own.and_then(|seen| seen.result.err());
                assert!(is_own(&error.map_or(Ok(()), Err), NO_READER), "{own:?}");
                self.count("write: no reader");
                return Outcome::Succeeds;
            }
            if pipe.bytes.len() < PIPE_SIZE {
                let taken = one_count(own);
                let room = PIPE_SIZE - pipe.bytes.len();
                assert!((1..=size.min(room)).contains(&taken), "it takes {taken}");
                pipe.bytes.extend(&data[..taken]);
                self.count(if taken < size {
                    "write: takes a part"
                } else {
                    "write: takes all"
                });
                return Outcome::Succeeds;
            }
            if !can_wait {
                return Outcome::Fails(Error::LimitReached, "write: 30 wait");
            }
            pipe.writers.push_back((program, data.to_vec()));
            self.count("write: waits");
        } else {
            if !pipe.bytes.is_empty() {
                take(pipe, size, own.expect("it waits, but there are bytes"));
                self.count("read: bytes");
                return Outcome::Succeeds;
            }
            if !has_writer {
                assert_eq!(one_count(own), 0);
                self.count("read: the end");
                return Outcome::Succeeds;
            }
            if !can_wait {
                return Outcome::Fails(Error::LimitReached, "read: 30 wait");
            }
            pipe.readers.push_back((program, size));
            self.count("read: waits");
        }
        Outcome::Waits
    }

    /// Returns whether a stream has a user, or somebody is admitted to it.
    fn is_open(&self, number: u64) -> bool {
        !self.streams[&number].users.is_empty()
            || self.admissions.iter().any(|one| one.stream == number)
    }

    /// Checks everything that has to happen without a further request: whoever waits for
    /// something that is there now must have an answer.
    fn settle(&mut self, answers: &mut Answers) {
        let keys: Vec<_> = self.pipes.keys().copied().collect();
        for key in keys {
            let writing = self.pipes[&key].writing;
            let (has_reader, has_writer) = (self.is_open(key), self.is_open(writing));
            let mut cases = Vec::new();
            let pipe = self.pipes.get_mut(&key).unwrap();
            if !has_reader {
                pipe.bytes.clear();
                for (program, _) in pipe.writers.drain(..) {
                    let seen = answers.remove(&program);
                    let seen = seen.expect("a writer waits, but nobody can read");
                    assert!(is_own(&seen.result, NO_READER), "{seen:?}");
                    cases.push("a waiting writer hears that there is no reader");
                }
            }
            loop {
                if !pipe.bytes.is_empty()
                    && let Some((program, most)) = pipe.readers.pop_front()
                {
                    let seen = answers.remove(&program);
                    take(pipe, most, &seen.expect("a reader waits next to bytes"));
                    cases.push("a waiting reader gets bytes");
                } else if pipe.bytes.len() < PIPE_SIZE
                    && let Some((program, data)) = pipe.writers.pop_front()
                {
                    let seen = answers.remove(&program);
                    let taken = one_count(Some(&seen.expect("a writer waits next to room")));
                    let room = PIPE_SIZE - pipe.bytes.len();
                    assert!((1..=data.len().min(room)).contains(&taken));
                    pipe.bytes.extend(&data[..taken]);
                    cases.push("a waiting writer gets room");
                } else {
                    break;
                }
            }
            if !has_writer && pipe.bytes.is_empty() {
                for (program, _) in pipe.readers.drain(..) {
                    let seen = answers.remove(&program);
                    let seen = seen.expect("a reader waits, but nobody can write");
                    assert_eq!(one_count(Some(&seen)), 0);
                    cases.push("a waiting reader gets the end");
                }
            }
            if !has_reader && !has_writer {
                self.pipes.remove(&key);
                self.streams.remove(&key);
                self.streams.remove(&writing);
                cases.push("a pipe is gone");
            }
            for case in cases {
                self.count(case);
            }
        }
    }
}

/// What should happen to a request.
#[derive(Clone, Copy, Debug)]
enum Outcome {
    /// It fails with this error. The text names the case.
    Fails(Error, &'static str),
    /// It has an answer, and the model has checked it.
    Succeeds,
    /// It has no answer yet.
    Waits,
}

/// Returns the words of an answer that must be there, without an error.
fn succeeds(seen: Option<&Seen>) -> [u64; 4] {
    let seen = seen.expect("it waits, but there is an answer");
    seen.result.expect("it should succeed")
}

/// Returns the only result of `read` or `write`.
fn one_count(seen: Option<&Seen>) -> usize {
    let [count, rest @ ..] = succeeds(seen);
    assert_eq!(rest, [0; 3]);
    usize::try_from(count).unwrap()
}

/// Takes bytes out of a pipe, as many as a program has got, and compares them.
fn take(pipe: &mut Pipe, most: usize, seen: &Seen) {
    let count = one_count(Some(seen));
    let there = pipe.bytes.len();
    assert!(
        (1..=most.min(there)).contains(&count),
        "{count} bytes, but there are {there}"
    );
    let bytes: Vec<u8> = pipe.bytes.drain(..count).collect();
    assert!(seen.bytes == bytes, "these are not the next bytes");
}
