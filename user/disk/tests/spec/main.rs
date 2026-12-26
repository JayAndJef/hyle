//! Tests of the disk server that come from `docs/spec/disk.md` alone, and from the specification
//! "Virtual I/O Device (VIRTIO) Version 1.2". They were written before their author had read the
//! driver, so that a mistake in reading the pages does not appear twice.
//!
//! They come from the first version of the protocol. Its `read` and `write` are `begin_read` and
//! `begin_write` at place 0 here, with a `finish` behind. What the second version adds is in
//! `tests/server/several.rs`.
//!
//! | File | Has |
//! |---|---|
//! | `layout.rs` | The settings of a virtio disk on paper |
//! | `device.rs` | The disk itself, which watches the driver and can break every rule |
//! | `computer.rs` | Time, signals, the interrupt and the clock |
//! | `requests.rs` | Each request: its answer, its errors, and their order |
//! | `beginnings.rs` | Getting the disk ready, and disks that do not work |
//! | `faults.rs` | What goes wrong with a request, and what happens at the next one |
//! | `waiting.rs` | The 5 seconds, with a clock, without one, and with one that ends |
//! | `random.rs` | Any mix of requests and faults, compared with a model |
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(clippy::expect_used, reason = "a test fails by panicking")]
#![expect(clippy::panic, reason = "a test fails by panicking")]

mod beginnings;
mod computer;
mod device;
mod faults;
mod layout;
mod random;
mod requests;
mod waiting;

use std::cell::RefMut;

use abi::SlotName;
use block_server::{Disk, Patience};
use disk::{DiskServer, Virtio};
use protocol::programs::ClockRate;
use protocol::{Error, Failure, Message, TypedAnswer, TypedRequest};
use runtime::root::Mapping;
use runtime::stand_in::{Network, Node, StandIn};

use computer::{SECOND, Shared, State};
use device::Device;

/// The number of the server as a program.
const SERVER: u64 = 8;
/// The number of the first clock.
const CLOCK: u64 = 4;
/// The number of the file server, which is the client.
const FILES: u64 = 9;

// The labels, as the page lists them.
const DESCRIBE: u64 = 0xd_0000;
const BUFFER: u64 = 0xd_0001;
const SIZE: u64 = 0xd_0010;
const FLUSH: u64 = 0xd_0013;
const READ: u64 = 0xd_0014;
const WRITE: u64 = 0xd_0015;
const FINISH: u64 = 0xd_0016;

// The errors, by their numbers in the protocol.
const UNKNOWN_OPERATION: u64 = 1;
const INVALID_ARGUMENT: u64 = 2;
const NOT_ALLOWED: u64 = 4;
const LIMIT_REACHED: u64 = 6;
const GONE: u64 = 8;
const DISK_FAILED: u64 = 100;
const READ_ONLY: u64 = 101;

/// The size of a block.
const BLOCK: usize = 4_096;
/// How many Pages the buffer has.
const PAGES: u64 = 128;
/// The size of a place in the buffer, in bytes. The tests here use the first one.
const BUFFER_SIZE: usize = 16 * BLOCK;

/// The label and the words of an answer.
type Answer = (u64, [u64; 4]);

/// The answer for success, with these words.
fn success<const N: usize>(words: [u64; N]) -> Answer {
    let mut all = [0; 4];
    all[..N].copy_from_slice(&words);
    (0, all)
}

/// The answer for an error. Word 1 is 0 for all but `InvalidArgument`.
fn failure(error: u64) -> Answer {
    (error, [0; 4])
}

/// `InvalidArgument` with this number in word 1.
fn wrong(word: u64) -> Answer {
    (INVALID_ARGUMENT, [word, 0, 0, 0])
}

/// Any message, and any answer. The stand-in passes both on without looking at them.
#[derive(Debug)]
struct Raw(Message);

impl TypedRequest for Raw {
    type Answer = RawAnswer;

    fn encode(&self) -> Message {
        self.0
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        Ok(Self(*message))
    }
}

struct RawAnswer(Message);

impl TypedAnswer for RawAnswer {
    type Request = Raw;

    fn encode(&self) -> Message {
        self.0
    }

    fn decode(_: &Raw, message: &Message) -> Result<Self, Failure> {
        Ok(Self(*message))
    }
}

/// The calls of the server.
type Calls = Node<'static, 'static>;

/// The server and the computer.
struct World {
    server: StandIn<DiskServer<Shared, Shared, Calls>, 2>,
    computer: Shared,
    /// The buffer of the client.
    buffer: Option<Mapping>,
    /// How long the last request has taken.
    took: u64,
}

/// Puts together what the server needs: the disk, and how to wait for it.
fn parts(
    device: Device,
    has_clock: bool,
) -> (Shared, Disk<Virtio<Shared, Calls>, Shared, Calls>, SlotName) {
    // Everything lives until the test program ends, because the parts name each other.
    let root = Box::leak(Box::new(StandIn::root()));
    let network = Box::leak(Box::new(Network::new(root)));
    let gone = root.notification();
    let computer = Shared::new(device, root, network, gone);
    // Without a clock, nobody can connect to it, but the Notification exists all the same.
    let alarm = if has_clock {
        computer.start_clock(CLOCK)
    } else {
        SlotName::own(1_000_000)
    };
    let calls = network.root(SERVER);
    let rate = ClockRate {
        per_second: SECOND,
        is_steady: true,
    };
    let patience = Patience::new(calls, computer.clone(), rate, SlotName::own(50), alarm);
    let disk = Disk::new(Virtio::new(calls, computer.clone()), patience);
    (computer, disk, gone)
}

impl Drop for World {
    /// Without this, thousands of random cases would use gigabytes.
    fn drop(&mut self) {
        self.computer.give_memory_back();
    }
}

impl World {
    /// Starts the server for this disk, with a clock, and gives the client its buffer.
    fn new(device: Device) -> Self {
        let mut world = Self::without_buffer(device, true);
        world.open_buffer(FILES);
        world
    }

    /// The same without a clock.
    fn without_clock(device: Device) -> Self {
        let mut world = Self::without_buffer(device, false);
        world.open_buffer(FILES);
        world
    }

    /// Only starts the server.
    fn without_buffer(device: Device, has_clock: bool) -> Self {
        let (computer, disk, gone) = parts(device, has_clock);
        let calls = computer.0.network.root(SERVER);
        let server = DiskServer::new(calls, gone, disk).unwrap();
        Self {
            server: StandIn::with_replies(server),
            computer,
            buffer: None,
            took: 0,
        }
    }

    /// Asks for the buffer of a program, and maps it.
    fn open_buffer(&mut self, program: u64) {
        let (label, [number, pages, ..]) = self.ask(program, BUFFER, []);
        assert_eq!((label, pages), (0, PAGES));
        let root = self.computer.0.network.root(program);
        self.buffer = Some(root.map_shared(number, None).unwrap());
    }

    /// Passes on the signals that have come since the last request.
    fn pass_signals_on(&self) {
        self.computer.hear_of_ends();
        let bits = std::mem::take(&mut self.state().bits);
        self.server.signal(bits);
    }

    /// Sends a request and returns the answer.
    fn ask<const N: usize>(&mut self, program: u64, label: u64, words: [u64; N]) -> Answer {
        self.pass_signals_on();
        self.ask_at_once(program, label, words)
    }

    /// The same, but signals from before have not reached the server yet.
    fn ask_at_once<const N: usize>(&mut self, program: u64, label: u64, words: [u64; N]) -> Answer {
        let mut all = [0; 4];
        all[..N].copy_from_slice(&words);
        let mut state = self.state();
        state.start = state.now;
        let start = state.now;
        drop(state);
        let message = Message {
            label,
            words: all,
            capability: None,
        };
        let answer = if (1..1 << 48).contains(&program) {
            let client = self.server.client(program);
            let waiting = client.begin(Raw(message));
            loop {
                if let Some(answer) = waiting.result() {
                    break answer.unwrap().0;
                }
                self.let_something_happen();
            }
        } else {
            // This badge belongs to no program.
            self.server.message(program, message).unwrap()
        };
        let now = self.state().now;
        self.took = now - start;
        assert_eq!(answer.capability, None);
        (answer.label, answer.words)
    }

    /// The server sleeps. Wakes it as soon as there is a signal.
    fn let_something_happen(&self) {
        self.computer.hear_of_ends();
        if self.state().bits == 0 {
            let next = self.computer.next();
            let next = next.expect("the server sleeps, and nothing will ever wake it");
            self.computer.advance(next);
        }
        self.pass_signals_on();
    }

    /// Begins to read or write at place 0, and waits until that has finished. Returns the error
    /// of whichever has failed.
    fn run(&mut self, program: u64, label: u64, words: [u64; 2]) -> Answer {
        let answer = self.ask(program, label, words);
        if answer != success([]) {
            return answer;
        }
        let begin = self.took;
        let answer = self.ask(program, FINISH, [0]);
        self.took += begin;
        answer
    }

    /// Reads blocks as the client, and returns the answer.
    fn read(&mut self, first: u64, count: u64) -> Answer {
        self.run(FILES, READ, [first, count])
    }

    /// Fills the start of the buffer, and writes blocks as the client.
    fn write(&mut self, first: u64, bytes: &[u8]) -> Answer {
        self.fill(bytes);
        let count = u64::try_from(bytes.len() / BLOCK).unwrap();
        self.run(FILES, WRITE, [first, count])
    }

    /// Changes the start of the buffer.
    fn fill(&self, bytes: &[u8]) {
        self.buffer.as_ref().unwrap().write(0, bytes).unwrap();
    }

    /// Returns so many bytes from the start of the buffer.
    fn bytes(&self, count: usize) -> Vec<u8> {
        let mut bytes = vec![0; count];
        self.buffer.as_ref().unwrap().read(0, &mut bytes).unwrap();
        bytes
    }

    /// Returns the computer.
    fn state(&self) -> RefMut<'_, State> {
        self.computer.state()
    }

    /// Lets time pass between two requests.
    fn pass(&self, time: u64) {
        let mut state = self.state();
        state.start = state.now;
        let to = state.now + time;
        drop(state);
        self.computer.advance(to);
    }

    /// Returns what the disk really has in these blocks.
    fn contents(&self, first: usize, count: usize) -> Vec<u8> {
        self.state().device.contents[first * BLOCK..][..count * BLOCK].to_vec()
    }

    /// Checks that the disk works: reads, writes, and stores.
    #[track_caller]
    fn check_works(&mut self) {
        let new: Vec<u8> = (0..2 * BLOCK)
            .map(|place| u8::try_from(place % 253).unwrap())
            .collect();
        assert_eq!(self.write(1, &new), success([]));
        assert_eq!(self.contents(1, 2), new);
        assert_eq!(self.ask(FILES, FLUSH, []), success([]));
        assert_eq!(self.state().device.stored[BLOCK..3 * BLOCK], new);
        self.fill(&[0; BUFFER_SIZE]);
        assert_eq!(self.read(0, 4), success([]));
        assert_eq!(self.bytes(4 * BLOCK), self.contents(0, 4));
    }
}

/// Bytes for a write that differ from everything else on the disk.
fn pattern(blocks: usize, seed: u8) -> Vec<u8> {
    let place = |place: usize| u8::try_from((place * 7 + place / BLOCK) % 256).unwrap();
    (0..blocks * BLOCK).map(|at| place(at) ^ seed).collect()
}

#[test]
fn the_example_of_the_page() {
    // A disk of 1 GiB has the contents of a smaller one here, so blocks are smaller too.
    let mut world = World::new(Device::new(1_000));
    assert_eq!(world.ask(FILES, SIZE, []), success([1_000, 1]));
    let new = pattern(1, 0);
    assert_eq!(world.write(900, &new), success([]));
    assert_eq!(world.ask(FILES, FLUSH, []), success([]));
    assert_eq!(world.state().device.stored[900 * BLOCK..][..BLOCK], new);
    let old = world.contents(0, 1);
    let mut pointer = vec![0; BLOCK];
    pointer[..4].copy_from_slice(&900_u32.to_le_bytes());
    assert_eq!(world.write(0, &pointer), success([]));
    // After a power cut, it is one of the two versions.
    assert_eq!(world.state().device.stored[..BLOCK], old);
    assert_eq!(world.ask(FILES, FLUSH, []), success([]));
    assert_eq!(world.state().device.stored[..BLOCK], pointer);
}
