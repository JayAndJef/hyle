//! A server for pipes, and programs that use it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use abi::SlotName;
use pipes::{PipeServer, REPLIES};
use protocol::memory::Limit;
use protocol::{Argument, Error, Failure, Message, ProgramNumber, TypedAnswer, TypedRequest};
use runtime::root::{Mapping, Root};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Pending, StandIn};

/// The number of the server as a program.
pub const SERVER: u64 = 9;
/// The program that makes the pipes in most tests.
pub const SHELL: u64 = 20;

/// The requests, as the tables of the pages have them.
pub const MAKE: u64 = 0xe_0010;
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

/// How many bytes a pipe holds, and also a buffer.
pub const SIZE: u64 = 65_536;
/// How many Pages a pipe takes, and also a buffer.
pub const PAGES: u64 = 16;
/// How many Pages the root program counts for the server itself.
pub const OWN_PAGES: u64 = 80;

/// Nobody can ever read what is written.
pub const NO_READER: u64 = 100;
/// The memory of the server is used up.
pub const FULL: u64 = 101;

/// Returns the error with this number of a word.
pub fn wrong(word: u64) -> Error {
    Error::InvalidArgument(match word {
        0 => Argument::Unused,
        1 => Argument::Word1,
        2 => Argument::Word2,
        5 => Argument::Capability,
        _ => panic!("no request here has a wrong word {word}"),
    })
}

/// Returns an error that only this protocol has.
pub fn own(number: u64) -> Error {
    let message = Message {
        label: number,
        words: [0; 4],
        capability: None,
    };
    Error::decode(&message).unwrap()
}

pub fn number(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

/// Returns `count` bytes in which a piece that is missing, doubled or at another place shows.
pub fn pattern(seed: u64, count: u64) -> Vec<u8> {
    let start = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut state = start | 1;
    let bytes = (0..count).map(|_| {
        // A random number generator of the kind xorshift.
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.to_le_bytes()[7]
    });
    bytes.collect()
}

/// Any message, and the words of its answer.
#[derive(Clone, Copy, Debug)]
pub struct Raw {
    pub label: u64,
    pub words: [u64; 4],
    pub capability: Option<SlotName>,
}

/// All words of an answer that reports success.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Words(pub [u64; 4]);

impl TypedRequest for Raw {
    type Answer = Words;

    fn encode(&self) -> Message {
        Message {
            label: self.label,
            words: self.words,
            capability: self.capability,
        }
    }

    fn decode(_: &Message) -> Result<Self, Error> {
        panic!("only a server needs this");
    }
}

impl TypedAnswer for Words {
    type Request = Raw;

    fn encode(&self) -> Message {
        Message::success(self.0)
    }

    fn decode(_: &Raw, message: &Message) -> Result<Self, Failure> {
        assert_eq!(message.capability, None);
        message.results().map(Self)
    }
}

/// The server under test. It is a client of the root program on paper.
pub type Server<'r> = PipeServer<Client<'r, RootStandIn>>;

/// The server with all that it needs.
pub struct World<'r> {
    pub root: &'r StandIn<RootStandIn>,
    pub server: StandIn<Server<'r>, REPLIES>,
    /// The buffers of the programs, by their numbers. Each program can map its own only once.
    buffers: RefCell<BTreeMap<u64, Rc<Mapping>>>,
}

impl<'r> World<'r> {
    /// Starts a server with enough memory for everything.
    pub fn new(root: &'r StandIn<RootStandIn>) -> Self {
        Self::with_limit(root, 10_000)
    }

    /// Starts a server that can have so many Pages.
    pub fn with_limit(root: &'r StandIn<RootStandIn>, pages: u64) -> Self {
        let limit = Limit::new(pages).unwrap();
        root.server().set_limit(number(SERVER), limit);
        let calls = Root::with_calls(root.client(SERVER));
        let server = PipeServer::new(calls, root.notification()).unwrap();
        Self {
            root,
            server: StandIn::with_replies(server),
            buffers: RefCell::default(),
        }
    }

    /// Returns a program that the server need not know, and that `init` has created.
    pub fn program(&self, number: u64) -> Program<'_, 'r> {
        self.program_of(1, number)
    }

    /// Returns a program that `creator` has created.
    pub fn program_of(&self, creator: u64, program: u64) -> Program<'_, 'r> {
        let mut root = self.root.server();
        root.set_creator(number(program), number(creator));
        drop(root);
        Program {
            world: self,
            client: self.server.client(program),
            number: program,
        }
    }

    /// Returns the program that makes the pipes.
    pub fn shell(&self) -> Program<'_, 'r> {
        self.program(SHELL)
    }

    /// Returns a tool that `by` has created and admitted to these streams.
    pub fn tool(&self, by: &Program<'_, '_>, tool: u64, streams: &[u64]) -> Program<'_, 'r> {
        let program = self.program_of(by.number, tool);
        for stream in streams {
            assert_eq!(by.let_in(*stream, tool), Ok(()));
        }
        program
    }

    /// Makes a pipe with the shell, and returns programs that use only one of its ends each:
    /// `readers` with the numbers from 31 on, and `writers` with those from 131 on.
    pub fn pipe(&self, readers: u64, writers: u64) -> Pipe<'_, 'r> {
        let shell = self.shell();
        let (reading, writing) = shell.make().unwrap();
        let tools = |first: u64, count, stream| {
            let numbers = first..first + count;
            let tools = numbers.map(|tool| {
                let tool = self.tool(&shell, tool, &[stream]);
                // It uses its admission.
                assert!(tool.uses(stream));
                tool
            });
            tools.collect()
        };
        let pipe = Pipe {
            reading,
            writing,
            readers: tools(31, readers, reading),
            writers: tools(131, writers, writing),
        };
        shell.close(reading).unwrap();
        shell.close(writing).unwrap();
        pipe
    }

    /// Ends a program without a signal for the server.
    pub fn end_silently(&self, program: u64) {
        self.server.client(program).end();
        self.root.end(program);
    }

    /// Lets the server hear of all programs that have ended.
    pub fn tell(&self) {
        self.server.signal(1);
    }

    /// Ends a program, and lets the server hear of it.
    pub fn end(&self, program: u64) {
        self.end_silently(program);
        self.tell();
    }

    /// Returns how many Pages the server has for pipes and buffers.
    pub fn used(&self) -> u64 {
        let root = Root::with_calls(self.root.client(SERVER));
        root.usage().unwrap().used - OWN_PAGES
    }
}

/// A pipe, and who uses it.
pub struct Pipe<'w, 'r> {
    pub reading: u64,
    pub writing: u64,
    pub readers: Vec<Program<'w, 'r>>,
    pub writers: Vec<Program<'w, 'r>>,
}

/// A request that can wait.
pub type Request<'w, 'r> = Pending<'w, Server<'r>, Raw, REPLIES>;

/// Returns the words of an answer, or `None` as long as the program waits.
pub fn answer(request: &Request<'_, '_>) -> Option<Result<[u64; 4], Error>> {
    Some(match request.result()? {
        Ok(Words(words)) => Ok(words),
        Err(Failure::Error(error)) => Err(error),
        Err(other) => panic!("the answer breaks the protocol: {other:?}"),
    })
}

/// Returns the number that `read` and `write` answer.
pub fn count(request: &Request<'_, '_>) -> Option<Result<u64, Error>> {
    answer(request).map(|answer| {
        answer.map(|[count, rest @ ..]| {
            assert_eq!(rest, [0; 3]);
            count
        })
    })
}

/// A program that uses the server.
pub struct Program<'w, 'r> {
    world: &'w World<'r>,
    pub client: Client<'w, Server<'r>, REPLIES>,
    pub number: u64,
}

impl<'w, 'r> Program<'w, 'r> {
    /// Sends a request with these words, and zeros behind them.
    pub fn begin(&self, label: u64, words: &[u64]) -> Request<'w, 'r> {
        self.begin_with(label, words, None)
    }

    /// Does the same, with a capability.
    pub fn begin_with(
        &self,
        label: u64,
        words: &[u64],
        capability: Option<SlotName>,
    ) -> Request<'w, 'r> {
        let mut all = [0; 4];
        all[..words.len()].copy_from_slice(words);
        self.client.begin(Raw {
            label,
            words: all,
            capability,
        })
    }

    /// Does the same with one that must be answered at once.
    pub fn ask(&self, label: u64, words: &[u64]) -> Result<[u64; 4], Error> {
        answer(&self.begin(label, words)).expect("the program waits")
    }

    /// Sends a request whose answer has no results.
    fn tell(&self, label: u64, words: &[u64]) -> Result<(), Error> {
        self.ask(label, words)
            .map(|words| assert_eq!(words, [0; 4]))
    }

    /// Returns the stream for reading and the one for writing.
    pub fn make(&self) -> Result<(u64, u64), Error> {
        self.ask(MAKE, &[]).map(|[reading, writing, rest @ ..]| {
            assert_eq!(rest, [0; 2]);
            (reading, writing)
        })
    }

    pub fn close(&self, stream: u64) -> Result<(), Error> {
        self.tell(CLOSE, &[stream])
    }

    pub fn let_in(&self, stream: u64, program: u64) -> Result<(), Error> {
        self.tell(ADMIT, &[stream, program])
    }

    pub fn take_back(&self, program: u64) {
        assert_eq!(self.tell(TAKE_BACK, &[program]), Ok(()));
    }

    /// Returns whether it is a user of a stream.
    pub fn uses(&self, stream: u64) -> bool {
        match self.ask(KIND, &[stream]) {
            // Its answer has no number for a pipe.
            Ok([3, 1 | 2, 0, 0]) => true,
            Err(Error::NotFound) => false,
            other => panic!("a wrong answer to `kind`: {other:?}"),
        }
    }

    /// Calls `listen` of the streams with a new Notification, and returns it.
    pub fn listen(&self) -> SlotName {
        let notification = self.world.server.notification();
        let request = self.begin_with(LISTEN, &[], Some(notification));
        assert_eq!(answer(&request), Some(Ok([0; 4])));
        notification
    }

    /// Returns its buffer, and asks for it the first time.
    pub fn buffer(&self) -> Rc<Mapping> {
        let mut buffers = self.world.buffers.borrow_mut();
        let buffer = buffers.entry(self.number);
        Rc::clone(buffer.or_insert_with(|| {
            let [share, pages, rest @ ..] = self.ask(0xe_0001, &[]).unwrap();
            assert_eq!((pages, rest), (PAGES, [0; 2]));
            let root = Root::with_calls(self.world.root.client(self.number));
            Rc::new(root.map_shared(share, None).unwrap())
        }))
    }

    /// Sends a request to write what is in the buffer.
    pub fn write_buffer(&self, stream: u64, count: u64) -> Request<'w, 'r> {
        self.buffer();
        self.begin(WRITE, &[stream, count])
    }

    /// Sends a request to write.
    pub fn write(&self, stream: u64, bytes: &[u8]) -> Request<'w, 'r> {
        self.buffer().write(0, bytes).unwrap();
        self.write_buffer(stream, bytes.len() as u64)
    }

    /// Writes bytes for which there is room.
    pub fn put(&self, stream: u64, bytes: &[u8]) {
        let request = self.write(stream, bytes);
        assert_eq!(count(&request), Some(Ok(bytes.len() as u64)));
    }

    /// Sends a request to read.
    pub fn read(&self, stream: u64, most: u64) -> Request<'w, 'r> {
        self.buffer();
        self.begin(READ, &[stream, most])
    }

    /// Returns the first bytes of the buffer.
    pub fn first(&self, count: u64) -> Vec<u8> {
        let mut bytes = vec![0; usize::try_from(count).unwrap()];
        self.buffer().read(0, &mut bytes).unwrap();
        bytes
    }

    /// Returns what a request to read has brought. It must have an answer.
    pub fn bytes(&self, request: &Request<'_, '_>) -> Result<Vec<u8>, Error> {
        let count = count(request).expect("the program waits")?;
        Ok(self.first(count))
    }

    /// Reads bytes that are there, or the end.
    pub fn get(&self, stream: u64, most: u64) -> Vec<u8> {
        self.bytes(&self.read(stream, most)).unwrap()
    }
}
