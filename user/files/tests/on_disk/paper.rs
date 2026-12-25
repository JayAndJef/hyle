//! A disk on paper, which does everything that a real one can do wrong.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use files::{BLOCK, Blocks, Broken, DiskSize, MOST};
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
            log: Vec::new(),
            moments: None,
        })))
    }

    /// Returns another disk with what a read returns now.
    pub fn copy(&self) -> Self {
        Self::with(self.blocks())
    }

    /// Returns what a read returns now.
    pub fn blocks(&self) -> Vec<Bytes> {
        self.0.borrow().seen.clone()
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

    fn check(&self, first: u64, bytes: usize) {
        assert!(bytes > 0 && bytes.is_multiple_of(BLOCK) && bytes <= MOST * BLOCK);
        assert!(first + (bytes / BLOCK) as u64 <= self.seen.len() as u64);
    }
}

impl Blocks for Paper {
    fn size(&mut self) -> Result<DiskSize, Broken> {
        let state = self.0.borrow();
        if state.is_gone {
            return Err(Broken);
        }
        Ok(DiskSize {
            blocks: state.seen.len() as u64,
            is_writable: state.is_writable,
        })
    }

    fn read(&mut self, first: u64, bytes: &mut [u8]) -> Result<(), Broken> {
        let mut state = self.0.borrow_mut();
        state.check(first, bytes.len());
        let is_chosen = state.failing_read == Some(state.reads);
        state.reads += 1;
        let times = state.faults.reads;
        if state.fails(times) || is_chosen {
            bytes.fill(0xee);
            return Err(Broken);
        }
        let blocks = &state.seen[usize::try_from(first).unwrap()..];
        for (copy, block) in bytes.as_chunks_mut::<BLOCK>().0.iter_mut().zip(blocks) {
            copy.copy_from_slice(&block[..]);
        }
        Ok(())
    }

    fn write(&mut self, first: u64, bytes: &[u8]) -> Result<(), Broken> {
        let mut state = self.0.borrow_mut();
        state.check(first, bytes.len());
        assert!(
            state.is_writable,
            "the server writes to a disk that it may only read"
        );
        state.writes += 1;
        state.log.push(Some((first, (bytes.len() / BLOCK) as u64)));
        let times = state.faults.writes;
        let fails = state.fails(times);
        for (block, bytes) in (first as usize..).zip(bytes.as_chunks::<BLOCK>().0) {
            if fails && (state.is_gone || state.dice.one_in(2)) {
                continue;
            }
            let mut bytes = *bytes;
            if fails && state.dice.one_in(2) {
                // The block is a mixture then, also without a power cut.
                let old = Rc::clone(&state.seen[block]);
                let parts = bytes.chunks_mut(SECTOR).zip(old.chunks(SECTOR));
                for (part, old) in parts {
                    if state.dice.one_in(2) {
                        part.copy_from_slice(old);
                    }
                }
            }
            let bytes: Bytes = Rc::new(bytes);
            state.seen[block] = Rc::clone(&bytes);
            state.image.waiting.push((block, bytes));
            // The power can also fail between two blocks of one write.
            state.note();
        }
        if fails { Err(Broken) } else { Ok(()) }
    }

    fn flush(&mut self) -> Result<(), Broken> {
        let mut state = self.0.borrow_mut();
        state.flushes += 1;
        state.log.push(None);
        let times = state.faults.flushes;
        if state.fails(times) {
            if state.dice.one_in(2) {
                // It has given up, and a later flush does not store them any more. What it has
                // lost, it does not return either.
                let mut dice = state.dice.clone();
                state.dice.next();
                state.image.settle(&mut dice);
                state.seen = state.image.stored.clone();
                state.note();
            }
            return Err(Broken);
        }
        for (block, bytes) in std::mem::take(&mut state.image.waiting) {
            state.image.stored[block] = bytes;
        }
        state.note();
        Ok(())
    }
}
