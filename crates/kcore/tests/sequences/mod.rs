//! Random sequences of calls, compared with the model after every call.
//!
//! An [`Op`] is a few random numbers. What they mean depends on the state at that
//! point: they pick from the slots, objects and free RAM that exist. So most
//! calls succeed, and a sequence stays meaningful when proptest shortens it. One
//! in twelve has an argument spoiled on purpose.
//!
//! **Not compared between two runs of an unfinished call:** `used` of an Untyped
//! during a reset and the `position` in a dying container are only checked for
//! sense, as `Os::follow_unfinished` explains. Everything else is compared after
//! every run. The invariants are checked after every run too.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::panic;
use std::sync::Once;

use abi::Error;
use kcore::cap::Rights;
use kcore::ops::Progress;
use proptest::prelude::*;
use proptest::sample::Index;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed, TestCaseError, TestRng, TestRunner};

use crate::common::kernel::{Bug, Manner};
use crate::common::model::{Capability, Found, Kind, Place, SLOT};
use crate::common::{BootUntyped, Call, Layout, MODEL_ONLY, MODELS, Os, RAM, Subject, Watch};

/// Little RAM and small tables, so that sequences run out of both.
const LAYOUT: Layout = Layout {
    blocks: 7,
    table: RAM + 0x800,
    table_bits: 11,
    untypeds: &[
        BootUntyped {
            slot: 2,
            start: RAM + 0x1000,
            bits: 12,
            device: false,
        },
        BootUntyped {
            slot: 3,
            start: RAM + 0x2000,
            bits: 13,
            device: false,
        },
        BootUntyped {
            slot: 4,
            start: 0xfee0_0000,
            bits: 13,
            device: true,
        },
        BootUntyped {
            slot: 5,
            start: RAM + 0x4000,
            bits: 13,
            device: false,
        },
    ],
};

/// The slot of the first table that names the table itself.
const SELF: u64 = LAYOUT.table + SLOT;

/// How many unfinished calls can wait at the same time.
const MOST_WAITING: usize = 4;

/// Which call to make.
#[derive(Clone, Copy, Debug)]
enum What {
    Retype,
    Copy,
    Move,
    Delete,
    Revoke,
    /// Moves an Untyped into a table made from it and revokes it there. Chance
    /// alone almost never does this.
    RevokeFromInside,
    Sweep,
    /// Runs an unfinished call again.
    Resume,
    Write,
}

/// One call, as random numbers.
#[derive(Clone, Debug)]
struct Op {
    what: What,
    picks: [Index; 7],
    /// The budget of each run.
    steps: u32,
    /// Whether to leave the call unfinished while other calls run.
    interrupted: bool,
    /// Whether to spoil an argument.
    spoiled: bool,
}

/// Makes sequences of at most `length` calls, and at least half as many.
fn ops(length: usize) -> impl Strategy<Value = Vec<Op>> {
    let what = prop_oneof![
        9 => Just(What::Retype),
        6 => Just(What::Copy),
        4 => Just(What::Move),
        4 => Just(What::Delete),
        3 => Just(What::Revoke),
        1 => Just(What::RevokeFromInside),
        2 => Just(What::Sweep),
        4 => Just(What::Resume),
        1 => Just(What::Write),
    ];
    let steps = prop_oneof![
        4 => Just(1),
        3 => 2..5_u32,
        2 => 5..40_u32,
        2 => Just(1000),
    ];
    let op = (
        what,
        any::<[Index; 7]>(),
        steps,
        any::<bool>(),
        prop::bool::weighted(1.0 / 12.0),
    );
    let op = op.prop_map(|(what, picks, steps, interrupted, spoiled)| Op {
        what,
        picks,
        steps,
        interrupted,
        spoiled,
    });
    prop::collection::vec(op, length / 2..=length)
}

/// Returns one of `from`, or `None` if there is nothing.
fn pick<T: Copy>(from: &[T], index: Index) -> Option<T> {
    (!from.is_empty()).then(|| *index.get(from))
}

/// Returns a number below `below`.
fn number(index: Index, below: u64) -> u64 {
    let below = usize::try_from(below).unwrap();
    u64::try_from(index.index(below)).unwrap()
}

/// Every container that a slot of a live container names, with its slots. A
/// container with several capabilities is in here several times.
fn containers(os: &Os) -> Vec<(Place, Vec<u64>)> {
    let model = os.model();
    let mut found = Vec::new();
    for (via, cap) in model.caps() {
        let first = match cap.kind {
            Kind::CapTable => Place::Table { via, index: 1 },
            Kind::Thread => Place::Thread { via, index: 1 },
            _ => continue,
        };
        if model.is_live_slot(via) {
            found.push((first, model.slots_of(cap.address)));
        }
    }
    found
}

/// Returns the place with another index.
fn with_index(place: Place, new: u64) -> Place {
    match place {
        Place::Table { via, .. } => Place::Table { via, index: new },
        Place::Thread { via, .. } => Place::Thread { via, index: new },
    }
}

/// Picks a container that has a suitable slot, then such a slot. So small tables
/// get as much attention as the first one.
fn slot_where(
    os: &Os,
    picks: [Index; 2],
    suits: impl Fn(u64, Option<Capability>) -> bool,
) -> Option<Place> {
    let choices: Vec<Vec<Place>> = containers(os)
        .into_iter()
        .map(|(first, slots)| {
            slots
                .into_iter()
                .zip(1..)
                .filter(|(slot, _)| suits(*slot, os.model().cap(*slot)))
                .map(|(_, index)| with_index(first, index))
                .collect()
        })
        .filter(|places: &Vec<Place>| !places.is_empty())
        .collect();
    let choice = (!choices.is_empty()).then(|| picks[0].get(&choices))?;
    pick(choice, picks[1])
}

/// Picks a full slot, preferring those that `better` accepts.
///
/// It never picks the first table's own capability, because a sequence without
/// that table is over. Unless `any` is set, it does not pick the first Untypeds
/// either, because without those a sequence soon has nothing to work on.
fn full_slot(
    os: &Os,
    picks: [Index; 2],
    any: bool,
    better: impl Fn(u64, Capability) -> bool,
) -> Option<Place> {
    let spared = if any {
        SELF..=SELF
    } else {
        SELF..=SELF + 4 * SLOT
    };
    let usable = |slot: u64, cap: Option<Capability>| cap.filter(|_| !spared.contains(&slot));
    slot_where(os, picks, |slot, cap| {
        usable(slot, cap).is_some_and(|cap| better(slot, cap))
    })
    .or_else(|| slot_where(os, picks, |slot, cap| usable(slot, cap).is_some()))
}

fn empty_slot(os: &Os, picks: [Index; 2]) -> Option<Place> {
    slot_where(os, picks, |_, cap| cap.is_none())
}

/// Returns a place that is probably wrong in some way.
fn spoil(place: Place, os: &Os, how: Index, picks: [Index; 2]) -> Place {
    match number(how, 6) {
        0 => with_index(place, 0),
        1 => with_index(place, 1000),
        2 => with_index(place, u64::MAX),
        3 => empty_slot(os, picks).unwrap_or(place),
        4 => slot_where(os, picks, |_, cap| cap.is_some()).unwrap_or(place),
        // Goes through a slot that may be empty or hold anything.
        _ => {
            let index = number(picks[1], 5);
            let slots = LAYOUT.table + SLOT..LAYOUT.table + 2048;
            let via = slots.start + SLOT * number(picks[0], (slots.end - slots.start) / SLOT);
            match place {
                Place::Table { .. } => Place::Table { via, index },
                Place::Thread { .. } => Place::Thread { via, index },
            }
        }
    }
}

/// Runs a sequence of operations.
struct Run {
    os: Os,
    /// Calls that returned `Unfinished`.
    waiting: Vec<Call>,
}

impl Run {
    fn new(subject: Subject) -> Self {
        Self {
            os: Os::boot(&LAYOUT, subject, Watch::Closely),
            waiting: Vec::new(),
        }
    }

    /// Makes the call that `op` stands for.
    fn apply(&mut self, op: &Op) {
        let [a, b, c, d, e, f, g] = op.picks;
        let fallback = Place::Table {
            via: SELF,
            index: 1,
        };
        let spoil_first = op.spoiled && number(g, 2) == 0;
        let spoil_second = op.spoiled && !spoil_first;
        // Without objects, there is little for the other calls to work on.
        let made = self
            .os
            .model()
            .caps()
            .filter(|(_, cap)| cap.kind != Kind::Untyped)
            .count();
        let what = match op.what {
            What::Copy | What::Move | What::Delete | What::Revoke if made < 4 => What::Retype,
            what => what,
        };
        match what {
            What::Retype => self.retype(op),
            What::Copy => {
                let containers_first = number(e, 2) == 0;
                let source = full_slot(&self.os, [a, b], false, |_, cap| match cap.kind {
                    Kind::Untyped => false,
                    Kind::CapTable | Kind::Thread => true,
                    _ => !containers_first,
                });
                let mut source = source.unwrap_or(fallback);
                let mut target = empty_slot(&self.os, [c, d]).unwrap_or(fallback);
                let cap = self.os.model().find(source).ok();
                let cap = cap.and_then(|slot| self.os.model().cap(slot));
                let can_badge = cap.is_some_and(|cap| cap.kind.has_badge() && cap.badge == 0);
                let badge = match number(f, 4) {
                    choice @ 1..=2 if can_badge => choice,
                    3 if op.spoiled => u64::MAX,
                    _ => 0,
                };
                let rights = match number(f, 5) {
                    0 => Rights {
                        read: true,
                        ..Rights::NONE
                    },
                    1 => Rights {
                        write: false,
                        ..Rights::ALL
                    },
                    _ => Rights::ALL,
                };
                if spoil_first {
                    source = spoil(source, &self.os, e, [a, b]);
                } else if spoil_second {
                    target = spoil(target, &self.os, e, [c, d]);
                }
                let _ = self.os.copy(source, target, rights, badge);
            }
            What::Move => {
                let parents = number(e, 2) == 0;
                let source = full_slot(&self.os, [a, b], number(f, 3) == 0, |slot, _| {
                    !parents || self.os.model().child_count(slot) > 0
                });
                let mut source = source.unwrap_or(fallback);
                let mut target = empty_slot(&self.os, [c, d]).unwrap_or(fallback);
                if spoil_first {
                    source = spoil(source, &self.os, e, [a, b]);
                } else if spoil_second {
                    target = spoil(target, &self.os, e, [c, d]);
                }
                let _ = self.os.move_cap(source, target);
            }
            What::Delete => {
                let kind = number(e, 3);
                let slot = full_slot(
                    &self.os,
                    [a, b],
                    number(f, 20) == 0,
                    |slot, cap| match kind {
                        0 => matches!(cap.kind, Kind::CapTable | Kind::Thread),
                        1 => self.os.model().child_count(slot) > 0,
                        _ => true,
                    },
                );
                let mut slot = slot.unwrap_or(fallback);
                if op.spoiled {
                    slot = spoil(slot, &self.os, e, [c, d]);
                }
                let _ = self.os.delete(slot);
            }
            What::Revoke => {
                let small = number(e, 3) != 0;
                let slot = full_slot(&self.os, [a, b], number(f, 3) == 0, |slot, _| {
                    let children = self.os.model().child_count(slot);
                    children > 0 && (!small || children < 3)
                });
                let mut slot = slot.unwrap_or(fallback);
                if op.spoiled {
                    slot = spoil(slot, &self.os, e, [c, d]);
                }
                self.start(Call::Revoke { slot }, op);
            }
            What::RevokeFromInside => {
                if let Some((source, target)) = self.trap([a, b]) {
                    let _ = self.os.move_cap(source, target);
                    self.start(Call::Revoke { slot: target }, op);
                }
            }
            What::Sweep => {
                // A longer sweep would leave the other calls nothing to empty.
                let _ = self.os.sweep(op.steps.min(5));
            }
            What::Resume => {
                if !self.waiting.is_empty() {
                    let call = self.waiting.remove(a.index(self.waiting.len()));
                    self.start(call, op);
                }
            }
            What::Write => {
                let page = |_, cap: Option<Capability>| {
                    cap.is_some_and(|cap| cap.kind == Kind::Page && !cap.device)
                };
                if let Some(slot) = slot_where(&self.os, [a, b], page) {
                    let byte = u8::try_from(1 + number(c, 255)).unwrap();
                    let _ = self.os.write_page(slot, 0, &[byte; 4096]);
                }
            }
        }
    }

    /// Finds an Untyped and an empty slot of a table that was made from it.
    fn trap(&self, picks: [Index; 2]) -> Option<(Place, Place)> {
        let model = self.os.model();
        let mut traps = Vec::new();
        for (table, slots) in containers(&self.os) {
            let parent = model.parent(table.via());
            let untyped = |slot, cap: Option<Capability>| {
                Some(slot) == parent && cap.is_some_and(|cap| cap.kind == Kind::Untyped)
            };
            let source = slot_where(&self.os, [picks[1]; 2], untyped);
            let empty = slots.iter().position(|slot| model.cap(*slot).is_none());
            if let (Some(source), Some(empty)) = (source, empty) {
                let index = u64::try_from(empty).unwrap() + 1;
                traps.push((source, with_index(table, index)));
            }
        }
        pick(&traps, picks[0])
    }

    /// Makes a retype call that fits in what is free, unless it is spoiled.
    fn retype(&mut self, op: &Op) {
        let [a, b, c, d, e, f, g] = op.picks;
        let model = self.os.model();
        // A retype without children resets, so the whole Untyped is free. If the
        // first child is dying, this sometimes asks for more than is free, so
        // that the call has to empty the child.
        let greedy = number(g, 2) == 0;
        let dying = |slot: u64| model.next_container(&Found::Revoke { slot }).is_some();
        let room = |slot: u64, cap: Capability| {
            if model.child_count(slot) == 0 || (greedy && dying(slot)) {
                cap.size()
            } else {
                cap.size() - cap.used
            }
        };
        let blocked = greedy.then(|| {
            slot_where(&self.os, [a, b], |slot, cap| {
                cap.is_some_and(|cap| cap.kind == Kind::Untyped) && dying(slot)
            })
        });
        let source = blocked.flatten().or_else(|| {
            full_slot(&self.os, [a, b], true, |slot, cap| {
                cap.kind == Kind::Untyped && room(slot, cap) > 0
            })
        });
        let mut source = source.unwrap_or(Place::Table {
            via: SELF,
            index: 2,
        });
        let slot = model.find(source).ok();
        let cap = slot.and_then(|slot| Some((slot, model.cap(slot)?)));
        let (room, device) = cap.map_or((0, false), |(slot, cap)| (room(slot, cap), cap.device));
        let must_empty = blocked.flatten().is_some();
        let free = cap.map_or(0, |(_, cap)| cap.size() - cap.used);

        // Containers and Untypeds come up more often than the rest.
        let mut kinds = vec![(Kind::Page, 12), (Kind::Untyped, 6 + number(d, 7))];
        if !device {
            let table = (Kind::CapTable, 7 + number(d, 3));
            kinds.extend([table, table, table, table, kinds[1], (Kind::Page, 12)]);
            kinds.extend([(Kind::Thread, 11), (Kind::Thread, 11)]);
            kinds.extend([(Kind::Endpoint, 6), (Kind::Endpoint, 6)]);
            kinds.extend([(Kind::Notification, 6), (Kind::Reply, 6)]);
            kinds.push((Kind::PageTable, 12));
        }
        let fitting: Vec<_> = kinds.into_iter().filter(|k| 1 << k.1 <= room).collect();
        let large: Vec<_> = fitting
            .iter()
            .copied()
            .filter(|k| 1 << k.1 > free)
            .collect();
        let fitting = if must_empty && !large.is_empty() {
            large
        } else {
            fitting
        };
        let (kind, bits) = pick(&fitting, c).unwrap_or((Kind::Untyped, 6));
        let most = (room >> bits).clamp(1, 4);
        let mut count = 1 + number(e, most);

        // A place followed by enough empty slots.
        let mut starts = Vec::new();
        for (first, slots) in containers(&self.os) {
            let width = usize::try_from(count).unwrap();
            let runs = slots.windows(width).zip(1..).filter(|(run, _)| {
                first.container() == Kind::CapTable && run.iter().all(|s| model.cap(*s).is_none())
            });
            // The first few are enough. More would favour the largest table.
            starts.extend(runs.take(3).map(|(_, index)| with_index(first, index)));
        }
        let mut target = pick(&starts, f).unwrap_or(Place::Table {
            via: SELF,
            index: 1,
        });

        let mut size = if kind.fixed_bits().is_some() { 0 } else { bits };
        let mut kind = kind.number();
        if op.spoiled {
            match number(g, 6) {
                0 => kind = number(c, 10),
                1 => size = number(d, 50),
                2 => count = number(e, 300),
                3 => source = spoil(source, &self.os, a, [d, e]),
                _ => target = spoil(target, &self.os, a, [d, e]),
            }
            if target.container() != Kind::CapTable {
                target = Place::Table {
                    via: target.via(),
                    index: target.index(),
                };
            }
        }
        let call = Call::Retype {
            source,
            kind,
            size,
            count,
            target,
        };
        self.start(call, op);
    }

    /// Runs a long call. An unfinished one either waits while other calls run,
    /// or is repeated at once.
    fn start(&mut self, call: Call, op: &Op) {
        match self.os.run(&call, op.steps) {
            Ok(Progress::Unfinished) if op.interrupted && self.waiting.len() < MOST_WAITING => {
                self.waiting.push(call);
            }
            Ok(Progress::Unfinished) => {
                let _ = self.os.finish(&call, op.steps);
            }
            Ok(Progress::Done) | Err(_) => {}
        }
    }

    /// Finishes everything that is unfinished, then takes back all RAM.
    fn end(mut self) -> Os {
        for call in std::mem::take(&mut self.waiting) {
            let _ = self.os.finish(&call, 3);
        }
        while self.os.sweep(7) == Progress::Unfinished {}
        assert_eq!(self.os.dying(), []);
        self.os.compare_pages();

        for index in 2..=5 {
            let slot = Place::Table { via: SELF, index };
            if self.os.model().find(slot).is_ok() {
                let _ = self.os.finish(&Call::Revoke { slot }, 50);
            }
        }
        self.os
    }
}

/// Runs one whole sequence and returns the kernel at its end.
fn run(ops: &[Op], subject: Subject) -> Os {
    let mut run = Run::new(subject);
    for op in ops {
        run.apply(op);
    }
    run.end()
}

thread_local! {
    /// Whether panics on this thread are expected and need no message.
    static QUIET: Cell<bool> = const { Cell::new(false) };
}

/// Runs a sequence and turns a panic into an error. The message is printed once,
/// for the shortest sequence, and not for each attempt to shorten it.
fn attempt(ops: &[Op], subject: Subject) -> Result<Os, String> {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let usual = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if !QUIET.get() {
                usual(info);
            }
        }));
    });
    QUIET.set(true);
    let result = panic::catch_unwind(|| run(ops, subject));
    QUIET.set(false);
    result.map_err(|problem| {
        let text = problem.downcast_ref::<String>().cloned();
        text.or_else(|| problem.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_else(|| "a panic without a message".to_owned())
    })
}

/// How many sequences to run. `KCORE_CASES` overrides it.
fn cases(usual: u32) -> u32 {
    std::env::var("KCORE_CASES").map_or(usual, |cases| cases.parse().unwrap())
}

/// Where the random numbers start. `KCORE_SEED` repeats an earlier run.
fn seed() -> u64 {
    std::env::var("KCORE_SEED").map_or_else(
        |_| RandomState::new().build_hasher().finish(),
        |seed| seed.parse().unwrap(),
    )
}

fn config(cases: u32) -> Config {
    Config {
        cases,
        failure_persistence: None,
        max_shrink_iters: 3000,
        ..Config::default()
    }
}

/// Runs random sequences on the core and on the model. See the top of this file
/// for what is compared.
#[test]
fn the_core_behaves_like_the_model() {
    let (usual, length) = if cfg!(miri) { (1, 12) } else { (150, 60) };
    let seed = seed();
    let config = Config {
        rng_seed: RngSeed::Fixed(seed),
        ..config(cases(usual))
    };
    let result = TestRunner::new(config).run(&ops(length), |ops| {
        attempt(&ops, Subject::Core)
            .map(drop)
            .map_err(TestCaseError::fail)
    });
    if let Err(failure) = result {
        panic!("with KCORE_SEED={seed}: {failure}");
    }
}

/// The model keeps the rules in `invariants.md` in random sequences. Also counts
/// what happened, because a generator that only causes errors tests nothing.
#[test]
#[cfg_attr(miri, ignore = "it touches no RAM, so Miri finds nothing")]
fn the_model_keeps_the_invariants_and_the_sequences_reach_every_case() {
    let mut tally = BTreeMap::new();
    let rng = TestRng::deterministic_rng(RngAlgorithm::ChaCha);
    // Fewer would not reach every case.
    let sequences = cases(150).max(150);
    let mut runner = TestRunner::new_with_rng(config(sequences), rng);
    let ops = ops(60);
    for number in 0..sequences {
        let ops = ops.new_tree(&mut runner).unwrap().current();
        let subject = MODELS[usize::from(number % 3 == 0)];
        match attempt(&ops, subject) {
            Ok(os) => {
                for (what, times) in os.tally {
                    *tally.entry(what).or_insert(0) += times;
                }
            }
            Err(problem) => panic!("{problem}"),
        }
    }

    println!("{tally:#?}");
    for call in ["retype", "copy", "move", "delete", "revoke"] {
        let count = |good: bool| -> u32 {
            let ours = tally.iter().filter(|(what, _)| what.starts_with(call));
            ours.filter(|(what, _)| (what.ends_with("()") || what.ends_with("Done")) == good)
                .filter(|(what, _)| !what.ends_with("Unfinished"))
                .map(|(_, times)| times)
                .sum()
        };
        let (good, bad) = (count(true), count(false));
        assert!(good > 2 * bad, "{call}: {good} succeed and {bad} fail");
    }
    let errors = [
        ("retype", Error::InvalidSlot),
        ("retype", Error::EmptySlot),
        ("retype", Error::WrongKind),
        ("retype", Error::SlotInUse),
        ("retype", Error::InvalidType),
        ("retype", Error::InvalidSize),
        ("retype", Error::InvalidCount),
        ("retype", Error::NotEnoughRam),
        ("copy", Error::CannotCopy),
        ("copy", Error::SlotInUse),
        ("move", Error::EmptySlot),
        ("move", Error::SlotInUse),
        ("delete", Error::InvalidSlot),
        ("revoke", Error::EmptySlot),
    ];
    let mut wanted: Vec<String> = errors.map(|(call, e)| format!("{call}: {e:?}")).into();
    wanted.extend(
        [
            "retype: Unfinished",
            "revoke: Unfinished",
            "sweep: Unfinished",
            "step of retype: reset",
            "step of retype: emptied a slot",
            "step of retype: finished a container",
            "step of revoke: finished a container",
            "step of sweep: finished a container",
        ]
        .map(str::to_owned),
    );
    for what in wanted {
        assert!(tally.contains_key(&what), "never seen: {what}");
    }
}

/// Every planted mistake is found, so the comparison and the sequences are
/// strong enough to see such a mistake in the core.
#[test]
#[cfg_attr(miri, ignore = "it touches no RAM, so Miri finds nothing")]
fn the_sequences_find_planted_bugs() {
    for bug in Bug::ALL {
        let rng = TestRng::deterministic_rng(RngAlgorithm::ChaCha);
        let mut runner = TestRunner::new_with_rng(config(1), rng);
        let ops = ops(60);
        let found = (1..=150).find(|_| {
            let ops = ops.new_tree(&mut runner).unwrap().current();
            attempt(&ops, Subject::Model(Manner::Buggy(bug))).is_err()
        });
        println!("{bug:?}: found by sequence {found:?}");
        assert!(found.is_some(), "no sequence noticed {bug:?}");
    }
}

/// Fails when the variable that skips the core is set, so that such a run never
/// passes as a whole.
#[test]
fn the_core_is_tested_and_not_only_the_model() {
    assert!(std::env::var_os(MODEL_ONLY).is_none());
}
