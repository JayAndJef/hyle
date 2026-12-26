//! Long random sequences: reads, writes and flushes, one after another, while the disk fails, stops
//! and lies, and while clocks and clients end. The model knows what may be in each block, and
//! mostly also whether a request must succeed.

use proptest::prelude::*;
use protocol::Failure;
use protocol::disk::{Answer, DISK_FAILED, Request};
use runtime::root::Mapping;

use crate::paper::Act;
use crate::world::{CLIENT, Computer, Job, Parts, SECOND};

/// How many blocks the disk has.
const BLOCKS: u64 = 24;
/// How many bytes a block has.
const BLOCK: usize = 4_096;

/// Something that happens.
#[derive(Clone, Debug)]
enum Step {
    Read(u64, u64),
    /// The byte makes the new blocks different from all others.
    Write(u64, u64, u8),
    Flush,
    /// How the disk treats the next request.
    Act(Act),
    /// How long the next resets take.
    ResetTakes(u64),
    /// The clock ends after so many microseconds, and another one starts so much later.
    LoseClock(u64, Option<u64>),
    StartClock,
    /// Whether the clock also signals without a reason.
    FalseAlarms(bool),
    /// The client crashes, and another one comes.
    NewClient,
}

pub fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        3 => (0..3 * SECOND).prop_map(Act::Work),
        // Too late, perhaps while the reset is running.
        2 => (5 * SECOND + 200_000..7 * SECOND).prop_map(Act::Work),
        1 => Just(Act::Silent),
        3 => any::<u8>().prop_map(Act::Result),
        2 => (0..70_000_u32).prop_map(Act::Written),
        1 => (1..=u16::MAX).prop_map(Act::Index),
        1 => (1..=u32::MAX).prop_map(Act::First),
        1 => Just(Act::Never),
        1 => Just(Act::Noise),
        2 => Just(Act::Stop),
        1 => Just(Act::Forget),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    let blocks = || (0..BLOCKS).prop_flat_map(|first| (Just(first), 1..=(BLOCKS - first).min(16)));
    prop_oneof![
        8 => blocks().prop_map(|(first, count)| Step::Read(first, count)),
        8 => (blocks(), any::<u8>()).prop_map(|((first, count), seed)| Step::Write(first, count, seed)),
        2 => Just(Step::Flush),
        6 => act().prop_map(Step::Act),
        1 => (0..SECOND).prop_map(Step::ResetTakes),
        2 => (0..4 * SECOND, prop::option::of(0..2 * SECOND))
            .prop_map(|(ends, starts)| Step::LoseClock(ends, starts)),
        2 => Just(Step::StartClock),
        1 => any::<bool>().prop_map(Step::FalseAlarms),
        1 => Just(Step::NewClient),
    ]
}

/// Whether a request must succeed, may, or must not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expected {
    Success,
    Either,
    Failure,
}

/// What this act does to a request with so many bytes of blocks. `0` is for writes and flushes.
fn expected(act: Act, bytes: u32) -> Expected {
    match act {
        Act::Silent | Act::Result(0) => Expected::Success,
        Act::Work(takes) if takes <= 3 * SECOND => Expected::Success,
        // The loss of a clock gives it more time.
        Act::Work(_) => Expected::Either,
        Act::Written(written) if written == bytes || written == bytes + 1 => Expected::Success,
        _ => Expected::Failure,
    }
}

/// The bytes that a block can have. Each of its sectors is from one of them.
type Block = Vec<Vec<u8>>;

struct Model {
    computer: Computer,
    client: u64,
    buffer: Mapping,
    blocks: Vec<Block>,
    /// How many resets had begun when the first block was written after the last `flush`.
    unstored: Option<u32>,
    /// Whether a write has failed since the last `flush`.
    has_failed: bool,
}

impl Model {
    fn new(is_steady: bool) -> Self {
        let parts = Parts::new(24, is_steady, |_| {});
        let blocks = parts
            .world
            .get()
            .disk
            .blocks
            .chunks(BLOCK)
            .map(|block| vec![block.to_vec()])
            .collect();
        let computer = parts.into_computer();
        let buffer = computer.open_buffer(CLIENT).unwrap();
        Self {
            computer,
            client: CLIENT,
            buffer,
            blocks,
            unstored: None,
            has_failed: false,
        }
    }

    /// Carries out a request, and returns whether it has succeeded.
    fn ask(&self, request: Job, bytes: u32) -> bool {
        let act = self.computer.world.get().disk.acts.front().copied();
        let result = self.computer.ask_as(self.client, request);
        let is_right = match act.map_or(Expected::Success, |act| expected(act, bytes)) {
            Expected::Success => result.is_ok(),
            Expected::Either => true,
            Expected::Failure => result.is_err(),
        };
        assert!(is_right, "{act:?} {request:?} {result:?}");
        assert!(self.computer.world.get().disk.acts.is_empty());
        match result {
            Ok(Answer::Finish | Answer::Flush) => true,
            Err(Failure::Error(error)) if error == DISK_FAILED => false,
            other => panic!("{other:?}"),
        }
    }

    fn take(&mut self, step: Step) {
        let world = &self.computer.world;
        let now = world.get().now;
        match step {
            Step::Read(first, count) => {
                let index = usize::try_from(first).unwrap();
                let count_here = usize::try_from(count).unwrap();
                let act = world.get().disk.acts.front().copied();
                let bytes = u32::try_from(count_here * BLOCK).unwrap();
                if !self.ask(Job::Read(first, count), bytes) || act == Some(Act::Result(0)) {
                    // It says that it has read, but has not. Nobody can notice that.
                    return;
                }
                let mut bytes = vec![0; count_here * BLOCK];
                self.buffer.read(0, &mut bytes).unwrap();
                for (block, bytes) in self.blocks[index..].iter_mut().zip(bytes.chunks(BLOCK)) {
                    for (number, sector) in bytes.chunks(512).enumerate() {
                        let place = number * 512..(number + 1) * 512;
                        let is_known = block.iter().any(|block| block[place.clone()] == *sector);
                        assert!(is_known, "nobody has written this");
                    }
                    // From now on, it stays the same.
                    *block = vec![bytes.to_vec()];
                }
            }
            Step::Write(first, count, seed) => {
                let index = usize::try_from(first).unwrap();
                let act = world.get().disk.acts.front().copied();
                let new: Vec<_> = (0..count)
                    .map(|block| vec![seed ^ block as u8; BLOCK])
                    .collect();
                self.buffer.write(0, &new.concat()).unwrap();
                let has_worked = self.ask(Job::Write(first, count), 0);
                self.has_failed |= !has_worked;
                if has_worked {
                    let resets = self.computer.world.get().disk.resets;
                    self.unstored.get_or_insert(resets);
                }
                let is_certain = has_worked && act != Some(Act::Result(0));
                for (block, new) in self.blocks[index..].iter_mut().zip(new) {
                    if is_certain {
                        block.clear();
                    }
                    block.push(new);
                }
            }
            Step::Flush => {
                let resets = world.get().disk.resets;
                let is_lost = self.unstored.take().is_some_and(|before| before != resets);
                if std::mem::take(&mut self.has_failed) || is_lost {
                    // The cache can be lost, also if the disk works again.
                    let result = self.computer.ask_as(self.client, Request::Flush);
                    assert_eq!(result, Err(DISK_FAILED.into()));
                    world.get().disk.acts.clear();
                } else {
                    self.ask(Request::Flush.into(), 0);
                }
            }
            Step::Act(act) => world.get().disk.acts = [act].into(),
            Step::ResetTakes(takes) => world.get().disk.reset_takes = takes,
            Step::LoseClock(ends, starts) => {
                world.get().clock_ends = Some(now + ends);
                world.get().clock_starts = starts.map(|starts| now + ends + starts);
            }
            Step::StartClock => world.start_clock(),
            Step::FalseAlarms(has_some) => world.get().has_false_alarms = has_some,
            Step::NewClient => {
                self.computer.end(self.client);
                // Other numbers are for clocks and the server.
                self.client = if self.client == CLIENT {
                    500
                } else {
                    self.client + 1
                };
                self.buffer = self.computer.open_buffer(self.client).unwrap();
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// The server never hangs, never panics, and never returns bytes that nobody has written.
    /// The paper disk also checks everything that the driver does.
    #[test]
    fn it_does_what_a_simple_model_does(
        is_steady in any::<bool>(),
        steps in prop::collection::vec(step(), 1..60),
    ) {
        let mut model = Model::new(is_steady);
        for step in steps {
            model.take(step);
        }
    }

    /// Whatever the settings and the registers show, the server answers in time.
    #[test]
    fn junk_does_not_stop_the_server(
        changes in prop::collection::vec((0..256_usize, any::<u8>()), 0..8),
        junk in prop::collection::vec(register(), 0..400),
    ) {
        let computer = Computer::with(4, |world| {
            for (place, byte) in changes {
                world.disk.settings[place] = byte;
            }
            world.junk = Some(junk.into());
        });
        let _buffer = computer.open_buffer(CLIENT).unwrap();
        for _ in 0..3 {
            let _ = computer.ask(Job::Read(0, 1));
            let _ = computer.ask(Request::Flush);
        }
    }
}

/// What a register shows. Mostly something that lets the driver go on.
fn register() -> impl Strategy<Value = u32> {
    prop_oneof![6 => Just(0), 4 => Just(0xf), 3 => 0..0x1000_u32, 1 => any::<u32>()]
}
