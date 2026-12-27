//! What must hold after every step, whatever goes wrong.
//!
//! For each block, the judge knows which contents it can have. A `flush` that succeeds makes this
//! list shorter. So if the stick loses its power at any later moment and shows something that is
//! not in the list, the server has lied about storing.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::world::MS;

/// Something that a block can hold.
#[derive(Clone, Copy, Debug)]
struct Write {
    /// 0 is what was there at the start.
    id: u64,
    begun: u64,
    /// When nobody carried it out any more, as far as the client knows.
    finished: Option<u64>,
    /// Whether it is certain that it has begun, and no `flush` since has failed.
    is_certain: bool,
}

const AT_START: Write = Write {
    id: 0,
    begun: 0,
    finished: Some(0),
    is_certain: true,
};

#[derive(Default)]
struct State {
    /// Since when the service `disk` is there.
    offered: Option<u64>,
    /// Whether the server finds out what the stick does with SYNCHRONIZE CACHE.
    is_asking: bool,
    /// How many drivers there are, and how many have looked.
    drivers: usize,
    looked: usize,
    blocks: BTreeMap<u64, Vec<Write>>,
    /// Counts everything that happens to blocks.
    steps: u64,
    /// Whether a write has succeeded that nothing has covered.
    uncovered: bool,
    /// Whether the stick does not know SYNCHRONIZE CACHE. Then nothing ever covers a write.
    has_no_cache_command: bool,
    /// Whether the stick may have lost such a write, or has said that it has lost something.
    is_lost: bool,
    /// Whether a write has failed since the last `flush`, as the stick or the client knows.
    has_failed: bool,
    /// How many excuses there were at the end of the last `flush`.
    excuses_at_flush: usize,
    /// Everything that has gone wrong.
    excuses: Vec<(u64, String)>,
    /// Why the stick must not be used any more.
    dead: Option<(u64, String)>,
    /// Whether a client has ended before it has heard the result of its `flush`.
    is_unsure: bool,
    /// Since when each client waits.
    waits: BTreeMap<u64, u64>,
}

/// All copies are the same one.
#[derive(Clone, Default)]
pub struct Judge(Rc<RefCell<State>>);

/// How much later than its limit something may happen: the time in the tests goes on by a
/// millionth of a second whenever the server asks for it.
pub const SLACK: u64 = 30 * MS;

impl Judge {
    pub fn new(drivers: usize) -> Self {
        let judge = Self::default();
        judge.0.borrow_mut().drivers = drivers;
        judge
    }

    pub fn offer(&self, now: u64) {
        let mut state = self.0.borrow_mut();
        assert_eq!(state.offered, None, "offered twice");
        assert!(
            state.looked >= state.drivers,
            "offered before all have looked"
        );
        assert!(
            state.is_asking,
            "nobody has asked whether the stick can store its cache"
        );
        state.is_asking = false;
        state.offered = Some(now);
        state.excuses_at_flush = state.excuses.len();
    }

    pub fn offered(&self) -> Option<u64> {
        self.0.borrow().offered
    }

    /// The chosen stick gets its first SYNCHRONIZE CACHE.
    pub fn ask_for_cache(&self) {
        let mut state = self.0.borrow_mut();
        state.is_asking = state.offered.is_none();
    }

    pub fn looked(&self) {
        self.0.borrow_mut().looked += 1;
    }

    pub fn have_all_looked(&self) -> bool {
        let state = self.0.borrow();
        state.looked >= state.drivers
    }

    /// Notes something that can make a request fail.
    pub fn excuse(&self, now: u64, what: impl Into<String>) {
        self.0.borrow_mut().excuses.push((now, what.into()));
    }

    pub fn excuses(&self) -> usize {
        self.0.borrow().excuses.len()
    }

    /// Returns the last things that have gone wrong.
    pub fn story(&self) -> String {
        let state = self.0.borrow();
        let last = state.excuses.iter().rev().take(12).rev();
        let last: Vec<String> = last
            .map(|(at, what)| format!("{}.{:03} ms: {what}", at / MS, at % MS))
            .collect();
        last.join("\n")
    }

    /// From now on, nobody may use the stick.
    pub fn kill(&self, now: u64, why: impl Into<String>) {
        let mut state = self.0.borrow_mut();
        if state.offered.is_some() && state.dead.is_none() {
            state.dead = Some((now, why.into()));
        }
    }

    pub fn dead(&self) -> Option<(u64, String)> {
        self.0.borrow().dead.clone()
    }

    /// Begins to count the time of a client that waits.
    pub fn wait(&self, client: u64, now: u64) {
        self.0.borrow_mut().waits.insert(client, now);
    }

    pub fn stop_waiting(&self, client: u64) {
        self.0.borrow_mut().waits.remove(&client);
    }

    /// A client has ended, perhaps in the middle of a `flush`. That one may have covered its writes
    /// or not, so only what is on the stick counts for the next one.
    pub fn end_client(&self, client: u64) {
        let mut state = self.0.borrow_mut();
        state.is_unsure |= state.waits.remove(&client).is_some();
    }

    /// "One order for the device has 10 seconds, or what is left of the 20 if that is less."
    pub fn check_time(&self, now: u64, milliseconds: u32, had_clock: impl Fn(u64) -> bool) {
        let state = self.0.borrow();
        if state.is_asking {
            // "This has 10 seconds in addition to the 20."
            assert!(
                milliseconds <= 10_000,
                "{milliseconds} ms for the first try"
            );
            return;
        }
        if state.offered.is_none() {
            assert!(milliseconds <= 5_000, "{milliseconds} ms for a first look");
            return;
        }
        assert!(milliseconds <= 10_000, "{milliseconds} ms for one order");
        // "Without a clock, an answer can take longer than 20 seconds."
        for since in state.waits.values().filter(|since| had_clock(**since)) {
            assert!(
                now + u64::from(milliseconds) * MS <= since + 20_000 * MS + SLACK,
                "{milliseconds} ms, but somebody waits since {} ms",
                now.saturating_sub(*since) / MS
            );
        }
    }

    /// Begins a write of one block, and returns its number.
    pub fn begin_write(&self, block: u64) -> u64 {
        let mut state = self.0.borrow_mut();
        state.steps += 1;
        let id = state.steps;
        let writes = state.blocks.entry(block).or_insert_with(|| vec![AT_START]);
        writes.push(Write {
            id,
            begun: id,
            finished: None,
            is_certain: false,
        });
        id
    }

    /// The server has said that this write has begun.
    pub fn has_begun(&self, block: u64, id: u64) {
        self.change(block, id, |write| write.is_certain = true);
    }

    /// The server has refused it, so it must never reach the stick.
    pub fn refuse_write(&self, block: u64, id: u64) {
        let mut state = self.0.borrow_mut();
        let writes = state.blocks.get_mut(&block).unwrap();
        writes.retain(|write| write.id != id);
    }

    /// The client has heard that this write has ended.
    pub fn finish_write(&self, block: u64, id: u64, is_ok: bool) {
        let step = {
            let mut state = self.0.borrow_mut();
            state.steps += 1;
            state.steps
        };
        self.change(block, id, |write| {
            write.finished.get_or_insert(step);
            write.is_certain &= is_ok;
        });
    }

    fn change(&self, block: u64, id: u64, change: impl FnOnce(&mut Write)) {
        let mut state = self.0.borrow_mut();
        let writes = state.blocks.get_mut(&block).unwrap();
        // A `flush` can have forgotten it, if a later one has replaced it.
        if let Some(write) = writes.iter_mut().find(|write| write.id == id) {
            change(write);
        }
    }

    /// No write is in progress any more: the answer to a `flush` has come, or a new client has got
    /// its buffer.
    pub fn all_have_ended(&self) {
        let mut state = self.0.borrow_mut();
        state.steps += 1;
        let step = state.steps;
        for write in state.blocks.values_mut().flatten() {
            write.finished.get_or_insert(step);
        }
    }

    /// A `flush` has been answered.
    pub fn flush(&self, is_ok: bool) {
        self.all_have_ended();
        let mut state = self.0.borrow_mut();
        if is_ok {
            assert!(
                !state.is_lost || state.is_unsure,
                "`flush` succeeds, although the stick may have lost its cache"
            );
            assert!(
                !state.has_failed,
                "`flush` succeeds, although a write has failed"
            );
        }
        for writes in state.blocks.values_mut() {
            if is_ok {
                let certain: Vec<u64> = writes
                    .iter()
                    .filter(|write| write.is_certain)
                    .map(|write| write.begun)
                    .collect();
                writes.retain(|write| {
                    let finished = write.finished.unwrap();
                    !certain.iter().any(|begun| *begun > finished)
                });
            } else {
                for write in writes.iter_mut().filter(|write| write.id != 0) {
                    // What an earlier `flush` has covered cannot be told apart here from what is
                    // uncertain now. It stays in the list, which is what matters.
                    write.is_certain = false;
                }
            }
        }
        // "With a stick that does not know this command, that holds for every write since the last
        // such failure."
        state.uncovered &= state.has_no_cache_command && !(state.is_lost && !is_ok);
        state.is_lost = false;
        state.is_unsure = false;
        state.has_failed = false;
        state.excuses_at_flush = state.excuses.len();
    }

    pub fn has_excuse_since_flush(&self) -> bool {
        let state = self.0.borrow();
        state.excuses.len() > state.excuses_at_flush
    }

    /// The stick has said that a write has succeeded, and the server has heard it.
    pub fn write_succeeds(&self) {
        self.0.borrow_mut().uncovered = true;
    }

    /// A request to write has failed, as its client has heard.
    pub fn write_fails(&self) {
        self.0.borrow_mut().has_failed = true;
    }

    /// The server has reset the stick, or has heard the sense key 6.
    pub fn may_lose_cache(&self) {
        let mut state = self.0.borrow_mut();
        state.is_lost |= state.uncovered;
    }

    /// The server has heard an error about an earlier command. "The `flush` fails in any case,
    /// because the stick itself says that it has lost something."
    pub fn has_lost_something(&self) {
        let mut state = self.0.borrow_mut();
        // Before the decision, there is nothing to lose, and nobody to tell.
        state.is_lost |= state.offered.is_some();
    }

    /// The stick does not know SYNCHRONIZE CACHE.
    pub fn never_covers(&self) {
        self.0.borrow_mut().has_no_cache_command = true;
    }

    /// Whether a block can hold what this write has put there.
    pub fn allows(&self, block: u64, id: u64) -> bool {
        let state = self.0.borrow();
        let writes = state.blocks.get(&block);
        writes.map_or(id == 0, |writes| writes.iter().any(|write| write.id == id))
    }

    /// Returns the numbers of the writes that this block can hold.
    pub fn list(&self, block: u64) -> Vec<u64> {
        let state = self.0.borrow();
        let writes = state.blocks.get(&block);
        writes.map_or(vec![0], |writes| {
            writes.iter().map(|write| write.id).collect()
        })
    }

    /// Returns every block that somebody has wanted to write.
    pub fn blocks(&self) -> Vec<u64> {
        self.0.borrow().blocks.keys().copied().collect()
    }
}
