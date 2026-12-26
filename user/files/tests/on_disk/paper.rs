//! A disk on paper, which does everything that a real one can do wrong.
//!
//! It carries out requests at any moment between their begin and their end, in any order. It also
//! makes sure that the server keeps its promises to [`Blocks`], such as that nothing else happens
//! to a block while it is written.
//!
//! **Its time** says how long the server waits. Each request takes one unit, and so does storing
//! everything in a `flush`. The disk works on all requests at once, and the server itself takes no
//! time. So reading four places one after another takes 4, and all at once 1.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use files::{BLOCK, Blocks, Broken, DiskSize, MOST, PLACES};
use redoxfs::{
    AllocEntry, AllocList, BLOCK_SIZE, BlockAddr, BlockData, BlockLevel, BlockMeta, BlockTrait,
    Header, Node, SIGNATURE, TreeList, VERSION,
};

/// The bytes of a block. Copies of a disk share those that are equal.
pub type Bytes = Rc<[u8; BLOCK]>;

/// How large the parts are that a disk writes at once. A power cut can leave old and new ones.
const SECTOR: usize = 512;

/// Random numbers that are the same in each run. The generator is xorshift64*.
#[derive(Clone, Debug)]
pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 16
    }

    /// Returns a number below `end`.
    pub fn below(&mut self, end: u64) -> u64 {
        self.next() % end
    }

    /// Returns `true` once in so many times.
    pub fn one_in(&mut self, times: u64) -> bool {
        self.below(times) == 0
    }
}

/// What is on a disk, and what is on its way there.
#[derive(Clone)]
pub struct Image {
    /// What is stored. Nothing can take it away.
    stored: Vec<Bytes>,
    /// What was written since the last flush, in this order.
    waiting: Vec<(usize, Bytes)>,
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let waiting: Vec<_> = self.waiting.iter().map(|(block, _)| block).collect();
        write!(f, "{} blocks, waiting: {waiting:?}", self.stored.len())
    }
}

impl Image {
    /// Decides what becomes of the writes that nobody has flushed. Each one can be lost or
    /// stored, as a whole or in parts, and later ones before earlier ones.
    fn settle(&mut self, dice: &mut Dice) {
        let how = dice.below(5);
        for (block, bytes) in std::mem::take(&mut self.waiting) {
            let sectors = 0..(BLOCK / SECTOR) as u64;
            let mask = match how {
                0 => 0,
                1 => u64::MAX,
                2 if dice.one_in(2) => 0,
                2 => u64::MAX,
                3 if dice.one_in(8) => 0,
                3 => u64::MAX,
                _ => dice.next(),
            };
            let mut mixture = *self.stored[block];
            for sector in sectors.filter(|sector| mask >> sector & 1 == 1) {
                let start = sector as usize * SECTOR;
                mixture[start..start + SECTOR].copy_from_slice(&bytes[start..start + SECTOR]);
            }
            self.stored[block] = Rc::new(mixture);
        }
    }

    /// Returns a disk that has lost its power at this moment.
    pub fn after_a_cut(mut self, dice: &mut Dice) -> Paper {
        self.settle(dice);
        Paper::with(self.stored)
    }
}

/// How often something fails: once in so many times. 0 stands for never.
#[derive(Clone, Copy, Debug, Default)]
pub struct Faults {
    pub reads: u64,
    pub writes: u64,
    pub flushes: u64,
    /// How often the server between the disk and the file server ends, before any request.
    pub ends: u64,
}

/// A request that has begun.
struct Job {
    first: u64,
    count: u64,
    /// What it writes. `None` for a read.
    new: Option<Vec<Bytes>>,
    /// What it has read.
    read: Vec<Bytes>,
    /// Whether the disk has carried it out.
    is_done: bool,
    /// Whether it fails, or has failed.
    fails: bool,
    /// Whether a flush has stored it.
    is_stored: bool,
    /// Whether the server has heard of a failure since it has begun, while a write could be lost.
    /// It must be finished before anything is written again.
    is_old: bool,
    /// When it ends.
    end: u64,
}

/// What a [`Paper`] knows.
struct State {
    /// What a read returns.
    seen: Vec<Bytes>,
    image: Image,
    is_writable: bool,
    /// The number of the one read that fails, counted by `reads`.
    failing_read: Option<u64>,
    /// While it is gone, everything fails.
    is_gone: bool,
    faults: Faults,
    dice: Dice,
    /// How many writes there have been, and flushes.
    writes: u64,
    flushes: u64,
    reads: u64,
    /// What has begun at each place.
    jobs: [Option<Job>; PLACES],
    /// Decides when the disk does what.
    order: Dice,
    /// Whether something was written since the last flush.
    has_written: bool,
    /// Whether some of that has failed.
    has_lost: bool,
    /// Whether the server between has ended, and has taken writes with it.
    has_ended: bool,
    now: u64,
    /// The first block and the number of blocks of each write, and `None` for each flush.
    log: Vec<Option<(u64, u64)>>,
    /// The disk at each moment at which the power could fail. `None` if nobody asks for them.
    moments: Option<Vec<Image>>,
}

/// A disk on paper. A clone is the same disk.
#[derive(Clone)]
pub struct Paper(Rc<RefCell<State>>);

impl fmt::Debug for Paper {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.borrow().image.fmt(f)
    }
}

/// Returns the pointer to a block of level 0 with this content.
fn pointer(block: u64, bytes: &[u8]) -> [u8; 16] {
    // The library makes the checksum, but leaves nobody else set the number of the block.
    let mut raw = redoxfs::BlockRaw::empty(BlockLevel::default()).unwrap();
    raw.copy_from_slice(bytes);
    let null = BlockAddr::null(BlockMeta::default());
    let hash = BlockData::new(null, raw).create_ptr().hash();
    let mut pointer = [0; 16];
    pointer[..8].copy_from_slice(&(block << 8).to_le_bytes());
    pointer[8..].copy_from_slice(&hash.to_le_bytes());
    pointer
}

/// Returns an empty file system, as `FileSystem::create` makes it. That function needs the
/// feature `std` of the library, with many more packages.
pub fn format(blocks: u64) -> Vec<Bytes> {
    format_with(blocks, &[(FIRST + 6, blocks - FIRST - 6)])
}

/// The first block that a file system can use for something else than headers.
const FIRST: u64 = redoxfs::HEADER_RING + 1;

/// Does the same with these rows of free blocks: the first block and the number of blocks.
pub fn format_with(blocks: u64, free: &[(u64, u64)]) -> Vec<Bytes> {
    let empty = || TreeList::<redoxfs::BlockRaw>::empty(BlockLevel::default()).unwrap();
    // They all share the memory of one.
    let nothing: Bytes = Rc::new([0; BLOCK]);
    let mut disk: Vec<_> = (0..blocks).map(|_| Rc::clone(&nothing)).collect();
    let mut put = |place: u64, bytes: &[u8]| {
        disk[place as usize] = Rc::new(bytes.try_into().unwrap());
        pointer(place, bytes)
    };

    // The folder at the top is number 1 in the lowest of four tables. Number 0 is never used.
    let mut top = Node::new(Node::MODE_DIR | 0o755, 0, 0, 0, 0);
    top.set_links(1);
    let mut below = put(FIRST, &top);
    for level in 0..4_u64 {
        let mut table = empty();
        let index = usize::from(level == 0);
        table[index * 16..][..16].copy_from_slice(&below);
        if level == 0 {
            table.set_branch_full(0, true);
            table.set_branch_full(1, true);
        }
        below = put(FIRST + 1 + level, &table);
    }
    let mut list = AllocList::empty(BlockLevel::default()).unwrap();
    for (entry, (first, count)) in list.entries.iter_mut().zip(free) {
        *entry = AllocEntry::new(*first, i64::try_from(*count).unwrap());
    }
    let list = put(FIRST + 5, &list);

    let mut header = Header {
        signature: *SIGNATURE,
        version: VERSION.into(),
        uuid: [7; 16],
        size: (blocks * BLOCK_SIZE).into(),
        ..Header::default()
    };
    header[48..64].copy_from_slice(&below);
    header[64..80].copy_from_slice(&list);
    let generation = header.update(None);
    put(generation, &header);
    disk
}

impl Paper {
    /// Returns a disk with an empty file system.
    pub fn new(blocks: u64) -> Self {
        Self::with(format(blocks))
    }

    /// Returns a disk with these blocks.
    pub fn with(blocks: Vec<Bytes>) -> Self {
        Self(Rc::new(RefCell::new(State {
            seen: blocks.clone(),
            image: Image {
                stored: blocks,
                waiting: Vec::new(),
            },
            is_writable: true,
            failing_read: None,
            is_gone: false,
            faults: Faults::default(),
            dice: Dice::new(1),
            writes: 0,
            flushes: 0,
            reads: 0,
            jobs: Default::default(),
            order: Dice::new(3),
            has_written: false,
            has_lost: false,
            has_ended: false,
            now: 0,
            log: Vec::new(),
            moments: None,
        })))
    }

    /// Returns another disk with what a read returns now.
    pub fn copy(&self) -> Self {
        Self::with(self.blocks())
    }

    /// Returns what a read returns now. No write may be in progress. So this also checks that none
    /// outlasts a request of a program.
    pub fn blocks(&self) -> Vec<Bytes> {
        assert!(!self.is_writing(), "a write is still in progress");
        self.0.borrow().seen.clone()
    }

    /// Returns whether a write has begun that is not finished.
    pub fn is_writing(&self) -> bool {
        let state = self.0.borrow();
        state.jobs.iter().flatten().any(|job| job.new.is_some())
    }

    /// Returns how many places are taken.
    pub fn taken(&self) -> usize {
        self.0.borrow().jobs.iter().flatten().count()
    }

    /// Returns how much time has passed.
    pub fn time(&self) -> u64 {
        self.0.borrow().now
    }

    /// Lets so much time pass.
    pub fn wait(&self, time: u64) {
        self.0.borrow_mut().now += time;
    }

    /// The server between the disk and the file server has ended, and forgets every request. The
    /// disk has carried out some of them.
    pub fn forget_requests(&self) {
        let mut state = self.0.borrow_mut();
        state.end_writes();
        state.jobs = Default::default();
        state.has_lost = false;
    }

    /// Changes a block behind the back of the server.
    pub fn set(&self, block: u64, bytes: [u8; BLOCK]) {
        let mut state = self.0.borrow_mut();
        let bytes = Rc::new(bytes);
        state.seen[block as usize] = Rc::clone(&bytes);
        state.image.stored[block as usize] = bytes;
    }

    pub fn set_writable(&self, is_writable: bool) {
        self.0.borrow_mut().is_writable = is_writable;
    }

    /// Lets everything fail, or nothing any more.
    pub fn set_gone(&self, is_gone: bool) {
        self.0.borrow_mut().is_gone = is_gone;
    }

    /// Lets one read fail, after so many others.
    pub fn fail_read(&self, after: u64) {
        let mut state = self.0.borrow_mut();
        state.failing_read = Some(state.reads + after);
    }

    /// Lets no read fail any more. Returns whether one has.
    pub fn stop_failing(&self) -> bool {
        let mut state = self.0.borrow_mut();
        let failing = state.failing_read.take();
        failing.is_some_and(|failing| state.reads > failing)
    }

    /// Returns how large it is, unless it is gone.
    pub fn how_large(&self) -> Result<DiskSize, Broken> {
        let state = self.0.borrow();
        (!state.is_gone).then_some(()).ok_or(Broken)?;
        Ok(DiskSize {
            blocks: state.seen.len() as u64,
            is_writable: state.is_writable,
        })
    }

    /// Lets the next flush fail, as if a write before it had failed.
    pub fn lose_a_write(&self) {
        self.0.borrow_mut().has_lost = true;
    }

    pub fn set_faults(&self, faults: Faults, dice: Dice) {
        let mut state = self.0.borrow_mut();
        state.faults = faults;
        state.dice = dice;
    }

    /// Returns how many reads, writes and flushes there have been.
    pub fn counts(&self) -> [u64; 3] {
        let state = self.0.borrow();
        [state.reads, state.writes, state.flushes]
    }

    /// Returns what was written and flushed since the last time.
    pub fn take_log(&self) -> Vec<Option<(u64, u64)>> {
        std::mem::take(&mut self.0.borrow_mut().log)
    }

    /// Returns the disk at every moment since the last time, beginning with one now.
    pub fn take_moments(&self) -> Vec<Image> {
        let mut state = self.0.borrow_mut();
        let now = vec![state.image.clone()];
        state.moments.replace(now).unwrap_or_default()
    }
}

impl State {
    fn note(&mut self) {
        if let Some(moments) = &mut self.moments {
            moments.push(self.image.clone());
        }
    }

    /// Returns whether something fails now.
    fn fails(&mut self, times: u64) -> bool {
        self.is_gone || (times > 0 && self.dice.one_in(times))
    }

    /// Checks a request that is about to begin.
    fn check(&self, place: usize, first: u64, count: usize, writes: bool) {
        assert!((1..=MOST).contains(&count));
        let end = first + count as u64;
        assert!(end <= self.seen.len() as u64);
        assert!(self.jobs[place].is_none(), "place {place} is taken");
        for job in self.jobs.iter().flatten().filter(|job| !job.is_stored) {
            let is_apart = end <= job.first || job.first + job.count <= first;
            assert!(
                is_apart || !(writes || job.new.is_some()),
                "a block is written, and something else happens to it at the same time"
            );
        }
    }

    /// Carries out a request.
    fn carry_out(&mut self, place: usize) {
        let mut job = self.jobs[place].take().unwrap();
        if !job.is_done {
            job.is_done = true;
            let blocks = job.first as usize..(job.first + job.count) as usize;
            if let Some(new) = &job.new {
                for (block, bytes) in blocks.zip(new) {
                    self.write_block(block, bytes, job.fails);
                }
                self.has_lost |= job.fails;
            } else {
                job.read = self.seen[blocks].to_vec();
            }
        }
        self.jobs[place] = Some(job);
    }

    fn write_block(&mut self, block: usize, bytes: &Bytes, fails: bool) {
        if fails && (self.is_gone || self.dice.one_in(2)) {
            return;
        }
        let mut bytes = Rc::clone(bytes);
        if fails && self.dice.one_in(2) {
            // The block is a mixture then, also without a power cut.
            let mut mixture = *bytes;
            let old = Rc::clone(&self.seen[block]);
            let parts = mixture.chunks_mut(SECTOR).zip(old.chunks(SECTOR));
            for (part, old) in parts {
                if self.dice.one_in(2) {
                    part.copy_from_slice(old);
                }
            }
            bytes = Rc::new(mixture);
        }
        self.seen[block] = Rc::clone(&bytes);
        self.image.waiting.push((block, bytes));
        // The power can also fail between two blocks of one write.
        self.note();
    }

    /// Carries out some requests, in any order.
    fn work(&mut self) {
        while self.order.one_in(2) {
            let place = self.order.below(PLACES as u64) as usize;
            if self.jobs[place].is_some() {
                self.carry_out(place);
            }
        }
    }

    /// Some writes that nobody has flushed are lost, also those that had ended.
    fn lose(&mut self) {
        let mut dice = self.dice.clone();
        self.dice.next();
        self.image.settle(&mut dice);
        self.seen = self.image.stored.clone();
        self.note();
    }

    /// The server between has ended. Some writes in progress are carried out, and the others never.
    fn end_writes(&mut self) {
        for place in 0..PLACES {
            let Some(job) = &mut self.jobs[place] else {
                continue;
            };
            if job.new.is_some() && !job.is_stored {
                job.fails = true;
                if self.order.one_in(2) {
                    self.carry_out(place);
                }
                self.jobs[place].as_mut().unwrap().is_done = true;
            } else if job.new.is_none() {
                // The next server reads it once more.
                job.is_done = false;
            }
        }
        self.lose();
        self.has_written = false;
    }

    /// What happens before each call. An error is for this call.
    fn before(&mut self) -> Result<(), Broken> {
        self.work();
        let times = self.faults.ends;
        if times == 0 || !self.dice.one_in(times) {
            return Ok(());
        }
        let is_lost = self.has_written;
        self.end_writes();
        // The next server knows nothing about the past. Only this call fails.
        self.has_lost = false;
        if is_lost {
            self.has_ended = true;
            self.make_old();
            return Err(Broken);
        }
        Ok(())
    }

    /// Notes that everything in progress is from before a failure.
    fn make_old(&mut self) {
        for job in self.jobs.iter_mut().flatten() {
            job.is_old = true;
        }
    }

    /// Returns the error of a request. That of a read says nothing about the writes.
    fn fail(&mut self, is_write: bool) -> Result<(), Broken> {
        if is_write {
            self.make_old();
        }
        Err(Broken)
    }

    /// Begins something. Returns an error if that fails at once.
    fn begin(&mut self, place: usize, mut job: Job) -> Result<(), Broken> {
        job.end = self.now + 1;
        let is_at_once = job.fails && (self.is_gone || self.order.one_in(4));
        self.jobs[place] = Some(job);
        if is_at_once {
            self.carry_out(place);
            let is_write = self.jobs[place].take().unwrap().new.is_some();
            return self.fail(is_write);
        }
        Ok(())
    }
}

impl Blocks for Paper {
    /// Only a new file server asks. For it, all places are free, and nothing of the old one is in
    /// progress any more. But its first flush reports what the old one has lost.
    fn size(&mut self) -> Result<DiskSize, Broken> {
        let size = self.how_large()?;
        let mut state = self.0.borrow_mut();
        for place in 0..PLACES {
            if state.jobs[place].is_some() {
                state.carry_out(place);
            }
        }
        state.jobs = Default::default();
        Ok(size)
    }

    fn begin_read(&mut self, place: usize, first: u64, count: usize) -> Result<(), Broken> {
        let mut state = self.0.borrow_mut();
        state.check(place, first, count, false);
        let is_chosen = state.failing_read == Some(state.reads);
        state.reads += 1;
        state.before()?;
        let times = state.faults.reads;
        let job = Job {
            first,
            count: count as u64,
            new: None,
            read: Vec::new(),
            is_done: false,
            fails: state.fails(times) || is_chosen,
            is_stored: false,
            is_old: false,
            end: 0,
        };
        state.begin(place, job)
    }

    fn begin_write(&mut self, place: usize, first: u64, bytes: &[u8]) -> Result<(), Broken> {
        let mut state = self.0.borrow_mut();
        assert!(bytes.len().is_multiple_of(BLOCK));
        let count = bytes.len() / BLOCK;
        state.check(place, first, count, true);
        assert!(
            state.is_writable,
            "the server writes to a disk that it may only read"
        );
        assert!(
            !state.jobs.iter().flatten().any(|job| job.is_old),
            "after a failure, something from before is still in progress"
        );
        state.writes += 1;
        state.log.push(Some((first, count as u64)));
        state.before()?;
        state.has_written = true;
        let times = state.faults.writes;
        let blocks = bytes.as_chunks::<BLOCK>().0.iter();
        let job = Job {
            first,
            count: count as u64,
            new: Some(blocks.map(|bytes| Rc::new(*bytes)).collect()),
            read: Vec::new(),
            is_done: false,
            fails: state.fails(times),
            is_stored: false,
            is_old: false,
            end: 0,
        };
        state.begin(place, job)
    }

    fn finish(&mut self, place: usize, bytes: &mut [u8]) -> Result<(), Broken> {
        let mut state = self.0.borrow_mut();
        assert!(state.jobs[place].is_some(), "place {place} is free");
        bytes.fill(0xee);
        if let Err(Broken) = state.before() {
            state.jobs[place] = None;
            return Err(Broken);
        }
        state.carry_out(place);
        let job = state.jobs[place].take().unwrap();
        state.now = state.now.max(job.end);
        assert_eq!(bytes.len(), job.read.len() * BLOCK);
        let is_gone = state.is_gone && !job.is_stored;
        if job.fails || is_gone {
            // Otherwise the disk has noted that already, when it carried the write out.
            state.has_lost |= job.new.is_some() && !job.fails;
            return state.fail(job.new.is_some());
        }
        for (copy, block) in bytes.as_chunks_mut::<BLOCK>().0.iter_mut().zip(&job.read) {
            copy.copy_from_slice(&block[..]);
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Broken> {
        let mut state = self.0.borrow_mut();
        state.flushes += 1;
        state.log.push(None);
        state.before()?;
        // In any order.
        while let Some(place) = state.unfinished_write() {
            state.carry_out(place);
            let end = state.jobs[place].as_ref().unwrap().end;
            state.now = state.now.max(end);
        }
        state.now += 1;
        let times = state.faults.flushes;
        let has_lost = std::mem::take(&mut state.has_lost);
        if state.fails(times) || has_lost {
            if state.dice.one_in(2) {
                // It has given up, and a later flush does not store them any more. What it has
                // lost, it does not return either.
                state.lose();
            }
            state.has_written = false;
            return state.fail(true);
        }
        for (block, bytes) in std::mem::take(&mut state.image.waiting) {
            state.image.stored[block] = bytes;
        }
        for job in state.jobs.iter_mut().flatten() {
            job.is_stored = job.new.is_some();
        }
        state.has_written = false;
        state.note();
        Ok(())
    }

    fn has_lost(&mut self) -> bool {
        std::mem::take(&mut self.0.borrow_mut().has_ended)
    }
}

impl State {
    /// Returns any place with a write that the disk has not carried out.
    fn unfinished_write(&mut self) -> Option<usize> {
        let jobs = self.jobs.iter().enumerate();
        let writes = jobs.filter(|(_, job)| {
            job.as_ref()
                .is_some_and(|job| job.new.is_some() && !job.is_done)
        });
        let places: Vec<_> = writes.map(|(place, _)| place).collect();
        let index = self.order.below(places.len().max(1) as u64);
        places.get(index as usize).copied()
    }
}
