//! Many requests with many faults, against a model of what must be stored.

use std::cell::RefCell;
use std::collections::BTreeMap;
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
    Write { block: u64, place: u64, byte: u8 },
    Read { block: u64, place: u64 },
    Finish(u64),
    Flush,
    Sleep(u64),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (0..FEW, 0..4_u64, 1..=u8::MAX)
            .prop_map(|(block, place, byte)| Step::Write { block, place, byte }),
        1 => (0..FEW, 0..4_u64).prop_map(|(block, place)| Step::Read { block, place }),
        3 => (0..4_u64).prop_map(Step::Finish),
        2 => Just(Step::Flush),
        1 => (0..50_u64).prop_map(Step::Sleep),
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

/// What the file server knows.
#[derive(Default)]
struct Model {
    /// What each block holds, as far as it was written with success.
    blocks: BTreeMap<u64, u8>,
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1000, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn whatever_flush_reports_is_stored(
        steps in vec(step(), 1..40),
        missteps in btree_map(60..260_usize, misstep(), 0..5),
        resets in btree_map(12..70_usize, prop_oneof![Just(0x29_u8), Just(0x2a), Just(0x04)], 0..4),
        cache in prop_oneof![4 => Just(Cache::Stores), 1 => Just(Cache::Hangs)],
        delay in 0..30_u64,
    ) {
        let world = World::with(home());
        let model = Rc::new(RefCell::new(Model::default()));
        {
            let mut world = world.borrow_mut();
            world.driver().delay = delay;
            world.driver().device(1).loses_cache = cache == Cache::Stores;
            let stick = world.stick();
            stick.cache = cache;
            let files = world.files();
            files.then(move |world| {
                // The numbers count from the start, and a part of them is over by now.
                let stick = world.stick();
                let (orders, commands) = (stick.orders, stick.commands.len());
                stick.missteps = missteps.into_iter().map(|(at, what)| (at + orders - 60, what)).collect();
                stick.reasons_at = resets
                    .into_iter()
                    .map(|(at, code)| (at + commands - 12, (if code == 4 { 2 } else { 6 }, code)))
                    .collect();
            });
            for step in steps {
                match step {
                    Step::Write { block, place, byte } => {
                        files.write(block, 1, place, byte);
                        let model = Rc::clone(&model);
                        files.then(move |world| {
                            if world.files().answers().last() == Some(&Ok(Answer::BeginWrite)) {
                                model.borrow_mut().blocks.insert(block, byte);
                            }
                        });
                    }
                    Step::Read { block, place } => files.read(block, 1, place),
                    Step::Finish(place) => files.finish(place),
                    Step::Sleep(time) => files.sleep(time),
                    Step::Flush => {
                        files.ask(Request::Flush);
                        let model = Rc::clone(&model);
                        files.then(move |world| {
                            let stored = world.after_flush();
                            let mut model = model.borrow_mut();
                            if world.files().answers().last() != Some(&Ok(Answer::Flush)) {
                                // Nobody knows what these blocks hold.
                                model.blocks.clear();
                            }
                            for (number, byte) in model.blocks.iter().filter(|_| stored.is_some()) {
                                let stored = stored.as_ref().unwrap();
                                assert!(block(stored, *number) == [*byte; 4_096]);
                            }
                        });
                    }
                }
            }
        }
        prop_assert_eq!(run(&world), SERVED);
        prop_assert!(world.borrow().log.len() <= 2);
    }
}
