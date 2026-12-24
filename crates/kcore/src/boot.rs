//! Planning the use of RAM at boot: which part becomes a kernel object, and which
//! parts are left for Untypeds. The same for device memory. Only arithmetic on
//! addresses, so tests can try memory maps that no computer at hand has.
//!
//! `docs/design/boot.md` describes the steps that use this.

use crate::addr::{PhysAddr, SizeBits};
use crate::mem::Window;

/// Why the kernel cannot boot into the first program.
///
/// The first group is about the list of memory that the bootloader gives the kernel,
/// the second about the file of the first program, and the third about the tables of
/// the firmware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootError {
    /// A block of RAM or of other memory reaches past the last 64-bit address. The
    /// bootloader's list of memory is wrong.
    BlockTooHigh,
    /// Two blocks of free RAM overlap. The bootloader's list of RAM is wrong, or
    /// the kernel added a block twice.
    BlocksOverlap,
    /// The kernel added a block after it had taken RAM. This is a mistake in the
    /// kernel: it must add all blocks first.
    BlockTooLate,
    /// No free block has room for an object of this size, which must start at a
    /// multiple of its size. The computer needs more RAM.
    NotEnoughRam,
    /// Taking this object would split the free RAM into more than 32 pieces. This
    /// is a mistake in the kernel: it should take large objects before small
    /// ones, which leaves fewer gaps.
    TooManyPieces,
    /// The addresses that belong to devices would have more than 128 gaps between
    /// them. The bootloader's list of memory has too many entries.
    TooManyGaps,

    /// The file does not start with the four bytes that mark an ELF file. It is
    /// not a program, or it is damaged.
    NotElf,
    /// The file ends before its headers or one of its segments do. It was
    /// probably cut short, so build or copy it again.
    CutShort,
    /// The program is for a 32-bit processor. Build it for `x86_64`.
    Not64Bit,
    /// The program is for a processor that stores the highest byte of a number
    /// first. Build it for `x86_64`.
    NotLittleEndian,
    /// The program is for another kind of processor. Build it for `x86_64`.
    WrongProcessor,
    /// The file has a version of the ELF format other than 1, the only one there
    /// is. It is damaged.
    UnknownVersion,
    /// The program has no fixed addresses: it is a library, an unlinked object
    /// file, or a program that can run anywhere. Link it with fixed addresses,
    /// for example with `-C relocation-model=static`.
    NotFixedAddress,
    /// The entries of the segment table do not have 56 bytes. The file is
    /// damaged.
    WrongEntrySize,
    /// A segment has more bytes in the file than it has in RAM. The file is
    /// damaged.
    SegmentTooSmall,
    /// A segment does not start at a multiple of 4,096. Align the sections in the
    /// program's linker script.
    SegmentNotAligned,
    /// A segment does not lie between `0x1000` and `0x7fff_0000_0000`. Change the
    /// start address in the program's linker script.
    SegmentOutOfRange,
    /// Two segments have bytes in the same 4 KiB, which can have only one kind of
    /// access. Align the sections in the program's linker script.
    SegmentsOverlap,
    /// A segment is both writable and executable. Separate code and variables in
    /// the program's linker script.
    WritableAndExecutable,
    /// The first instruction does not lie in an executable segment. Check the
    /// entry point in the program's linker script.
    EntryNotExecutable,

    /// A table of the firmware does not start with the letters for its kind. The
    /// address that led to it is wrong, or the table is damaged.
    WrongSignature,
    /// A table of the firmware ends before its header or one of its entries does.
    /// The table is damaged.
    TableCutShort,
    /// A table of the firmware claims to have more than 16 MiB. It is damaged.
    TableTooLong,
    /// The bytes of a table of the firmware do not add up to 0. It is damaged.
    WrongChecksum,
    /// The firmware does not say where the list of its tables is.
    NoTableList,
    /// The firmware lists no interrupt controller for devices (I/O APIC). The kernel
    /// needs one.
    NoController,
    /// The firmware lists more than 8 interrupt controllers for devices.
    TooManyControllers,
    /// The firmware lists an interrupt controller at an impossible address, or two
    /// with the same registers or the same first line.
    WrongController,
    /// The firmware describes a kind of line for one of the numbers 0 to 15 that does
    /// not exist.
    WrongWiring,
}

/// A block of free RAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    /// The first byte.
    pub start: PhysAddr,
    /// The number of bytes.
    pub len: u64,
}

impl Block {
    /// A block without bytes, for places that are not in use.
    const NONE: Self = Self {
        start: PhysAddr::new(0),
        len: 0,
    };

    /// Returns the block from one raw address up to another one, or a block
    /// without bytes if there is nothing in between.
    const fn between(start: u64, end: u64) -> Self {
        Self {
            start: PhysAddr::new(start),
            len: end.saturating_sub(start),
        }
    }

    /// Returns the raw address after the last byte. [`FreeRam::add`] has checked
    /// that it fits in 64 bits.
    const fn end(self) -> u64 {
        self.start.raw().saturating_add(self.len)
    }

    /// Finds the first place for an object of size `size` in the block.
    fn place(self, size: SizeBits) -> Option<PhysAddr> {
        let start = self.start.align_up(size)?;
        let end = start.checked_add(size.bytes())?;
        if end.raw() <= self.end() {
            Some(start)
        } else {
            None
        }
    }

    /// Returns what is left before and after an object that [`Block::place`] has
    /// put into the block.
    const fn around(self, object: PhysAddr, size: SizeBits) -> (Self, Self) {
        let object_end = object.raw().saturating_add(size.bytes());
        (
            Self::between(self.start.raw(), object.raw()),
            Self::between(object_end, self.end()),
        )
    }

    /// Finds the largest power of two, of at least 4 KiB, that fits into the
    /// block at a multiple of itself. If it fits at several places, returns the
    /// first one.
    fn largest_part(self) -> Option<(PhysAddr, SizeBits)> {
        // Nothing larger than the block fits into it. Half of that limit always
        // fits, so the loop runs at most twice.
        let limit = u8::try_from(self.len.checked_ilog2()?).ok()?;
        let mut bits = limit.min(SizeBits::MAX.bits());
        while bits >= SizeBits::PAGE.bits() {
            let size = SizeBits::new(bits)?;
            if let Some(start) = self.place(size) {
                return Some((start, size));
            }
            bits = bits.saturating_sub(1);
        }
        None
    }

    /// Reports whether any whole page lies in the block.
    fn has_page(self) -> bool {
        self.place(SizeBits::PAGE).is_some()
    }
}

/// The most places of a [`BlockList`].
const MAX_LIST: usize = 64;

/// The most pieces that [`FreeRam::take`] leaves. Splitting the rest into Untypeds
/// adds at most one piece for each, so they always fit into a [`BlockList`].
const MAX_PIECES: usize = MAX_LIST / 2;

/// A list of blocks that do not overlap, in address order.
#[derive(Clone, Copy, Debug)]
struct BlockList {
    /// The blocks, followed by places that are not in use.
    items: [Block; MAX_LIST],
    /// How many places are in use.
    count: usize,
}

impl BlockList {
    /// A list without blocks.
    const EMPTY: Self = Self {
        items: [Block::NONE; MAX_LIST],
        count: 0,
    };

    /// Returns the blocks.
    fn all(&self) -> &[Block] {
        self.items.get(..self.count).unwrap_or(&[])
    }

    /// Returns block number `index`, or `None` after the last one.
    fn get(&self, index: usize) -> Option<Block> {
        self.all().get(index).copied()
    }

    /// Adds a block in its place. The caller checks that there is room.
    fn insert(&mut self, block: Block) {
        assert!(self.count < MAX_LIST, "the list of free RAM is full");
        // Each block after the new one moves up by one place.
        let mut new = block;
        let mut index = 0;
        while index < self.count {
            if let Some(item) = self.items.get_mut(index)
                && item.start > new.start
            {
                core::mem::swap(item, &mut new);
            }
            index = index.saturating_add(1);
        }
        if let Some(item) = self.items.get_mut(self.count) {
            *item = new;
            self.count = self.count.saturating_add(1);
        }
    }

    /// Takes block number `index` out of the list.
    fn remove(&mut self, index: usize) {
        let mut to = index;
        while to < self.count {
            let next = to.saturating_add(1);
            let block = self.get(next).unwrap_or(Block::NONE);
            if let Some(item) = self.items.get_mut(to) {
                *item = block;
            }
            to = next;
        }
        if index < self.count {
            self.count = self.count.saturating_sub(1);
        }
    }
}

/// The free blocks of RAM, and what has been taken from them.
///
/// Use it in three phases: add all blocks, take RAM for kernel objects, split the
/// rest into Untypeds.
///
/// # Examples
/// ```
/// use kcore::addr::{PhysAddr, SizeBits};
/// use kcore::boot::{Block, FreeRam};
///
/// let mut ram = FreeRam::new();
/// // 24 KiB, and a few bytes on both sides that are no whole page.
/// ram.add(Block { start: PhysAddr::new(0x1ff0), len: 0x6020 }).unwrap();
///
/// // 16 KiB fit only at a multiple of 16 KiB. The 8 KiB before that stay free.
/// let size = |bits| SizeBits::new(bits).unwrap();
/// assert_eq!(ram.take(size(14)), Ok(PhysAddr::new(0x4000)));
/// assert_eq!(ram.next_untyped(), Some((PhysAddr::new(0x2000), size(13))));
/// assert_eq!(ram.next_untyped(), None);
///
/// // `blocks` still describes all of it.
/// let all = Block { start: PhysAddr::new(0x2000), len: 0x6000 };
/// assert_eq!(ram.blocks(), [all]);
/// ```
#[derive(Debug)]
pub struct FreeRam {
    /// The blocks that were added.
    blocks: BlockList,
    /// The parts of them that nobody has taken.
    pieces: BlockList,
    /// Whether RAM was taken, so that no block can be added any more.
    in_use: bool,
}

impl Default for FreeRam {
    fn default() -> Self {
        Self::new()
    }
}

impl FreeRam {
    /// The most blocks it keeps: as many as a [`Window`] can cover.
    pub const MAX_BLOCKS: usize = Window::MAX_BLOCKS;

    /// Starts without any RAM.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            blocks: BlockList::EMPTY,
            pieces: BlockList::EMPTY,
            in_use: false,
        }
    }

    /// Adds a block, cut down to whole pages. Keeps only the
    /// [`FreeRam::MAX_BLOCKS`] largest blocks, and of two equal ones the first.
    /// A block that is left out, or that contains no whole page, is no error.
    ///
    /// # Errors
    /// - `BlockTooLate` after RAM was taken.
    /// - `BlockTooHigh` if the block reaches past the last 64-bit address.
    /// - `BlocksOverlap` if it shares a page with a block that it keeps.
    pub fn add(&mut self, block: Block) -> Result<(), BootError> {
        if self.in_use {
            return Err(BootError::BlockTooLate);
        }
        let Some(end) = block.start.checked_add(block.len) else {
            return Err(BootError::BlockTooHigh);
        };
        let Some(start) = block.start.align_up(SizeBits::PAGE) else {
            return Ok(());
        };
        let block = Block::between(start.raw(), end.align_down(SizeBits::PAGE).raw());
        if block.len == 0 {
            return Ok(());
        }
        let mut smallest: Option<(usize, u64)> = None;
        let mut index = 0;
        while let Some(other) = self.blocks.get(index) {
            if block.start.raw() < other.end() && other.start.raw() < block.end() {
                return Err(BootError::BlocksOverlap);
            }
            let is_smaller = match smallest {
                Some((_, len)) => other.len < len,
                None => true,
            };
            if is_smaller {
                smallest = Some((index, other.len));
            }
            index = index.saturating_add(1);
        }
        if let Some((smallest, len)) = smallest
            && self.blocks.count >= Self::MAX_BLOCKS
        {
            if block.len <= len {
                return Ok(());
            }
            self.blocks.remove(smallest);
        }
        self.blocks.insert(block);
        self.pieces = self.blocks;
        Ok(())
    }

    /// Returns the blocks in address order. Taking RAM does not change them: they
    /// include what was taken, because the kernel must still reach it.
    #[must_use]
    pub fn blocks(&self) -> &[Block] {
        self.blocks.all()
    }

    /// Takes `size` bytes at a multiple of `size`, from the largest piece of free
    /// RAM in which they fit. The RAM is not cleared.
    ///
    /// The part of the piece before the object stays free, unless it contains no
    /// whole page.
    ///
    /// # Errors
    /// Takes nothing and returns
    /// - `NotEnoughRam` if no piece has room.
    /// - `TooManyPieces` if more than 32 pieces would be left.
    pub fn take(&mut self, size: SizeBits) -> Result<PhysAddr, BootError> {
        let mut best: Option<(usize, Block, PhysAddr)> = None;
        let mut index = 0;
        while let Some(piece) = self.pieces.get(index) {
            let is_larger = match best {
                Some((_, other, _)) => piece.len > other.len,
                None => true,
            };
            if is_larger && let Some(object) = piece.place(size) {
                best = Some((index, piece, object));
            }
            index = index.saturating_add(1);
        }
        let Some((index, piece, object)) = best else {
            return Err(BootError::NotEnoughRam);
        };
        let (before, after) = piece.around(object, size);
        let (keep_before, keep_after) = (before.has_page(), after.len > 0);
        let others = self.pieces.count.saturating_sub(1);
        let left = others
            .saturating_add(usize::from(keep_before))
            .saturating_add(usize::from(keep_after));
        if left > MAX_PIECES {
            return Err(BootError::TooManyPieces);
        }
        self.in_use = true;
        self.pieces.remove(index);
        if keep_before {
            self.pieces.insert(before);
        }
        if keep_after {
            self.pieces.insert(after);
        }
        Ok(object)
    }

    /// Splits all that is left into the largest possible aligned powers of two, of
    /// at least 4 KiB, and returns them one by one, largest first. Of two equal
    /// ones, the one at the lower address comes first.
    ///
    /// Returns `None` when no whole page is left.
    pub fn next_untyped(&mut self) -> Option<(PhysAddr, SizeBits)> {
        let mut best: Option<(usize, Block, PhysAddr, SizeBits)> = None;
        let mut index = 0;
        while let Some(piece) = self.pieces.get(index) {
            if let Some((start, size)) = piece.largest_part() {
                let is_larger = match best {
                    Some((_, _, _, other)) => size > other,
                    None => true,
                };
                if is_larger {
                    best = Some((index, piece, start, size));
                }
            }
            index = index.saturating_add(1);
        }
        let (index, piece, start, size) = best?;
        self.in_use = true;
        self.pieces.remove(index);
        // A piece gets both parts at most once. After that, its largest part
        // always lies at the end that was cut.
        let (before, after) = piece.around(start, size);
        if before.has_page() {
            self.pieces.insert(before);
        }
        if after.has_page() {
            self.pieces.insert(after);
        }
        Some((start, size))
    }
}

/// The most gaps of [`DeviceMemory`]. The proofs start with at most three gaps and take
/// one range away, which leaves at most four. With all 128 places, they would need too
/// much memory.
const MAX_GAPS: usize = if cfg!(kani) { 4 } else { 128 };

/// How many powers of two there are up to the largest size, 2^47.
const SIZES: usize = 48;

/// The addresses that belong to devices: everything the processor can address, apart
/// from the ranges that the kernel keeps.
///
/// It is a list of gaps between those ranges. Each gap is split into **pieces**:
/// powers of two of at least 4 KiB that start at a multiple of their size. They
/// become Untypeds.
///
/// # Examples
/// ```
/// use kcore::boot::DeviceMemory;
///
/// let mut memory = DeviceMemory::new(0x1_0000);
/// // RAM from 0x2000 on. Its last page is not a whole one.
/// memory.keep(0x2000, 0x2800).unwrap();
///
/// let piece = |index, most| {
///     let (start, size) = memory.piece(index, most)?;
///     Some((start.raw(), size.bytes()))
/// };
/// assert_eq!(memory.count(), 4);
/// assert_eq!(piece(0, 4), Some((0, 0x2000)));
/// assert_eq!(piece(1, 4), Some((0x5000, 0x1000)));
/// assert_eq!(piece(2, 4), Some((0x6000, 0x2000)));
/// assert_eq!(piece(3, 4), Some((0x8000, 0x8000)));
/// // With room for three, the smallest one is left out.
/// assert_eq!(piece(1, 3), Some((0x6000, 0x2000)));
/// assert_eq!(piece(3, 3), None);
/// ```
#[derive(Clone, Copy, Debug)]
pub struct DeviceMemory {
    /// The gaps in the order of their addresses, followed by unused places. All
    /// consist of whole pages.
    gaps: [Block; MAX_GAPS],
    /// How many places are in use.
    count: usize,
}

impl DeviceMemory {
    /// Starts with everything from 0 to `end`, but at most 2^47 bytes and only
    /// whole pages.
    #[must_use]
    pub const fn new(end: u64) -> Self {
        let most = SizeBits::MAX.bytes();
        let end = if end < most { end } else { most };
        let end = PhysAddr::new(end).align_down(SizeBits::PAGE);
        // Written out, because a constant function cannot change one element.
        let whole = Block::between(0, end.raw());
        let mut gaps = [Block::NONE; MAX_GAPS];
        if let Some((first, _)) = gaps.split_first_mut() {
            *first = whole;
        }
        Self {
            gaps,
            count: if whole.len > 0 { 1 } else { 0 },
        }
    }

    /// Takes a range away, rounded up to whole Pages. Ranges can overlap, and one
    /// without bytes changes nothing.
    ///
    /// # Errors
    /// Takes nothing away and returns
    /// - `BlockTooHigh` if the range reaches past the last 64-bit address.
    /// - `TooManyGaps` if more than 128 gaps would be left.
    pub fn keep(&mut self, start: u64, len: u64) -> Result<(), BootError> {
        let end = start.checked_add(len).ok_or(BootError::BlockTooHigh)?;
        if len == 0 {
            return Ok(());
        }
        let start = PhysAddr::new(start).align_down(SizeBits::PAGE).raw();
        // In the last page of all, the next multiple does not fit in 64 bits. No gap
        // reaches that far.
        let end = match PhysAddr::new(end).align_up(SizeBits::PAGE) {
            Some(end) => end.raw(),
            None => u64::MAX,
        };
        let mut rest = Self {
            gaps: [Block::NONE; MAX_GAPS],
            count: 0,
        };
        let mut index = 0;
        while let Some(gap) = self.gap(index) {
            rest.push(Block::between(gap.start.raw(), gap.end().min(start)))?;
            rest.push(Block::between(gap.start.raw().max(end), gap.end()))?;
            index = index.saturating_add(1);
        }
        *self = rest;
        Ok(())
    }

    /// Returns how many pieces there are.
    #[must_use]
    pub fn count(&self) -> usize {
        let mut pieces = Pieces::new(self);
        let mut count: usize = 0;
        while pieces.next().is_some() {
            count = count.saturating_add(1);
        }
        count
    }

    /// Returns piece `index` in the order of addresses, without the smallest ones if
    /// there are more than `most`. Of pieces with the same size, those at higher
    /// addresses are left out first.
    #[must_use]
    pub fn piece(&self, index: usize, most: usize) -> Option<(PhysAddr, SizeBits)> {
        let (least, mut left_of_least) = self.smallest_kept(most)?;
        let mut left = index;
        let mut pieces = Pieces::new(self);
        while let Some((start, size)) = pieces.next() {
            if size < least {
                continue;
            }
            if size == least {
                if left_of_least == 0 {
                    continue;
                }
                left_of_least = left_of_least.saturating_sub(1);
            }
            if left == 0 {
                return Some((start, size));
            }
            left = left.saturating_sub(1);
        }
        None
    }

    /// Returns the size of the smallest pieces that are among the `most` largest, and
    /// how many of that size are. `None` if there is no piece or none may stay.
    fn smallest_kept(&self, most: usize) -> Option<(SizeBits, usize)> {
        // How many pieces there are of each size, by its power of two.
        let mut counts: [usize; SIZES] = [0; SIZES];
        let mut pieces = Pieces::new(self);
        while let Some((_, size)) = pieces.next() {
            if let Some(count) = counts.get_mut(usize::from(size.bits())) {
                *count = count.saturating_add(1);
            }
        }
        let mut room = most;
        let mut found = None;
        let mut bits = SizeBits::MAX.bits();
        while bits >= SizeBits::PAGE.bits() {
            let count = counts.get(usize::from(bits)).copied().unwrap_or(0);
            let kept = count.min(room);
            if kept > 0 {
                found = Some((SizeBits::new(bits)?, kept));
            }
            room = room.saturating_sub(kept);
            bits = bits.saturating_sub(1);
        }
        found
    }

    /// Returns gap number `index`, or `None` after the last one.
    fn gap(&self, index: usize) -> Option<Block> {
        if index < self.count {
            self.gaps.get(index).copied()
        } else {
            None
        }
    }

    /// Adds a gap after all others, unless it has no bytes.
    fn push(&mut self, gap: Block) -> Result<(), BootError> {
        if gap.len == 0 {
            return Ok(());
        }
        let place = self.gaps.get_mut(self.count);
        *place.ok_or(BootError::TooManyGaps)? = gap;
        self.count = self.count.saturating_add(1);
        Ok(())
    }
}

/// A way through the pieces of [`DeviceMemory`], in the order of their addresses.
struct Pieces<'a> {
    /// What is split.
    memory: &'a DeviceMemory,
    /// The number of the gap that is being split.
    gap: usize,
    /// How many bytes of it have been returned.
    done: u64,
}

impl<'a> Pieces<'a> {
    /// Starts at the lowest address.
    const fn new(memory: &'a DeviceMemory) -> Self {
        Self {
            memory,
            gap: 0,
            done: 0,
        }
    }

    /// Returns the next piece: the largest one that can start directly after the last
    /// one.
    fn next(&mut self) -> Option<(PhysAddr, SizeBits)> {
        loop {
            let gap = self.memory.gap(self.gap)?;
            let start = PhysAddr::new(gap.start.raw().saturating_add(self.done));
            let rest = gap.len.saturating_sub(self.done);
            if let Some(size) = largest_at(start, rest) {
                self.done = self.done.saturating_add(size.bytes());
                return Some((start, size));
            }
            self.gap = self.gap.saturating_add(1);
            self.done = 0;
        }
    }
}

/// Returns the largest power of two, of at least 4 KiB, that divides `start` and is
/// at most `len`.
fn largest_at(start: PhysAddr, len: u64) -> Option<SizeBits> {
    let most = len.checked_ilog2()?.min(start.raw().trailing_zeros());
    let bits = u8::try_from(most).ok()?.min(SizeBits::MAX.bits());
    let size = SizeBits::new(bits)?;
    if size >= SizeBits::PAGE {
        Some(size)
    } else {
        None
    }
}

/// Returns the size of the first program's CapTable for `ram` bytes of RAM: one
/// slot for every 4 KiB, rounded down to a power of two, and at least 512. The
/// table's header takes the place of one of them.
///
/// # Examples
/// ```
/// // 512 MiB give 2^17 slots of 64 bytes.
/// assert_eq!(kcore::boot::table_size(512 << 20).bits(), 17 + 6);
/// ```
#[must_use]
pub fn table_size(ram: u64) -> SizeBits {
    /// The fewest slots, 512, as a power of two.
    const LEAST: u32 = 9;
    let slots = ram >> SizeBits::PAGE.bits();
    let bits = slots.checked_ilog2().unwrap_or(0).max(LEAST);
    let bits = bits.saturating_add(u32::from(SizeBits::SMALL_OBJECT.bits()));
    let size = match u8::try_from(bits) {
        Ok(bits) => SizeBits::new(bits),
        Err(_) => None,
    };
    // More RAM than any processor can address would give a larger table.
    size.unwrap_or(SizeBits::MAX)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    fn bits(bits: u8) -> SizeBits {
        SizeBits::new(bits).unwrap()
    }

    fn block(start: u64, len: u64) -> Block {
        Block {
            start: PhysAddr::new(start),
            len,
        }
    }

    fn ram(blocks: &[(u64, u64)]) -> FreeRam {
        let mut ram = FreeRam::new();
        for (start, len) in blocks {
            ram.add(block(*start, *len)).unwrap();
        }
        ram
    }

    /// Returns all Untypeds as raw addresses and powers of two.
    fn untypeds(ram: &mut FreeRam) -> Vec<(u64, u8)> {
        let mut found = Vec::new();
        while let Some((start, size)) = ram.next_untyped() {
            found.push((start.raw(), size.bits()));
        }
        found
    }

    #[test]
    fn blocks_are_cut_to_whole_pages_and_sorted() {
        let ram = ram(&[
            (0x9001, 0x2fff),
            (0x1000, 0x1000),
            (0x4fff, 0x1002),
            (0x20, 0x1fdf - 0x20),
        ]);
        // The last one contains no whole page, although it is longer than one.
        let expected = [
            block(0x1000, 0x1000),
            block(0x5000, 0x1000),
            block(0xa000, 0x2000),
        ];
        assert_eq!(ram.blocks(), expected);
    }

    #[test]
    fn a_block_without_a_whole_page_is_ignored() {
        let ram = ram(&[(0x1001, 0x1fff - 1), (0, 0), (u64::MAX, 0), (0x3000, 0xfff)]);
        assert_eq!(ram.blocks(), []);
    }

    #[test]
    fn blocks_may_touch_but_not_overlap() {
        let mut ram = ram(&[(0x4000, 0x2000), (0x6000, 0x1000), (0x3000, 0x1000)]);
        let overlap = Err(BootError::BlocksOverlap);
        assert_eq!(ram.add(block(0x5000, 0x1000)), overlap);
        assert_eq!(ram.add(block(0, 0x10_0000)), overlap);
        assert_eq!(ram.add(block(0x2000, 0x1001)), Ok(()));
        assert_eq!(ram.blocks().len(), 4);
        // Blocks that touch stay separate, as in a `Window`.
        assert_eq!(ram.take(bits(14)), Err(BootError::NotEnoughRam));
    }

    #[test]
    fn a_block_ends_at_most_at_the_last_address() {
        let mut ram = FreeRam::new();
        let high = block(u64::MAX - 0xfff, 0x1000);
        assert_eq!(ram.add(high), Err(BootError::BlockTooHigh));
        assert_eq!(ram.add(block(u64::MAX - 0x1fff, 0x1fff)), Ok(()));
        assert_eq!(ram.blocks(), [block(u64::MAX - 0x1fff, 0x1000)]);
        assert_eq!(ram.take(bits(12)), Ok(PhysAddr::new(u64::MAX - 0x1fff)));
    }

    #[test]
    fn only_the_16_largest_blocks_stay() {
        // Block number n, from 1 on, has n pages and starts at n MiB.
        let at = |n: u64| (n << 20, n * 0x1000);
        let upwards: Vec<_> = (1..=20).map(at).collect();
        let downwards: Vec<_> = (1..=20).rev().map(at).collect();
        let expected: Vec<_> = (5..=20).map(at).map(|(s, l)| block(s, l)).collect();
        assert_eq!(ram(&upwards).blocks(), expected);
        assert_eq!(ram(&downwards).blocks(), expected);
        // A block as large as the smallest one does not replace it.
        let mut ram = ram(&upwards);
        ram.add(block(0, 0x5000)).unwrap();
        assert_eq!(ram.blocks(), expected);
    }

    #[test]
    fn no_block_can_be_added_after_taking() {
        let mut first = ram(&[(0x1000, 0x2000)]);
        first.take(bits(12)).unwrap();
        let more = block(0x10_0000, 0x1000);
        assert_eq!(first.add(more), Err(BootError::BlockTooLate));
        let mut second = ram(&[(0x1000, 0x2000)]);
        // A `take` that fails takes nothing.
        assert_eq!(second.take(bits(13)), Err(BootError::NotEnoughRam));
        assert_eq!(second.add(more), Ok(()));
        second.next_untyped().unwrap();
        assert_eq!(
            second.add(block(0x20_0000, 1)),
            Err(BootError::BlockTooLate)
        );
    }

    #[test]
    fn take_uses_the_largest_piece_in_which_the_object_fits() {
        let mut ram = ram(&[(0x1000, 0x7000), (0x1_0000, 0x4000)]);
        // The gap before 0x4000 stays free.
        assert_eq!(ram.take(bits(14)), Ok(PhysAddr::new(0x4000)));
        assert_eq!(ram.take(bits(12)), Ok(PhysAddr::new(0x1_0000)));
        // Pieces of 0x3000 bytes at 0x1000 and at 0x11000. The lower one wins.
        assert_eq!(ram.take(bits(12)), Ok(PhysAddr::new(0x1000)));
        assert_eq!(ram.take(bits(12)), Ok(PhysAddr::new(0x1_1000)));
        assert_eq!(untypeds(&mut ram), [(0x2000, 13), (0x1_2000, 13)]);

        // The largest block has 20 KiB, but no 16 KiB at a multiple of 16 KiB.
        let mut ram = self::ram(&[(0x1000, 0x5000), (0x1_0000, 0x4000)]);
        assert_eq!(ram.take(bits(14)), Ok(PhysAddr::new(0x1_0000)));
    }

    #[test]
    fn small_objects_share_a_page_and_lose_only_its_rest() {
        let mut ram = ram(&[(0x1000, 0x3000)]);
        assert_eq!(ram.take(bits(11)), Ok(PhysAddr::new(0x1000)));
        assert_eq!(ram.take(bits(6)), Ok(PhysAddr::new(0x1800)));
        assert_eq!(ram.take(bits(12)), Ok(PhysAddr::new(0x2000)));
        assert_eq!(untypeds(&mut ram), [(0x3000, 12)]);

        // The rest of the last page is good enough for a small object.
        let mut ram = self::ram(&[(0x1000, 0x1000)]);
        assert_eq!(ram.take(bits(11)), Ok(PhysAddr::new(0x1000)));
        assert_eq!(ram.take(bits(11)), Ok(PhysAddr::new(0x1800)));
        assert_eq!(ram.take(bits(0)), Err(BootError::NotEnoughRam));
    }

    #[test]
    fn the_rest_is_split_into_aligned_powers_of_two() {
        let mut ram = ram(&[(0x3000, 0xf000), (0x10_0000, 0x3000)]);
        let expected = [
            (0x8000, 15),
            (0x4000, 14),
            (0x1_0000, 13),
            (0x10_0000, 13),
            (0x3000, 12),
            (0x10_2000, 12),
        ];
        assert_eq!(untypeds(&mut ram), expected);
        assert_eq!(ram.next_untyped(), None);
    }

    #[test]
    fn no_untyped_is_larger_than_the_largest_size() {
        let mut ram = ram(&[(1 << 47, 5 << 47)]);
        let expected = [1, 2, 3, 4, 5].map(|n: u64| (n << 47, 47));
        assert_eq!(untypeds(&mut ram), expected);
    }

    #[test]
    fn too_many_gaps_are_an_error_that_loses_nothing() {
        let mut ram = ram(&[(0x1000, 0x40_0000)]);
        // 4 KiB and then 8 KiB: each pair leaves a gap of 4 KiB.
        let mut taken = 0;
        let error = loop {
            let size = bits(if taken % 3 == 0 { 12 } else { 13 });
            match ram.take(size) {
                Ok(_) => taken += size.bytes() >> 12,
                Err(error) => break error,
            }
        };
        assert_eq!(error, BootError::TooManyPieces);
        assert_eq!(ram.pieces.count, MAX_PIECES);
        let left: u64 = untypeds(&mut ram).iter().map(|(_, bits)| 1 << bits).sum();
        assert_eq!(left + taken * 0x1000, 0x40_0000);
    }

    /// Returns the pieces of device memory as raw addresses and powers of two.
    fn pieces(memory: &DeviceMemory, most: usize) -> Vec<(u64, u8)> {
        let mut found = Vec::new();
        while let Some((start, size)) = memory.piece(found.len(), most) {
            found.push((start.raw(), size.bits()));
        }
        found
    }

    #[test]
    fn device_memory_is_what_nobody_keeps() {
        let mut memory = DeviceMemory::new(0x1_0fff);
        assert_eq!(pieces(&memory, 9), [(0, 16)]);
        // Rounded up to whole pages on both sides.
        memory.keep(0x2fff, 2).unwrap();
        assert_eq!(pieces(&memory, 9), [(0, 13), (0x4000, 14), (0x8000, 15)]);
        // Ranges that overlap, touch, and have no bytes.
        memory.keep(0x3000, 0x1800).unwrap();
        memory.keep(0x5000, 1).unwrap();
        memory.keep(0xa000, 0).unwrap();
        assert_eq!(pieces(&memory, 9), [(0, 13), (0x6000, 13), (0x8000, 15)]);
        assert_eq!(memory.count(), 3);
        // One that ends behind all gaps, and one that covers everything.
        memory.keep(0x9000, 1 << 50).unwrap();
        assert_eq!(pieces(&memory, 9), [(0, 13), (0x6000, 13), (0x8000, 12)]);
        memory.keep(0, 1 << 20).unwrap();
        assert_eq!((memory.count(), memory.piece(0, 9)), (0, None));
        memory.keep(0, 1 << 20).unwrap();
        assert_eq!(memory.count(), 0);
    }

    #[test]
    fn device_memory_ends_where_addresses_do() {
        for end in [1 << 47, (1 << 47) + 0x5000, u64::MAX] {
            assert_eq!(pieces(&DeviceMemory::new(end), 9), [(0, 47)]);
        }
        assert_eq!(pieces(&DeviceMemory::new((1 << 47) - 1), 1), [(0, 46)]);
        for end in [0, 1, 0xfff] {
            assert_eq!(DeviceMemory::new(end).count(), 0);
        }
        let mut memory = DeviceMemory::new(1 << 47);
        // The last byte of all is no end that fits.
        let too_high = memory.keep(u64::MAX, 1);
        assert_eq!(too_high, Err(BootError::BlockTooHigh));
        assert_eq!(memory.keep(5, u64::MAX), Err(BootError::BlockTooHigh));
        assert_eq!(pieces(&memory, 9), [(0, 47)]);
        assert_eq!(memory.keep(u64::MAX - 1, 1), Ok(()));
        assert_eq!(pieces(&memory, 9), [(0, 47)]);
        assert_eq!(memory.keep(0x1000, u64::MAX - 0x1000), Ok(()));
        assert_eq!(pieces(&memory, 9), [(0, 12)]);
    }

    #[test]
    fn the_smallest_pieces_are_left_out_from_the_highest_address_on() {
        let mut memory = DeviceMemory::new(0x1_0000);
        memory.keep(0x3000, 0x1000).unwrap();
        memory.keep(0xe000, 0x1000).unwrap();
        let all = [
            (0, 13),
            (0x2000, 12),
            (0x4000, 14),
            (0x8000, 14),
            (0xc000, 13),
            (0xf000, 12),
        ];
        for most in [6, 7, usize::MAX] {
            assert_eq!(pieces(&memory, most), all);
        }
        assert_eq!(pieces(&memory, 5), all[..5]);
        assert_eq!(pieces(&memory, 4), [all[0], all[2], all[3], all[4]]);
        assert_eq!(
            pieces(&memory, 3),
            all[..1]
                .iter()
                .chain(&all[2..4])
                .copied()
                .collect::<Vec<_>>()
        );
        assert_eq!(pieces(&memory, 1), [(0x4000, 14)]);
        assert_eq!(pieces(&memory, 0), []);
        assert_eq!(memory.count(), 6);
    }

    #[test]
    fn too_many_gaps_are_an_error_that_changes_nothing() {
        let mut memory = DeviceMemory::new(1 << 30);
        for gap in 1..128 {
            memory.keep(gap * 0x2000, 1).unwrap();
        }
        let before = pieces(&memory, usize::MAX);
        assert_eq!(memory.keep(1 << 29, 1), Err(BootError::TooManyGaps));
        assert_eq!(pieces(&memory, usize::MAX), before);
        // This one makes a gap smaller, and the next one removes one.
        memory.keep((1 << 30) - 0x1000, 1).unwrap();
        memory.keep(0x3000, 1).unwrap();
        memory.keep(1 << 29, 1).unwrap();
    }

    /// Compares with a list that has one mark for each page.
    #[test]
    fn random_ranges_leave_exactly_the_other_pages() {
        const PAGES: u64 = 64;
        let mut numbers = crate::testing::Numbers(0x1234_5678_9abc_def1);
        let rounds = if cfg!(miri) { 3 } else { 300 };
        for _ in 0..rounds {
            let mut memory = DeviceMemory::new(PAGES * 0x1000);
            let mut kept = [false; 64];
            for _ in 0..numbers.below(12) {
                let start = numbers.below(PAGES * 0x1000);
                let len = numbers.below(0x4000);
                memory.keep(start, len).unwrap();
                for (page, mark) in (0..).zip(&mut kept) {
                    let is_apart = start + len <= page * 0x1000 || page * 0x1000 + 0xfff < start;
                    *mark |= len > 0 && !is_apart;
                }
            }
            let mut end = 0;
            for (start, bits) in pieces(&memory, usize::MAX) {
                assert!(start >= end && start % (1 << bits) == 0);
                assert!((end / 0x1000..start / 0x1000).all(|page| kept[page as usize]));
                end = start + (1 << bits);
                assert!((start / 0x1000..end / 0x1000).all(|page| !kept[page as usize]));
            }
            assert!((end / 0x1000..PAGES).all(|page| kept[page as usize]));
        }
    }

    /// Every page from which two ranges were taken is either in one of these ranges or
    /// in exactly one piece. So no device memory touches RAM.
    ///
    /// The proofs show this only in steps. This test tries the whole, for 5 pages and
    /// 55,225 pairs of ranges. Each range starts and ends 0, 1 or 4,095 bytes after the
    /// start of a page, or is one of four that reach far past the last page.
    #[test]
    fn a_page_is_either_kept_or_in_one_piece() {
        const PAGES: u64 = 5;
        let places = (0..=PAGES + 1).flat_map(|page| [0, 1, 4095].map(|byte| page * 4096 + byte));
        let places: Vec<u64> = places.collect();
        let mut ranges = std::vec![
            (0, u64::MAX),
            (4096, u64::MAX - 4096),
            (0x3001, 1 << 40),
            (u64::MAX - 1, 1),
        ];
        for (index, start) in places.iter().enumerate() {
            ranges.extend(places[index..].iter().map(|end| (*start, end - start)));
        }
        assert_eq!(ranges.len() * ranges.len(), 55_225);

        let touches = |(start, len): (u64, u64), page: u64| {
            len > 0 && start <= page * 4096 + 4095 && page * 4096 < start + len
        };
        let step = if cfg!(miri) { 29 } else { 1 };
        for one in ranges.iter().step_by(step) {
            for other in ranges.iter().step_by(step) {
                let mut memory = DeviceMemory::new(PAGES * 4096);
                memory.keep(one.0, one.1).unwrap();
                memory.keep(other.0, other.1).unwrap();
                let mut found = [0; PAGES as usize];
                for (start, bits) in pieces(&memory, usize::MAX) {
                    assert!(bits >= 12 && start % (1 << bits) == 0);
                    for page in start / 4096..(start + (1 << bits)) / 4096 {
                        found[page as usize] += 1;
                    }
                }
                for (page, found) in (0..).zip(found) {
                    let is_kept = touches(*one, page) || touches(*other, page);
                    assert_eq!(found, i32::from(!is_kept), "{one:x?} {other:x?} {page}");
                }
            }
        }
    }

    #[test]
    fn tables_have_a_slot_for_each_page_and_at_least_512() {
        let mib = 1 << 20;
        for (ram, slots) in [
            (0, 512),
            (2 * mib, 512),
            (4 * mib - 1, 512),
            (4 * mib, 1024),
            (512 * mib, 1 << 17),
            (700 * mib, 1 << 17),
            (16 * 1024 * mib, 1 << 22),
        ] {
            assert_eq!(table_size(ram).bytes(), slots * 64, "{ram:#x} bytes");
        }
        assert_eq!(table_size(u64::MAX), SizeBits::MAX);
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Any block that [`FreeRam`] can hold: its end fits in 64 bits.
    fn any_block() -> Block {
        let (start, end): (u64, u64) = (kani::any(), kani::any());
        // TRUST: `add` refuses a block that reaches past the last address, and
        // `around` returns only parts of one.
        kani::assume(start <= end);
        Block::between(start, end)
    }

    /// Returns any size there is.
    fn any_size() -> SizeBits {
        let size = SizeBits::new(kani::any());
        // TRUST: these are all sizes there are.
        kani::assume(size.is_some());
        size.unwrap_or(SizeBits::MAX)
    }

    /// An object lies in its block at a multiple of its size, and the parts around
    /// it are exactly the rest.
    #[kani::proof]
    fn splitting_a_block_loses_nothing() {
        let (block, size) = (any_block(), any_size());
        if let Some(object) = block.place(size) {
            assert!(object.is_aligned(size));
            let (before, after) = block.around(object, size);
            assert!(before.start == block.start);
            assert!(before.end() == object.raw());
            assert!(after.start.raw() == object.raw() + size.bytes());
            assert!(after.end() == block.end());
        }
    }

    /// `place` fails only if there is no room at any address, and otherwise finds
    /// the first one.
    #[kani::proof]
    fn the_first_place_is_found_if_there_is_any() {
        let (block, size) = (any_block(), any_size());
        let candidate = PhysAddr::new(kani::any());
        let fits = candidate.is_aligned(size)
            && candidate >= block.start
            && candidate.raw() <= block.end()
            && size.bytes() <= block.end() - candidate.raw();
        if fits {
            let found = block.place(size);
            assert!(found.is_some_and(|found| found <= candidate));
        }
    }

    // The next three proofs together say that every page is either kept or in exactly
    // one piece, so no device memory touches RAM:
    //
    // 1. At first, the gaps hold every whole page.
    // 2. Each `keep` takes exactly the pages away that its range touches. So after any
    //    number of them, the gaps hold the pages that nobody keeps.
    // 3. Each piece starts where the last one ended, and the last one in a gap ends
    //    with it. So the pieces hold each page of a gap once, and no other.
    //
    // **No tool checks how these three fit together.** That is the argument above. The
    // test `a_page_is_either_kept_or_in_one_piece` tries the whole for many pairs of
    // ranges. The argument also needs at most three gaps before each `keep`, which is
    // the bound of the proofs.

    /// Reports whether the gaps are as `keep` and `Pieces` need them: whole pages below
    /// 2^47, in the order of their addresses, and apart.
    fn is_in_order(memory: &DeviceMemory) -> bool {
        let mut last = 0;
        let mut is_in_order = memory.count <= MAX_GAPS;
        for index in 0..MAX_GAPS {
            if index < memory.count {
                let gap = memory.gaps[index];
                is_in_order &= gap.len > 0 && gap.len % 4096 == 0;
                is_in_order &= gap.start.raw() % 4096 == 0;
                is_in_order &= last <= gap.start.raw() && gap.end() <= 1 << 47;
                last = gap.end();
            }
        }
        is_in_order
    }

    /// Returns a memory with any gaps, at most `most`.
    fn any_memory(most: usize) -> DeviceMemory {
        let any_gap = |_| Block {
            start: PhysAddr::new(kani::any()),
            len: kani::any(),
        };
        let memory = DeviceMemory {
            gaps: core::array::from_fn(any_gap),
            count: kani::any(),
        };
        // TRUST: the bound of these proofs.
        kani::assume(memory.count <= most);
        // TRUST: the starting point of the proof by induction. The first two proofs
        // show that `new` and `keep` leave the gaps like this.
        kani::assume(is_in_order(&memory));
        memory
    }

    /// Returns the number of any page below 2^47.
    fn any_page() -> u64 {
        let page = kani::any();
        // TRUST: `is_in_order` shows that no gap lies higher.
        kani::assume(page < 1 << 35);
        page
    }

    /// Reports whether a page lies in a gap.
    fn has_page(memory: &DeviceMemory, page: u64) -> bool {
        let mut has_page = false;
        for index in 0..MAX_GAPS {
            if index < memory.count {
                let gap = memory.gaps[index];
                has_page |= gap.start.raw() <= page * 4096 && page * 4096 < gap.end();
            }
        }
        has_page
    }

    /// The first step: a new memory has every page that ends at or before its end.
    #[kani::proof]
    #[kani::unwind(5)]
    fn at_first_every_page_is_in_a_gap() {
        let end = kani::any();
        let memory = DeviceMemory::new(end);
        let page = any_page();
        assert!(memory.count <= 3 && is_in_order(&memory));
        assert!(has_page(&memory, page) == (page * 4096 + 4096 <= end));
    }

    /// The second step: `keep` takes exactly the pages away that the range touches. It
    /// fails only if the range reaches past the last address.
    #[kani::proof]
    #[kani::unwind(5)]
    fn a_range_takes_the_pages_that_it_touches() {
        let before = any_memory(3);
        let mut memory = before;
        let (start, len): (u64, u64) = (kani::any(), kani::any());
        if memory.keep(start, len).is_err() {
            assert!(start.checked_add(len).is_none());
            return;
        }
        let page = any_page();
        let is_touched = len > 0 && start <= page * 4096 + 4095 && page * 4096 < start + len;
        assert!(is_in_order(&memory));
        assert!(has_page(&memory, page) == (has_page(&before, page) && !is_touched));
    }

    /// The third step: from any place that is a multiple of 4,096 bytes into any gap,
    /// the next piece starts there and ends in the same gap, at such a place. At the
    /// end of a gap, the next one follows, and after the last gap nothing.
    #[kani::proof]
    #[kani::unwind(5)]
    fn each_piece_starts_where_the_last_one_ended() {
        // One more than before a `keep`, because that can cut a gap in two.
        let memory = any_memory(4);
        let (gap, done): (usize, u64) = (kani::any(), kani::any());
        // TRUST: a way through the pieces starts at the first gap, and the assertions
        // show that it never goes further than to the place after the last one.
        kani::assume(gap <= memory.count);
        let len = memory.gap(gap).map_or(0, |gap| gap.len);
        // TRUST: `done` is 0 at the start of a gap, and the assertions show that each
        // step leads to such a place again.
        kani::assume(done <= len && done % 4096 == 0);
        let mut pieces = Pieces {
            memory: &memory,
            gap,
            done,
        };
        let found = pieces.next();
        let (gap, done) = if done == len && gap < memory.count {
            (gap + 1, 0)
        } else {
            (gap, done)
        };
        assert!(pieces.gap == gap);
        if gap == memory.count {
            assert!(found.is_none() && pieces.done == 0);
            return;
        }
        assert!(found.is_some());
        if let Some((start, size)) = found {
            assert!(start.raw() == memory.gaps[gap].start.raw() + done);
            assert!(start.is_aligned(size) && size >= SizeBits::PAGE);
            assert!(pieces.done == done + size.bytes());
            assert!(pieces.done <= memory.gaps[gap].len);
        }
    }

    /// No part that is larger than the one found fits anywhere. The bound also
    /// proves that `largest_part` tries at most two sizes.
    #[kani::proof]
    #[kani::unwind(3)]
    fn the_largest_part_is_the_largest() {
        let (block, size) = (any_block(), any_size());
        // TRUST: smaller parts do not become Untypeds.
        kani::assume(size >= SizeBits::PAGE);
        if block.place(size).is_some() {
            let part = block.largest_part();
            assert!(matches!(part, Some((_, found)) if found >= size));
        }
    }
}
