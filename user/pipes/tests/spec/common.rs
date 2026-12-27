//! The server with its stand-ins, and programs that send it requests.
#![expect(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

use abi::SlotName;
use pipes::{PipeServer, REPLIES};
use protocol::memory::Limit;
use protocol::{Argument, Error, Failure, Message, ProgramNumber, TypedAnswer, TypedRequest};
use runtime::root::{Mapping, Root};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Pending, StandIn};

/// The number of the server as a program.
pub const SERVER: u64 = 7;

/// The size of the buffer in bytes.
pub const BUFFER_SIZE: usize = 16 * 4_096;

/// How many bytes a pipe holds.
pub const PIPE_SIZE: usize = 65_536;

/// How many pipes there can be.
pub const MAX_PIPES: usize = 128;

/// How many programs can wait together.
pub const MAX_WAITING: u64 = 30;

/// The largest number that a program can have.
pub const LAST_PROGRAM: u64 = (1 << 48) - 1;

// The labels of the requests, as the pages list them.
pub const DESCRIBE_STREAMS: u64 = 0x5_0000;
pub const BUFFER_OF_STREAMS: u64 = 0x5_0001;
pub const READ: u64 = 0x5_0010;
pub const WRITE: u64 = 0x5_0011;
pub const CLOSE: u64 = 0x5_0012;
pub const ADMIT: u64 = 0x5_0013;
pub const TAKE_BACK: u64 = 0x5_0014;
pub const KIND: u64 = 0x5_0015;
pub const READ_NOW: u64 = 0x5_0016;
pub const WRITE_NOW: u64 = 0x5_0017;
pub const READY: u64 = 0x5_0018;
pub const LISTEN: u64 = 0x5_0019;
pub const DESCRIBE: u64 = 0xe_0000;
pub const BUFFER: u64 = 0xe_0001;
pub const MAKE: u64 = 0xe_0010;

/// The number of the error `NoReader`.
pub const NO_READER: u64 = 100;
/// The number of the error `Full`.
pub const FULL: u64 = 101;

/// What a request returns: all four words, or the error.
pub type Words = Result<[u64; 4], Error>;

/// Returns `InvalidArgument` with this number in word 1.
pub fn wrong(word: u64) -> Error {
    Error::InvalidArgument(Argument::from_number(word).unwrap())
}

/// Returns whether this is an error of the protocol with this number, with zeros behind it.
pub fn is_own<T>(result: &Result<T, Error>, number: u64) -> bool {
    matches!(result, Err(error) if error.encode().label == number)
}

/// Returns bytes that differ from place to place, and from one `start` to the next.
pub fn pattern(start: u32, count: usize) -> Vec<u8> {
    let mut state = start.wrapping_mul(0x9e37_79b9) | 1;
    let mut bytes = Vec::with_capacity(count);
    for _ in 0..count {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        bytes.push(state.to_le_bytes()[1]);
    }
    bytes
}

/// A request as bare numbers, so that nothing of the crate `protocol` can hide a mistake.
#[derive(Clone, Copy, Debug)]
pub struct Raw(Message);

/// The words of an answer without an error.
#[derive(Clone, Copy, Debug)]
pub struct RawAnswer([u64; 4]);

impl TypedRequest for Raw {
    type Answer = RawAnswer;

    fn encode(&self) -> Message {
        self.0
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        Ok(Self(*message))
    }
}

impl TypedAnswer for RawAnswer {
    type Request = Raw;

    fn encode(&self) -> Message {
        Message::success(self.0)
    }

    fn decode(_: &Raw, message: &Message) -> Result<Self, Failure> {
        if message.label == 0 {
            Ok(Self(message.words))
        } else {
            // `None` if the words are not those of the error.
            Err(Error::decode(message).map_or(Failure::Malformed, Failure::Error))
        }
    }
}

/// The server in its loop.
type Server<'a> = StandIn<PipeServer<Client<'a, RootStandIn>>, REPLIES>;

/// The server and the root program.
pub struct World<'a> {
    pub root: &'a StandIn<RootStandIn>,
    pub server: Server<'a>,
}

impl<'a> World<'a> {
    /// Starts the server.
    pub fn new(root: &'a StandIn<RootStandIn>) -> Self {
        let calls = Root::with_calls(root.client(SERVER));
        let server = PipeServer::new(calls, root.notification()).unwrap();
        Self {
            root,
            server: StandIn::<_, REPLIES>::with_replies(server),
        }
    }

    /// Returns a program that has no buffer yet. It must not have ended.
    pub fn new_program(&self, number: u64, creator: u64) -> Program<'_, 'a> {
        if number != 1 {
            let [program, creator] = [number, creator].map(|n| ProgramNumber::new(n).unwrap());
            self.root.server().set_creator(program, creator);
        }
        Program {
            world: self,
            number,
            buffer: None,
        }
    }

    /// Returns a program that has its buffer.
    pub fn program(&self, number: u64, creator: u64) -> Program<'_, 'a> {
        let mut program = self.new_program(number, creator);
        program.open_buffer();
        program
    }

    /// Returns a program that `by` has created and let into these streams, with its buffer. So
    /// it is a user of them.
    pub fn child(&self, number: u64, by: &Program<'_, 'a>, streams: &[u64]) -> Program<'_, 'a> {
        let mut program = self.new_program(number, by.number);
        for stream in streams {
            by.let_in(*stream, number).unwrap();
        }
        program.open_buffer();
        program
    }

    /// Returns a pipe with one program at each end: a reader, a writer, and the two streams.
    /// Nobody else uses the pipe. The programs get the numbers `first`, for the one that makes
    /// the pipe, and the two that follow.
    pub fn pipe(&self, first: u64) -> (Program<'_, 'a>, Program<'_, 'a>, u64, u64) {
        let maker = self.new_program(first, 1);
        let (reading, writing) = maker.make().unwrap();
        let reader = self.child(first + 1, &maker, &[reading]);
        let writer = self.child(first + 2, &maker, &[writing]);
        maker.close(reading).unwrap();
        maker.close(writing).unwrap();
        (reader, writer, reading, writing)
    }

    /// Lets a program make so many streams, which must be an even number. Returns them, the
    /// one for reading first.
    pub fn many_streams(&self, maker: &Program<'_, 'a>, count: usize) -> Vec<u64> {
        let mut streams = Vec::new();
        while streams.len() < count {
            let (reading, writing) = maker.make().unwrap();
            streams.extend([reading, writing]);
        }
        streams
    }

    /// Ends a program. The server has not heard of it yet.
    pub fn end_silently(&self, number: u64) {
        self.server.client(number).end();
        self.root.end(number);
    }

    /// Tells the server that programs have ended.
    pub fn announce(&self) {
        self.server.signal(1);
    }

    /// Ends a program, and lets the server hear of it.
    pub fn end(&self, number: u64) {
        self.end_silently(number);
        self.announce();
    }

    /// Lets the root program refuse the server every further Page.
    pub fn take_memory(&self) {
        let root = Root::with_calls(self.root.client(SERVER));
        let used = root.usage().unwrap().used;
        self.set_limit(used);
    }

    /// Sets how many Pages the server can have.
    pub fn set_limit(&self, pages: u64) {
        let server = ProgramNumber::new(SERVER).unwrap();
        let limit = Limit::new(pages).unwrap();
        self.root.server().set_limit(server, limit);
    }

    /// Returns how many more pipes there can be. It tries it with programs from `first` on,
    /// which end afterwards.
    pub fn free_pipes(&self, first: u64) -> usize {
        let mut count = 0;
        let mut last = first;
        'all: loop {
            let program = self.new_program(last, 1);
            for _ in 0..16 {
                match program.make() {
                    Ok(_) => count += 1,
                    Err(error) => {
                        assert_eq!(error, Error::LimitReached);
                        break 'all;
                    }
                }
            }
            last += 1;
        }
        for number in first..=last {
            self.end_silently(number);
        }
        self.announce();
        count
    }
}

/// A request that may have to wait for its answer.
pub struct Waiter<'w, 'a> {
    pending: Pending<'w, PipeServer<Client<'a, RootStandIn>>, Raw, REPLIES>,
}

impl Waiter<'_, '_> {
    /// Returns the answer, or `None` as long as the program waits.
    pub fn result(&self) -> Option<Words> {
        Some(match self.pending.result()? {
            Ok(RawAnswer(words)) => Ok(words),
            Err(Failure::Error(error)) => Err(error),
            Err(Failure::Malformed) => panic!("the answer breaks the rules of the protocol"),
        })
    }

    pub fn is_waiting(&self) -> bool {
        self.result().is_none()
    }

    /// Returns the only result of an answer that has come. The other words must be 0.
    pub fn count(&self) -> Result<usize, Error> {
        let [count, rest @ ..] = self.result().expect("the request still waits")?;
        assert_eq!(rest, [0; 3]);
        Ok(usize::try_from(count).unwrap())
    }
}

/// A program that uses the server.
pub struct Program<'w, 'a> {
    world: &'w World<'a>,
    pub number: u64,
    /// What it has mapped.
    buffer: Option<Mapping>,
}

impl<'w, 'a> Program<'w, 'a> {
    /// Asks for the buffer and maps it.
    pub fn open_buffer(&mut self) {
        let [share, pages, rest @ ..] = self.ask(BUFFER, &[]).unwrap();
        assert_eq!((pages, rest), (16, [0; 2]));
        self.map(share);
    }

    /// Maps the buffer with this number.
    pub fn map(&mut self, share: u64) {
        let root = Root::with_calls(self.world.root.client(self.number));
        self.buffer = Some(root.map_shared(share, None).unwrap());
    }

    /// Sends a request with these words, and zeros behind them.
    pub fn begin(&self, label: u64, words: &[u64]) -> Waiter<'w, 'a> {
        let mut all = [0; 4];
        all[..words.len()].copy_from_slice(words);
        let request = Raw(Message {
            label,
            words: all,
            capability: None,
        });
        Waiter {
            pending: self.world.server.client(self.number).begin(request),
        }
    }

    /// Calls `listen` with a new Notification, and returns it.
    pub fn listen(&self) -> SlotName {
        let notification = self.world.server.notification();
        assert_eq!(self.listen_at(Some(notification)), Ok([0; 4]));
        notification
    }

    /// Calls `listen` with this capability.
    pub fn listen_at(&self, capability: Option<SlotName>) -> Words {
        let request = Raw(Message {
            label: LISTEN,
            words: [0; 4],
            capability,
        });
        let pending = self.world.server.client(self.number).begin(request);
        let result = Waiter { pending }.result();
        result.expect("`listen` never waits")
    }

    /// Reads without waiting. The answer can be `NotYet`.
    pub fn read_now(&self, stream: u64, most: usize) -> Result<Vec<u8>, Error> {
        let [count, 0, 0, 0] = self.ask(READ_NOW, &[stream, most as u64])? else {
            panic!("words that are not used");
        };
        let bytes = self.get(usize::try_from(count).unwrap());
        assert!(bytes.len() <= most);
        Ok(bytes)
    }

    /// Writes without waiting. Returns how many bytes the server has taken, at least one.
    pub fn write_now(&self, stream: u64, bytes: &[u8]) -> Result<usize, Error> {
        let count = self.put(bytes);
        let [taken, 0, 0, 0] = self.ask(WRITE_NOW, &[stream, count])? else {
            panic!("words that are not used");
        };
        let taken = usize::try_from(taken).unwrap();
        assert!((1..=bytes.len()).contains(&taken));
        Ok(taken)
    }

    /// Returns the two words that `ready` answers.
    pub fn ready(&self, stream: u64, direction: u64) -> Result<(u64, u64), Error> {
        let [ready, is_gone, 0, 0] = self.ask(READY, &[stream, direction])? else {
            panic!("words that are not used");
        };
        Ok((ready, is_gone))
    }

    /// Sends a request that must not wait. Returns all four words of the answer.
    pub fn ask(&self, label: u64, words: &[u64]) -> Words {
        let result = self.begin(label, words).result();
        result.expect("the request waits, but should not")
    }

    /// Sends a request whose answer has no results.
    pub fn tell(&self, label: u64, words: &[u64]) -> Result<(), Error> {
        self.ask(label, words)
            .map(|words| assert_eq!(words, [0; 4]))
    }

    /// Writes to the start of the buffer. Returns how many bytes that are. Without a buffer, it
    /// only counts.
    pub fn put(&self, bytes: &[u8]) -> u64 {
        if let Some(buffer) = &self.buffer {
            buffer.write(0, bytes).unwrap();
        }
        bytes.len() as u64
    }

    /// Copies the first bytes out of the buffer.
    pub fn get(&self, count: usize) -> Vec<u8> {
        let mut bytes = vec![0; count];
        self.buffer.as_ref().unwrap().read(0, &mut bytes).unwrap();
        bytes
    }

    /// Makes a pipe. Returns the stream for reading and the one for writing.
    pub fn make(&self) -> Result<(u64, u64), Error> {
        let [reading, writing, rest @ ..] = self.ask(MAKE, &[])?;
        assert_eq!(rest, [0; 2]);
        Ok((reading, writing))
    }

    /// Begins to read. The request can wait.
    pub fn begin_read(&self, stream: u64, most: usize) -> Waiter<'w, 'a> {
        self.begin(READ, &[stream, most as u64])
    }

    /// Returns the bytes that a request to read has brought.
    pub fn bytes(&self, read: &Waiter<'w, 'a>) -> Result<Vec<u8>, Error> {
        read.count().map(|count| self.get(count))
    }

    /// Reads without waiting. There can be fewer bytes than `most`.
    pub fn read(&self, stream: u64, most: usize) -> Result<Vec<u8>, Error> {
        let read = self.begin_read(stream, most);
        let bytes = self.bytes(&read)?;
        assert!(bytes.len() <= most);
        Ok(bytes)
    }

    /// Reads until there are so many bytes. No request may wait or return the end.
    pub fn read_exactly(&self, stream: u64, count: usize) -> Vec<u8> {
        let mut all = Vec::new();
        while all.len() < count {
            let most = (count - all.len()).min(BUFFER_SIZE);
            let part = self.read(stream, most).unwrap();
            assert!(!part.is_empty(), "the end comes too early");
            all.extend(part);
        }
        all
    }

    /// Begins to write. The request can wait.
    pub fn begin_write(&self, stream: u64, bytes: &[u8]) -> Waiter<'w, 'a> {
        let count = self.put(bytes);
        self.begin(WRITE, &[stream, count])
    }

    /// Writes without waiting. Returns how many bytes the server has taken. There can be fewer
    /// than all.
    pub fn write(&self, stream: u64, bytes: &[u8]) -> Result<usize, Error> {
        let taken = self.begin_write(stream, bytes).count()?;
        assert!((1..=bytes.len()).contains(&taken));
        Ok(taken)
    }

    /// Writes everything. No request may wait.
    pub fn write_all(&self, stream: u64, bytes: &[u8]) {
        let mut done = 0;
        while done < bytes.len() {
            let end = bytes.len().min(done + BUFFER_SIZE);
            done += self.write(stream, &bytes[done..end]).unwrap();
        }
    }

    pub fn close(&self, stream: u64) -> Result<(), Error> {
        self.tell(CLOSE, &[stream])
    }

    /// Admits a program to a stream.
    pub fn let_in(&self, stream: u64, program: u64) -> Result<(), Error> {
        self.tell(ADMIT, &[stream, program])
    }

    pub fn take_back(&self, program: u64) -> Result<(), Error> {
        self.tell(TAKE_BACK, &[program])
    }

    /// Returns 1 for a stream for reading, and 2 for one for writing.
    pub fn direction(&self, stream: u64) -> Result<u64, Error> {
        let [kind, direction, rest @ ..] = self.ask(KIND, &[stream])?;
        assert_eq!((kind, rest), (3, [0; 2]));
        Ok(direction)
    }

    /// Returns whether the program uses the stream.
    pub fn uses(&self, stream: u64) -> bool {
        match self.direction(stream) {
            Ok(_) => true,
            Err(error) => {
                assert_eq!(error, Error::NotFound);
                false
            }
        }
    }

    /// Sends a request that has nothing to do with any stream.
    pub fn say_hello(&self) {
        assert_eq!(self.ask(DESCRIBE, &[]), Ok([14, 1, 0, 0]));
    }
}
