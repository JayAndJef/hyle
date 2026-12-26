//! Any mix of requests, faults and ends of programs, compared with a model of the disk.
//!
//! The model knows for each block which versions a client can find there. After a write that has
//! worked, that is one. After one that has failed, "each of the blocks can be old, new or a
//! mixture".

use std::collections::BTreeMap;
use std::mem;

use proptest::prelude::*;

use super::computer::{Event, MS};
use super::device::{self, Fault, NEVER};
use super::*;

/// How many blocks the disk has.
const BLOCKS: usize = 24;

/// Something that happens.
#[derive(Clone, Debug)]
enum Step {
    /// A request of the client: the first block, how many, and the pattern to write.
    Read(u64, u64),
    Write(u64, u64, u8),
    Flush,
    Size,
    /// The next requests at the disk go wrong.
    Fault(Fault),
    /// Resets take so long from now on.
    Resets(u64),
    /// The client ends after so long, and another one comes.
    NextClient(u64),
    /// The clock ends after so long, and a new one starts.
    NextClock(u64),
    /// A signal without a reason, after so long.
    Signal(u64, u64),
    /// Nothing happens for a while.
    Pause(u64),
}

fn fault() -> impl Strategy<Value = Fault> {
    let time = 0..7_000_u64;
    prop_oneof![
        3 => time.clone().prop_map(|time| Fault::Takes(time * MS)),
        1 => Just(Fault::Takes(NEVER)),
        3 => (1..=255_u8).prop_map(Fault::Status),
        1 => Just(Fault::Twice),
        1 => time.prop_map(|time| Fault::Again(time * MS)),
        1 => (256..=u32::MAX).prop_map(Fault::Number),
        1 => (-70_000..70_000_i64).prop_map(Fault::Length),
        1 => Just(Fault::Half),
        1 => any::<u16>().prop_map(Fault::Jump),
        1 => Just(Fault::Quiet),
        2 => Just(Fault::Breaks),
        2 => Just(Fault::Forgets),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    let count = prop_oneof![8 => 1..=16_u64, 1 => Just(0), 1 => Just(17), 1 => any::<u64>()];
    let first = prop_oneof![12 => 0..26_u64, 1 => any::<u64>()];
    let time = 0..6_000_u64;
    prop_oneof![
        8 => (first.clone(), count.clone()).prop_map(|(first, count)| Step::Read(first, count)),
        8 => (first, count, any::<u8>())
            .prop_map(|(first, count, seed)| Step::Write(first, count, seed)),
        4 => Just(Step::Flush),
        1 => Just(Step::Size),
        6 => fault().prop_map(Step::Fault),
        1 => (0..4_000_u64).prop_map(|time| Step::Resets(time * MS)),
        1 => time.clone().prop_map(|time| Step::NextClient(time * MS)),
        1 => time.clone().prop_map(|time| Step::NextClock(time * MS)),
        1 => (time.clone(), 0..8_u64).prop_map(|(time, bits)| Step::Signal(time * MS, bits)),
        1 => time.prop_map(|time| Step::Pause(time * MS)),
    ]
}

/// What a client can find in one block.
#[derive(Clone, Debug)]
struct Block {
    /// The versions. Each byte comes from one of them.
    versions: Vec<Vec<u8>>,
}

/// The disk as the page describes it.
struct Model {
    blocks: Vec<Block>,
    /// Blocks for which `write` has been answered since the last `flush`.
    answered: BTreeMap<usize, Vec<u8>>,
    /// Whether every version can come back, because the disk loses its cache in a reset.
    can_go_back: bool,
    is_writable: bool,
    /// The number of the client.
    client: u64,
    /// The number of the clock.
    clock: u64,
}

impl Model {
    fn new(world: &World, is_writable: bool, can_go_back: bool) -> Self {
        let blocks = (0..BLOCKS).map(|number| Block {
            versions: vec![world.contents(number, 1)],
        });
        Self {
            blocks: blocks.collect(),
            answered: BTreeMap::new(),
            can_go_back,
            is_writable,
            client: FILES,
            clock: CLOCK,
        }
    }

    /// Returns the error that a request gets whatever the disk does, and otherwise the blocks.
    fn check(first: u64, count: u64) -> Result<std::ops::Range<usize>, Answer> {
        if !(1..=16).contains(&count) {
            return Err(wrong(2));
        }
        let blocks = u64::try_from(BLOCKS).unwrap();
        let end = first.checked_add(count).filter(|end| *end <= blocks);
        let end = end.ok_or(wrong(1))?;
        Ok(usize::try_from(first).unwrap()..usize::try_from(end).unwrap())
    }

    /// Checks what a read has returned. From then on, this version is the only one.
    fn found(&mut self, number: usize, bytes: &[u8]) {
        let block = &mut self.blocks[number];
        for (place, byte) in bytes.iter().enumerate() {
            let is_known = block.versions.iter().any(|version| version[place] == *byte);
            assert!(is_known, "block {number}, byte {place}: {byte:#x}");
        }
        if !self.can_go_back {
            block.versions = vec![bytes.to_vec()];
        }
    }
}

/// Carries out one step with both, and compares.
fn carry_out(world: &mut World, model: &mut Model, step: Step) {
    let client = model.client;
    match step {
        Step::Read(first, count) => {
            let answer = world.run(client, READ, [first, count]);
            match Model::check(first, count) {
                Err(error) if error == wrong(1) && answer == failure(DISK_FAILED) => {}
                Err(error) => assert_eq!(answer, error),
                Ok(_) if answer == failure(DISK_FAILED) => {}
                Ok(range) => {
                    assert_eq!(answer, success([]));
                    let bytes = world.bytes(range.len() * BLOCK);
                    for (number, bytes) in range.zip(bytes.chunks(BLOCK)) {
                        model.found(number, bytes);
                    }
                }
            }
        }
        Step::Write(first, count, seed) => {
            let new = pattern(16, seed);
            world.fill(&new);
            let answer = world.run(client, WRITE, [first, count]);
            match Model::check(first, count) {
                Err(error) if error == wrong(1) && answer == failure(DISK_FAILED) => {}
                Err(error) => assert_eq!(answer, error),
                Ok(_) if !model.is_writable => {
                    assert!([failure(READ_ONLY), failure(DISK_FAILED)].contains(&answer));
                }
                Ok(range) => {
                    let has_worked = answer == success([]);
                    assert!(has_worked || answer == failure(DISK_FAILED), "{answer:?}");
                    for (number, bytes) in range.zip(new.chunks(BLOCK)) {
                        let versions = &mut model.blocks[number].versions;
                        if has_worked && !model.can_go_back {
                            versions.clear();
                        }
                        versions.push(bytes.to_vec());
                        if has_worked {
                            model.answered.insert(number, bytes.to_vec());
                        } else {
                            // It can be a mixture now.
                            model.answered.remove(&number);
                        }
                    }
                }
            }
        }
        Step::Flush => {
            let answer = world.ask(client, FLUSH, []);
            let answered = mem::take(&mut model.answered);
            if answer != success([]) {
                assert_eq!(answer, failure(DISK_FAILED));
                return;
            }
            let state = world.state();
            let stored = state.device.stored.chunks(BLOCK);
            for (number, bytes) in answered {
                let stored = &state.device.stored[number * BLOCK..][..BLOCK];
                assert!(bytes == stored, "block {number} is not stored");
            }
            for (number, (block, stored)) in model.blocks.iter().zip(stored).enumerate() {
                if let [version] = &block.versions[..] {
                    assert_eq!(version, stored, "block {number} is not stored");
                }
            }
        }
        Step::Size => {
            let blocks = u64::try_from(BLOCKS).unwrap();
            let right = success([blocks, u64::from(model.is_writable)]);
            let answer = world.ask(client, SIZE, []);
            assert!([right, failure(DISK_FAILED)].contains(&answer));
        }
        Step::Fault(fault) => world.state().device.faults.push_back(fault),
        Step::Resets(time) => world.state().device.reset_time = time,
        Step::NextClient(time) => {
            world.computer.plan(time, Event::End(client));
            // It can end in the middle of this request.
            let answer = world.run(client, READ, [0, 1]);
            let answers = [0, DISK_FAILED, GONE, NOT_ALLOWED];
            assert!(answers.contains(&answer.0), "{answer:?}");
            world.pass(time);
            model.client += 1;
            world.open_buffer(model.client);
            assert_eq!(world.bytes(BUFFER_SIZE), vec![0; BUFFER_SIZE]);
        }
        Step::NextClock(time) => {
            // The numbers of clocks are far from those of clients.
            let next = if model.clock == CLOCK {
                1_000_000
            } else {
                model.clock + 1
            };
            world.computer.plan(time, Event::Replace(model.clock, next));
            model.clock = next;
            // Two clocks at once cannot be.
            world.pass(time);
        }
        Step::Signal(time, bits) => world.computer.plan(time, Event::Signal(bits)),
        Step::Pause(time) => world.pass(time),
    }
    assert!(world.took <= 11 * SECOND, "{}", world.took);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(800))]

    #[test]
    fn any_sequence(
        steps in prop::collection::vec(step(), 1..40),
        features in 0..4_u8,
        queue_max in prop::sample::select(vec![4_u16, 16, 256]),
        has_clock in prop::bool::weighted(0.8),
        loses_cache in any::<bool>(),
    ) {
        let mut device = Device::new(BLOCKS);
        let is_writable = features != 3;
        device.offered = device::VERSION_1;
        if features & 1 == 0 {
            device.offered |= device::FLUSH;
        }
        if !is_writable {
            device.offered |= device::READ_ONLY;
        }
        device.queue_max = queue_max;
        // Without a cache, there is nothing to lose.
        device.loses_cache = loses_cache && features & 1 == 0;
        let can_go_back = device.loses_cache;
        let mut world = if has_clock {
            World::new(device)
        } else {
            World::without_clock(device)
        };
        let mut model = Model::new(&world, is_writable, can_go_back);
        for step in steps {
            if !has_clock && matches!(step, Step::NextClock(_)) {
                continue;
            }
            carry_out(&mut world, &mut model, step);
        }
        // Once nothing goes wrong any more, everything works after one more failure at most,
        // and every answered write is there.
        let mut state = world.state();
        state.device.faults.clear();
        state.device.reset_time = 0;
        drop(state);
        world.pass(20 * SECOND);
        let _ = world.run(model.client, READ, [0, 1]);
        for number in 0..BLOCKS {
            let first = u64::try_from(number).unwrap();
            prop_assert_eq!(world.run(model.client, READ, [first, 1]), success([]));
            model.found(number, &world.bytes(BLOCK));
        }
    }

    /// Whatever the message is, the server answers, and the disk on paper finds nothing wrong.
    #[test]
    fn any_message(messages in prop::collection::vec(
        (
            prop::sample::select(vec![1, FILES, 10]),
            prop_oneof![8 => 0xd_0000..0xd_0018_u64, 1 => any::<u64>()],
            prop::array::uniform4(prop_oneof![6 => 0..20_u64, 6 => Just(0), 1 => any::<u64>()]),
        ),
        1..40,
    )) {
        let mut world = World::new(Device::new(BLOCKS));
        for (program, label, words) in messages {
            let (error, words) = world.ask(program, label, words);
            prop_assert!(error == 0 || error != INVALID_ARGUMENT && words == [0; 4]
                || words[0] <= 3 && words[1..] == [0; 3]);
        }
    }
}
