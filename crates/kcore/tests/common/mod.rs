//! The harness: it makes every call on a kernel and on the model, and compares
//! the two after each one.

pub mod kernel;
pub mod mem;
pub mod model;

use std::collections::BTreeMap;

use abi::Error;
use kcore::cap::{ObjectType, Rights};
use kcore::ops::{Count, Progress};

use kernel::{Kernel, Manner, Pretend, Real};
use model::{
    Capability, Found, Held, Kind, Model, Order, PAGE, Picture, Place, SLOT, Step, Tree,
    children_in,
};

/// Where RAM starts. It is not 0, so mixing up a physical address and an offset
/// in the buffer shows.
pub const RAM: u64 = 0x4a_0000;

/// Where the root of the derivation tree is.
pub const ROOT: u64 = RAM;

/// A budget that no call in these tests uses up in one run.
pub const PLENTY: u32 = 100_000;

/// Set this variable to test the model alone, without the core. The test
/// `the_core_is_tested_and_not_only_the_model` then fails, so that nobody takes
/// such a run for a real one.
pub const MODEL_ONLY: &str = "KCORE_TEST_MODEL_ONLY";

/// An Untyped that exists from the start.
#[derive(Clone, Copy, Debug)]
pub struct BootUntyped {
    /// Its slot in the first table.
    pub slot: u64,
    pub start: u64,
    pub bits: u8,
    pub device: bool,
}

/// What exists when a test starts.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    /// The size of RAM in blocks of 4 KiB.
    pub blocks: usize,
    /// The address and size of the first table.
    pub table: u64,
    pub table_bits: u8,
    /// In the order in which they are added.
    pub untypeds: &'static [BootUntyped],
}

/// What a test runs against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    Core,
    Model(Manner),
}

/// The stand-ins that must pass every test.
pub const MODELS: [Subject; 2] = [
    Subject::Model(Manner::Plain),
    Subject::Model(Manner::Cautious),
];

/// A long call, with the slots named as a program names them.
#[derive(Clone, Copy, Debug)]
pub enum Call {
    Retype {
        source: Place,
        kind: u64,
        size: u64,
        count: u64,
        target: Place,
    },
    Revoke {
        slot: Place,
    },
}

/// How closely the harness watches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Watch {
    /// Compare the whole state with the model after every call.
    Closely,
    /// Make the calls and nothing else, so that a test checks only what it
    /// states itself. This is for Miri, where one comparison of all slots takes
    /// about a second, and which looks for undefined behaviour in the core.
    Loosely,
}

/// A kernel and the model beside it.
pub struct Os {
    kernel: Box<dyn Kernel>,
    /// Not kept up to date when watching loosely.
    model: Model,
    watch: Watch,
    /// The state of the kernel after the last call, when watching closely.
    seen: Picture,
    /// Every call so far, for the message of a failure.
    log: Vec<String>,
    /// How often each result came up.
    pub tally: BTreeMap<String, u32>,
}

impl Os {
    /// Boots with the given layout.
    pub fn boot(layout: &Layout, subject: Subject, watch: Watch) -> Self {
        let mut kernel: Box<dyn Kernel> = match subject {
            Subject::Core => Box::new(Real::new(RAM, layout.blocks, ROOT)),
            Subject::Model(manner) => Box::new(Pretend::new(ROOT, manner)),
        };
        let mut model = Model::new(ROOT);
        let slot = kernel.boot_table(layout.table, layout.table_bits);
        assert_eq!(slot, model.boot_table(layout.table, layout.table_bits));
        let mut os = Self {
            kernel,
            model,
            watch,
            seen: Picture::default(),
            log: Vec::new(),
            tally: BTreeMap::new(),
        };
        os.look();
        os.compare();
        for new in layout.untypeds {
            let target = layout.table + new.slot * SLOT;
            os.kernel
                .boot_untyped(target, new.start, new.bits, new.device);
            if os.closely() {
                os.model
                    .boot_untyped(target, new.start, new.bits, new.device);
                os.look();
                os.compare();
            }
        }
        os
    }

    /// Returns the model, to choose the next call from.
    pub fn model(&self) -> &Model {
        &self.model
    }

    /// Reports whether to compare with the model.
    fn closely(&self) -> bool {
        self.watch == Watch::Closely
    }

    /// Records the state of the kernel, for the next comparison.
    fn look(&mut self) {
        if self.closely() {
            self.seen = self.kernel.picture();
        }
    }

    // Short calls.

    /// Finds a slot. If `place` goes through a slot that is gone, the caller has
    /// lost its table and the core cannot be asked.
    pub fn find(&mut self, place: Place) -> Result<u64, Error> {
        if !self.closely() {
            return self.kernel.find(place);
        }
        let expected = self.model.find(place);
        if self.model.is_live_slot(place.via()) {
            let actual = self.kernel.find(place);
            self.same(&format!("finding {place:x?}"), &actual, &expected);
        }
        expected
    }

    pub fn copy(
        &mut self,
        source: Place,
        target: Place,
        rights: Rights,
        badge: u64,
    ) -> Result<(), Error> {
        self.log(format!(
            "copy({source:x?}, {target:x?}, {rights:?}, {badge})"
        ));
        let found = self.find(source).and_then(|s| Ok((s, self.find(target)?)));
        let result = found.and_then(|(source, target)| {
            let actual = self.kernel.copy(source, target, rights, badge);
            self.look();
            if self.closely() {
                let expected = self.model.copy(source, target, rights, badge);
                self.same("copy", &actual, &expected);
            }
            actual
        });
        self.settle("copy", &result);
        result
    }

    pub fn move_cap(&mut self, source: Place, target: Place) -> Result<(), Error> {
        self.log(format!("move({source:x?}, {target:x?})"));
        let found = self.find(source).and_then(|s| Ok((s, self.find(target)?)));
        let result = found.and_then(|(source, target)| {
            let actual = self.kernel.move_cap(source, target);
            self.look();
            if self.closely() {
                let expected = self.model.move_cap(source, target);
                self.same("move", &actual, &expected);
            }
            actual
        });
        self.settle("move", &result);
        result
    }

    pub fn delete(&mut self, slot: Place) -> Result<(), Error> {
        self.log(format!("delete({slot:x?})"));
        let result = self.find(slot).map(|slot| {
            self.kernel.delete(slot);
            self.look();
            if self.closely() {
                self.model.delete(slot);
            }
        });
        self.settle("delete", &result);
        result
    }

    // Long calls.

    /// Runs a long call once, with a budget of `steps`, and compares.
    pub fn run(&mut self, call: &Call, steps: u32) -> Result<Progress, Error> {
        self.log(format!("{call:x?} with {steps} steps"));
        let name = match call {
            Call::Retype { .. } => "retype",
            Call::Revoke { .. } => "revoke",
        };
        let result = self
            .look_up(call)
            .and_then(|found| self.run_found(&found, steps));
        self.settle(name, &result);
        result
    }

    /// Repeats a long call until it ends, as the kernel would: it looks up all
    /// slots again before each run.
    pub fn finish(&mut self, call: &Call, steps: u32) -> Result<(), Error> {
        for _ in 0..100_000 {
            if self.run(call, steps)? == Progress::Done {
                return Ok(());
            }
        }
        self.fail("the call never ends")
    }

    /// Runs `sweep` once.
    pub fn sweep(&mut self, steps: u32) -> Progress {
        self.log(format!("sweep with {steps} steps"));
        let result = self.run_found(&Found::Sweep, steps);
        self.settle("sweep", &result);
        result.unwrap()
    }

    /// Finds the slots of a long call. The numbers are decoded first.
    fn look_up(&mut self, call: &Call) -> Result<Found, Error> {
        match *call {
            Call::Revoke { slot } => Ok(Found::Revoke {
                slot: self.find(slot)?,
            }),
            Call::Retype {
                source,
                kind,
                size,
                count,
                target,
            } => {
                let numbers = (kind, size);
                let expected = Model::decode(kind, size, count);
                let actual = ObjectType::new(kind, size)
                    .and_then(|decoded| Count::new(count).map(|_| decoded.size().bits()));
                self.same("decoding", &actual, &expected.map(|(_, bits)| bits));
                let (kind, bits) = expected?;
                let source = self.find(source)?;
                let (table, first) = (target.via(), target.index());
                assert_eq!(target.container(), Kind::CapTable, "retype fills tables");
                let target = if self.closely() {
                    let expected = self.model.find_run(table, first, count);
                    if self.model.is_live_slot(table) {
                        let actual = self.kernel.find_run(table, first, count);
                        self.same("finding the targets", &actual, &expected.map(drop));
                    }
                    expected?
                } else {
                    self.kernel.find_run(table, first, count)?;
                    self.kernel.find(target)?
                };
                let order = Order {
                    numbers,
                    kind,
                    bits,
                    count,
                    table,
                    first,
                    target,
                };
                Ok(Found::Retype { source, order })
            }
        }
    }

    /// Runs a call whose slots are found, and lets the model catch up.
    fn run_found(&mut self, call: &Found, steps: u32) -> Result<Progress, Error> {
        let (result, left) = self.kernel.run(call, steps);
        if !self.closely() {
            return result;
        }
        self.look();
        if left > steps {
            self.fail("the budget grew");
        }
        match result {
            Err(error) => self.follow_error(call, error, steps - left),
            Ok(Progress::Done) => self.follow_done(call, steps - left),
            Ok(Progress::Unfinished) => self.follow_unfinished(call, steps - left, left),
        }
        result
    }

    /// Follows a run that failed. A retype fails without doing anything in that
    /// run. A revoke can delete its own capability first.
    fn follow_error(&mut self, call: &Found, error: Error, spent: u32) {
        let mut worked = 0;
        loop {
            match self.step(call) {
                Step::Failed(expected) => {
                    return self.same("the error", &error, &expected);
                }
                Step::Emptied | Step::Finished
                    if matches!(call, Found::Revoke { .. }) && worked < spent =>
                {
                    worked += 1;
                }
                other => self.fail(&format!("got {error:?}, but the next step is {other:?}")),
            }
        }
    }

    /// Follows a run that finished the call. A retype that is done did no other
    /// work in that run. Only `sweep` works on after finishing a container.
    fn follow_done(&mut self, call: &Found, spent: u32) {
        let mut worked = 0;
        loop {
            match (self.step(call), call) {
                (Step::Done, Found::Retype { .. }) if spent > 0 => {
                    self.fail("making objects must cost no steps");
                }
                (Step::Done, _) => return,
                // The kernel never clears device memory, so this is no work.
                (Step::Reset { device: true, .. }, _) => {}
                (Step::Emptied, Found::Revoke { .. })
                | (Step::Emptied | Step::Finished, Found::Sweep)
                    if worked < spent =>
                {
                    worked += 1;
                }
                (other, _) => self.fail(&format!("got Done, but the next step is {other:?}")),
            }
        }
    }

    /// Follows a run that stopped halfway.
    ///
    /// How many slots the kernel emptied is not known, because skipping an empty
    /// one is a step too. So this takes steps until the states agree, and at
    /// most as many as the kernel did. Two details are taken from the kernel and
    /// only checked for sense: `used` during a reset, because a step may clear
    /// fewer than 4,096 bytes, and `position` in a dying container.
    fn follow_unfinished(&mut self, call: &Found, spent: u32, left: u32) {
        let mut worked = 0;
        let mut finished = false;
        loop {
            // A run ends early only when it finished a container, and `sweep`
            // does not even then.
            let ends = left == 0 || (finished && *call != Found::Sweep);
            if ends && spent > 0 && self.model.picture() == self.seen {
                return;
            }
            if finished && *call != Found::Sweep {
                self.fail("the run went on after it finished a container");
            }
            if worked == spent && spent > 0 {
                self.fail("no number of steps leads to this state");
            }
            worked += 1;
            match self.step(call) {
                Step::Emptied => {}
                Step::Finished => finished = true,
                Step::Reset {
                    source,
                    before,
                    device,
                } => {
                    let cap = self.seen.slots.get(&source).and_then(|held| held.cap());
                    let used = cap.map_or(before, |cap| cap.used);
                    let sensible = if device {
                        used == 0
                    } else {
                        used < before
                            && before - used <= PAGE * u64::from(spent)
                            && (left == 0 || used == 0)
                    };
                    if !sensible {
                        self.fail(&format!(
                            "{spent} steps lowered `used` from {before:#x} to {used:#x}"
                        ));
                    }
                    return self.model.set_used(source, used);
                }
                other => self.fail(&format!("got Unfinished, but the next step is {other:?}")),
            }
        }
    }

    /// Lets the model take a step.
    fn step(&mut self, call: &Found) -> Step {
        let step = self.model.step(call);
        let call = match call {
            Found::Retype { .. } => "retype",
            Found::Revoke { .. } => "revoke",
            Found::Sweep => "sweep",
        };
        let did = match step {
            Step::Emptied => "emptied a slot",
            Step::Finished => "finished a container",
            Step::Reset { .. } => "reset",
            Step::Done | Step::Failed(_) => return step,
        };
        self.count(format!("step of {call}: {did}"));
        step
    }

    // Pages.

    pub fn read_page(&mut self, page: Place, offset: u64, bytes: &mut [u8]) -> Result<(), Error> {
        let slot = self.find(page)?;
        if !self.closely() {
            return self.kernel.read_page(slot, offset, bytes);
        }
        let mut expected = bytes.to_vec();
        let expected_result = self.model.read_page(slot, offset, &mut expected);
        let result = self.kernel.read_page(slot, offset, bytes);
        self.same("reading a Page", &result, &expected_result);
        if result.is_ok() && bytes != expected {
            self.fail(&format!("the Page in {slot:#x} has the wrong contents"));
        }
        result
    }

    pub fn write_page(&mut self, page: Place, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        self.log(format!(
            "write_page({page:x?}, {offset}, {} bytes)",
            bytes.len()
        ));
        let slot = self.find(page)?;
        let result = self.kernel.write_page(slot, offset, bytes);
        self.look();
        if self.closely() {
            let expected = self.model.write_page(slot, offset, bytes);
            self.same("writing a Page", &result, &expected);
        }
        self.settle("write", &result);
        result
    }

    /// Compares the contents of every Page in ordinary RAM.
    pub fn compare_pages(&mut self) {
        let pages: Vec<(u64, Capability)> = self
            .model
            .caps()
            .filter(|(_, cap)| cap.kind == Kind::Page && !cap.device)
            .filter(|(slot, _)| self.model.is_live_slot(*slot))
            .collect();
        for (slot, _) in pages {
            let (mut actual, mut expected) = ([0; 4096], [0; 4096]);
            self.model.read_page(slot, 0, &mut expected).unwrap();
            self.kernel.read_page(slot, 0, &mut actual).unwrap();
            if actual != expected {
                self.fail(&format!("the Page in {slot:#x} has the wrong contents"));
            }
        }
    }

    // Reading the state of the kernel, for the directed tests.

    /// Returns what the kernel has in the slot at `address`, which must belong to
    /// a live or dying container.
    pub fn held(&mut self, address: u64) -> Held {
        self.kernel.held(address)
    }

    /// Returns the capability that the kernel has in the slot at `address`.
    pub fn cap(&mut self, address: u64) -> Capability {
        self.held(address)
            .cap()
            .unwrap_or_else(|| panic!("{address:#x} holds no capability"))
    }

    /// Returns the children of a slot in the kernel's tree, in order.
    pub fn children(&mut self, address: u64) -> Vec<u64> {
        children_in(&self.kernel.tree(), address)
    }

    /// Returns the kernel's tree.
    pub fn tree(&mut self) -> Tree {
        self.kernel.tree()
    }

    /// Returns the headers of the kernel's dying containers, by address.
    pub fn dying(&mut self) -> Vec<u64> {
        let tree = self.kernel.tree();
        let dying = tree
            .iter()
            .filter(|(_, _, held)| matches!(held, Held::Dying { .. }));
        let mut headers: Vec<u64> = dying.map(|(_, header, _)| *header).collect();
        headers.sort_unstable();
        headers
    }

    /// Returns the header of the container that has been dying the longest.
    pub fn oldest_dying(&self) -> Option<u64> {
        self.kernel.oldest_dying()
    }

    /// Returns the whole state of the kernel.
    pub fn picture(&mut self) -> Picture {
        self.kernel.picture()
    }

    // Comparing.

    /// Ends a call: compares the states and checks the invariants.
    fn settle<T: std::fmt::Debug>(&mut self, name: &str, result: &Result<T, Error>) {
        let outcome = match result {
            Ok(value) => format!("{name}: {value:?}"),
            Err(error) => format!("{name}: {error:?}"),
        };
        self.log(format!("    {outcome}"));
        self.count(outcome);
        self.compare();
    }

    /// Compares the last picture with the model and checks the invariants.
    fn compare(&mut self) {
        if !self.closely() {
            return;
        }
        if self.seen != self.model.picture() {
            self.fail("the states differ");
        }
        if let Err(broken) = self.kernel.check() {
            self.fail(&broken);
        }
    }

    fn same<T: PartialEq + std::fmt::Debug>(&self, what: &str, actual: &T, expected: &T) {
        if actual != expected {
            self.fail(&format!(
                "{what}: got {actual:x?}, but the specification says {expected:x?}"
            ));
        }
    }

    fn count(&mut self, what: String) {
        *self.tally.entry(what).or_insert(0) += 1;
    }

    fn log(&mut self, line: String) {
        self.log.push(line);
    }

    /// Stops the test, with everything needed to understand the failure.
    fn fail(&self, problem: &str) -> ! {
        let expected = self.model.picture();
        let slots: Vec<String> = expected
            .slots
            .iter()
            .filter(|(slot, held)| self.seen.slots.get(slot) != Some(held))
            .map(|(slot, held)| {
                let actual = self.seen.slots.get(slot);
                format!("\n  {slot:#x}: got {actual:?}, expected {held:?}")
            })
            .collect();
        panic!(
            "{problem}\n\ncalls:\n{}\n\ngot:\n{}\n\nexpected:\n{expected}\n\nslots that differ:{}",
            self.log.join("\n"),
            self.seen,
            slots.concat(),
        )
    }
}

// The layout and the names for the directed tests.

/// Where the first table is. Its slots 1 to 127 are the program's own.
pub const TABLE: u64 = 0x4a_4000;

/// An 8 KiB Untyped at 0x4a2000, as in the examples of the specification.
pub const SMALL: u64 = 90;

/// A 32 KiB Untyped at 0x4a8000.
pub const LARGE: u64 = 91;

/// A 16 KiB Untyped of device memory, outside of RAM.
pub const DEVICE: u64 = 92;

/// The largest possible Untyped, 128 TiB of device memory.
pub const HUGE: u64 = 93;

/// The start of each of them.
pub const SMALL_START: u64 = 0x4a_2000;
pub const LARGE_START: u64 = 0x4a_8000;
pub const DEVICE_START: u64 = 0xfee0_0000;
pub const HUGE_START: u64 = 1 << 47;

/// What the directed tests start with. The Untypeds are not added in address
/// order, so that the tree has to sort them.
const LAYOUT: Layout = Layout {
    blocks: 16,
    table: TABLE,
    table_bits: 13,
    untypeds: &[
        BootUntyped {
            slot: DEVICE,
            start: DEVICE_START,
            bits: 14,
            device: true,
        },
        BootUntyped {
            slot: SMALL,
            start: SMALL_START,
            bits: 13,
            device: false,
        },
        BootUntyped {
            slot: HUGE,
            start: HUGE_START,
            bits: 47,
            device: true,
        },
        BootUntyped {
            slot: LARGE,
            start: LARGE_START,
            bits: 15,
            device: false,
        },
    ],
};

/// Runs a directed test against the model, then against the core.
///
/// The runs on the model show that the test and the model read the specification
/// the same way: the test states results by hand, and the model computes them. All
/// are also watched loosely, because that is how Miri runs the tests.
pub fn check(test: impl Fn(&mut Os)) {
    let model_only = std::env::var_os(MODEL_ONLY).is_some();
    let subjects: &[Subject] = match (cfg!(miri), model_only) {
        (true, false) => &[Subject::Core],
        (_, true) => &MODELS,
        (false, false) => &[MODELS[0], MODELS[1], Subject::Core],
    };
    for subject in subjects {
        if !cfg!(miri) {
            let mut os = Os::boot(&LAYOUT, *subject, Watch::Closely);
            test(&mut os);
            os.compare_pages();
        }
        test(&mut Os::boot(&LAYOUT, *subject, Watch::Loosely));
    }
}

/// Shortens the list of cases in a test for Miri, which is several hundred times
/// slower.
pub fn some<T>(cases: impl IntoIterator<Item = T>) -> impl Iterator<Item = T> {
    let most = if cfg!(miri) { 2 } else { usize::MAX };
    cases.into_iter().take(most)
}

/// Returns the address of the program's own slot `index`.
pub fn at(index: u64) -> u64 {
    TABLE + index * SLOT
}

/// Names the program's own slot `index`: `0:index` in the specification.
pub fn own(index: u64) -> Place {
    Place::Table { via: at(1), index }
}

/// Names slot `index` of the table in the program's slot `table`: `table:index`
/// in the specification.
pub fn inside(table: u64, index: u64) -> Place {
    Place::Table {
        via: at(table),
        index,
    }
}

/// Names slot `index` of the Thread in the program's slot `thread`.
pub fn of_thread(thread: u64, index: u64) -> Place {
    Place::Thread {
        via: at(thread),
        index,
    }
}

/// A retype call with the arguments in the order of the specification.
pub fn retype(source: Place, kind: Kind, size: u64, count: u64, target: Place) -> Call {
    Call::Retype {
        source,
        kind: kind.number(),
        size,
        count,
        target,
    }
}

/// A revoke call.
pub fn revoke(slot: Place) -> Call {
    Call::Revoke { slot }
}

impl Os {
    /// Runs `retype` to its end.
    pub fn retype(
        &mut self,
        source: Place,
        kind: Kind,
        size: u64,
        count: u64,
        target: Place,
    ) -> Result<(), Error> {
        self.finish(&retype(source, kind, size, count, target), PLENTY)
    }

    /// Runs `revoke` to its end.
    pub fn revoke(&mut self, slot: Place) -> Result<(), Error> {
        self.finish(&revoke(slot), PLENTY)
    }

    /// Reports whether the program's own slot `index` is empty.
    pub fn is_empty(&mut self, index: u64) -> bool {
        self.held(at(index)) == Held::Empty
    }
}
