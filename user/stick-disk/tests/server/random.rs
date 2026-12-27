//! Many requests with many faults, against a model of what must be stored.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use proptest::collection::{btree_map, vec};
use proptest::prelude::*;
use protocol::disk::{Answer, Request};

use super::paper::{Cache, Misstep, Wrong};
use super::world::{SERVED, World, block, home, run};

/// How many blocks the test uses.
const FEW: u64 = 6;

#[derive(Clone, Debug)]
enum Step {
    Write {
        block: u64,
        place: u64,
        byte: u8,
    },
    Read {
        block: u64,
        place: u64,
    },
    Finish(u64),
    Flush,
    Sleep(u64),
    /// Another file server carries out the next steps.
    End(Moment),
}

/// When the file server ends.
#[derive(Clone, Copy, Debug)]
enum Moment {
    /// So many milliseconds after its start.
    After(u64),
    /// Right before the answer to a `flush`.
    AtFlush,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (0..FEW, 0..4_u64, 1..=u8::MAX)
            .prop_map(|(block, place, byte)| Step::Write { block, place, byte }),
        1 => (0..FEW, 0..4_u64).prop_map(|(block, place)| Step::Read { block, place }),
        3 => (0..4_u64).prop_map(Step::Finish),
        2 => Just(Step::Flush),
        1 => (0..50_u64).prop_map(Step::Sleep),
        1 => prop_oneof![(0..600_u64).prop_map(Moment::After), Just(Moment::AtFlush)]
            .prop_map(Step::End),
    ]
}

fn misstep() -> impl Strategy<Value = Misstep> {
    prop_oneof![
        Just(Misstep::Refuses),
        Just(Misstep::Line),
        Just(Misstep::TooLong),
        (0..600_usize).prop_map(Misstep::Short),
        (0..600_usize).prop_map(Misstep::ShortSecretly),
        Just(Misstep::Status(Wrong::Number)),
        Just(Misstep::Status(Wrong::Code(2))),
    ]
}

/// How a stick refuses a command: the form, the sense key and the code.
fn reason() -> impl Strategy<Value = (u8, u8, u8)> {
    prop_oneof![
        Just((0x70, 6, 0x29)),
        Just((0x70, 6, 0x2a)),
        Just((0x70, 2, 0x04)),
        Just((0x71, 3, 0x0c)),
        Just((0x73, 3, 0x0c)),
    ]
}

/// What the file servers know.
#[derive(Default)]
struct Model {
    /// What each block holds, as far as it was written with success.
    blocks: BTreeMap<u64, u8>,
    /// The block of a write that has begun or not. Nobody knows that if the file server ends.
    begins: Option<u64>,
}

/// Lets the present file server carry out the steps until its end, and the next one those after it.
fn add_steps(world: &mut World, mut steps: VecDeque<Step>, model: Rc<RefCell<Model>>) {
    while let Some(step) = steps.pop_front() {
        let files = world.files();
        let own = Rc::clone(&model);
        match step {
            Step::Write { block, place, byte } => {
                files.then(move |_| own.borrow_mut().begins = Some(block));
                files.write(block, 1, place, byte);
                let own = Rc::clone(&model);
                files.then(move |world| {
                    let mut model = own.borrow_mut();
                    model.begins = None;
                    if world.files().answers().last() == Some(&Ok(Answer::BeginWrite)) {
                        model.blocks.insert(block, byte);
                    }
                });
            }
            Step::Read { block, place } => files.read(block, 1, place),
            Step::Finish(place) => files.finish(place),
            Step::Sleep(time) => files.sleep(time),
            Step::Flush => {
                files.ask(Request::Flush);
                files.then(move |world| own.borrow_mut().check(world));
            }
            Step::End(moment) => {
                let end = move |world: &mut World| {
                    let mut now = own.borrow_mut();
                    if let Some(block) = now.begins.take() {
                        now.blocks.remove(&block);
                    }
                    drop(now);
                    world.next_files();
                    add_steps(world, steps, own);
                };
                match moment {
                    Moment::After(time) => world.later(time, end),
                    Moment::AtFlush => world.at_flush(end),
                }
                return;
            }
        }
    }
}

impl Model {
    /// Compares the blocks after a `flush`.
    fn check(&mut self, world: &mut World) {
        match world.after_flush() {
            // Nobody knows what these blocks hold.
            None => self.blocks.clear(),
            Some(contents) => {
                for (number, byte) in &self.blocks {
                    assert!(block(&contents, *number) == [*byte; 4_096]);
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1000, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn whatever_flush_reports_is_stored(
        steps in vec(step(), 1..50),
        missteps in btree_map(60..260_usize, misstep(), 0..5),
        reasons in btree_map(12..70_usize, reason(), 0..4),
        cache in prop_oneof![3 => Just(Cache::Stores), 1 => Just(Cache::Hangs), 1 => Just(Cache::Unknown)],
        delay in 0..30_u64,
    ) {
        let world = World::with(home());
        let model = Rc::new(RefCell::new(Model::default()));
        {
            let mut world = world.borrow_mut();
            world.driver().delay = delay;
            world.driver().device(1).loses_cache = true;
            let stick = world.stick();
            stick.cache = cache;
            let files = world.files();
            files.then(move |world| {
                // The numbers count from the start, and a part of them is over by now.
                let stick = world.stick();
                let (orders, commands) = (stick.orders, stick.commands.len());
                stick.missteps = missteps.into_iter().map(|(at, what)| (at + orders - 60, what)).collect();
                for (at, (form, key, code)) in reasons {
                    let command = at + commands - 12;
                    stick.reasons_at.insert(command, (key, code));
                    stick.forms_at.insert(command, form);
                }
            });
            add_steps(&mut world, steps.into(), model);
        }
        prop_assert_eq!(run(&world), SERVED);
        prop_assert!(world.borrow().log.len() <= 3);
    }
}

/// Whatever the stick answers, no write leaves the partition, and nobody waits for too long. File
/// servers end and come back meanwhile.
#[test]
fn junk_does_no_harm() {
    let mut served = 0;
    for seed in 1..2_000_u64 {
        let world = World::with(home());
        {
            let mut world = world.borrow_mut();
            let junk = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
            if seed % 2 == 0 {
                world.stick().junk = Some(junk);
            }
            world.driver().delay = seed % 50;
            let files = world.files();
            files.then(move |world| world.stick().junk = Some(junk));
            for round in 0..6 {
                files.write(round, 1, round, 1);
                files.read(round, 2, round + 1);
                files.finish(round + 1);
                files.finish(round);
                files.ask(Request::Flush);
            }
            world.later(200 + seed % 700, |world| {
                world.next_files();
                let files = world.files();
                for round in 0..4 {
                    files.write(round, 1, round, 1);
                }
                files.ask(Request::Flush);
                files.finish(0);
            });
        }
        served += usize::from(run(&world) == SERVED);
    }
    assert!(served > 500, "{served}");
}
