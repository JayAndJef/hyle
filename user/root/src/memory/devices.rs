//! Device memory: which parts of it are Pages at the moment, and which of these are mapped.
//!
//! The kernel gives out Untypeds of device memory with up to 2^47 bytes. It makes Pages from
//! one only in the order of their addresses, and takes them back only all at once. So the
//! root program works with **pieces** of 1 MiB, of which it can have 63:
//!
//! - **A piece starts with the first Page in it that a program maps.** An Untyped is split
//!   into halves, and one of these again, until one of them is the piece. This one becomes 256
//!   Pages at once.
//! - **It ends with the last one.** Then its Pages are taken back. If the other half of the
//!   same Untyped is unused too, both are joined again, and so on upwards.
//!
//! Where the kernel gives out Untypeds that are smaller than a piece, no splitting is needed:
//! all of them that lie in the piece become Pages together. Such a piece can have holes.
//!
//! **What is limited:** the slots. Each piece has 256, whether or not all of its Pages exist.
//! Each Untyped that is split takes two, and there can be 127. For one piece alone, that is up
//! to 27 Untypeds. Pieces next to each other share most of them.
//!
//! **How much work it is.** Every search looks at each of the 150 Untypeds from the kernel, the
//! 63 pieces or the 127 pairs of halves at most once. To map or unmap a range concerns at most
//! 2 pieces.

use abi::{BootInfo, UntypedBlock};
use protocol::memory::{DEVICE_END, DeviceAccess, MAX_PIECES, PAGE_SIZE, PIECE_PAGES};

use super::ranges::Span;
use crate::machine::{DeviceNode, DevicePage, Machine, Place};

/// The size of a Page, as a power of two.
const PAGE_BITS: u32 = PAGE_SIZE.trailing_zeros();

/// The size of a piece, as a power of two.
const PIECE_BITS: u32 = PAGE_BITS + PIECE_PAGES.trailing_zeros();

/// How many pieces there can be.
const PIECES: usize = MAX_PIECES as usize;

/// How many Untypeds can be split at the same time. [`slots`](crate::slots) has two slots for
/// each.
const PAIRS: usize = 127;

/// An Untyped from the kernel, in 8 bytes.
#[derive(Clone, Copy, Debug)]
struct Block(u64);

impl Block {
    /// Holds nothing.
    const NONE: Self = Self(0);

    /// Keeps what the kernel says. Returns [`Block::NONE`] for something that the kernel never
    /// gives: a size that no Untyped of Pages has, or a start that is no multiple of the size.
    fn new(block: &UntypedBlock) -> Self {
        let size = u32::try_from(block.size).unwrap_or(0);
        let is_right = (PAGE_BITS..=DEVICE_END.trailing_zeros()).contains(&size)
            && block.start < DEVICE_END
            && block.start.trailing_zeros() >= size;
        if is_right {
            // The start is a multiple of 4,096, so its lowest bits are free.
            Self(block.start | block.size)
        } else {
            Self::NONE
        }
    }

    /// Returns its size, as a power of two. It is 0 for [`Block::NONE`].
    fn size(self) -> u32 {
        u32::try_from(self.0 % PAGE_SIZE).unwrap_or(0)
    }

    /// Returns its Pages, by their physical addresses.
    fn pages(self) -> Span {
        Span {
            first: self.0 / PAGE_SIZE,
            count: (1 << self.size()) / PAGE_SIZE,
        }
    }

    /// Returns whether all of a piece lies in it.
    fn has_piece(self, number: u32) -> bool {
        self.size() >= PIECE_BITS && self.pages().contains(u64::from(number) * PIECE_PAGES)
    }

    /// Returns whether it is only a part of a piece.
    fn is_part_of(self, number: u32) -> bool {
        let is_small = (PAGE_BITS..PIECE_BITS).contains(&self.size());
        is_small && self.pages().first / PIECE_PAGES == u64::from(number)
    }
}

/// What has been made from an Untyped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Use {
    /// Nothing.
    Free,
    /// Two halves, the pair with this index.
    Split(u8),
    /// Pages.
    Pages,
}

/// Two halves of an Untyped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pair {
    /// The Untyped that is split, or `None` if this entry is free.
    parent: Option<DeviceNode>,
    /// What has been made from the lower half and from the upper one.
    halves: [Use; 2],
}

impl Pair {
    /// An entry that is free.
    const NONE: Self = Self {
        parent: None,
        halves: [Use::Free; 2],
    };
}

/// A piece whose Pages exist.
#[derive(Clone, Copy, Debug)]
struct Piece {
    /// Its physical address, divided by 1 MiB.
    number: u32,
    /// One bit for each Page that is mapped. If there is none, this entry is free.
    mapped: [u32; 8],
}

impl Piece {
    /// An entry that is free.
    const NONE: Self = Self {
        number: 0,
        mapped: [0; 8],
    };

    /// Returns whether this entry is free.
    fn is_free(&self) -> bool {
        self.mapped == [0; 8]
    }

    /// Returns whether a Page is mapped.
    fn is_mapped(&self, index: u8) -> bool {
        let word = self.mapped.get(usize::from(index / 32));
        word.is_some_and(|word| word & (1 << (index % 32)) != 0)
    }

    /// Notes whether a Page is mapped.
    fn set_mapped(&mut self, index: u8, is_mapped: bool) {
        if let Some(word) = self.mapped.get_mut(usize::from(index / 32)) {
            let bit = 1 << (index % 32);
            *word = if is_mapped { *word | bit } else { *word & !bit };
        }
    }
}

/// Everything that the memory server knows about device memory. It takes about 4.5 KiB.
#[derive(Debug)]
pub(crate) struct Devices {
    /// The Untypeds from the kernel, by their addresses.
    blocks: [Block; BootInfo::MAX_DEVICES],
    /// What has been made from each of them.
    uses: [Use; BootInfo::MAX_DEVICES],
    /// The Untypeds that are split.
    pairs: [Pair; PAIRS],
    /// The pieces that exist.
    pieces: [Piece; PIECES],
}

/// Splits Pages into parts, one for each piece in which they lie, with the number of that one.
fn parts(pages: Span) -> impl Iterator<Item = (u32, Span)> {
    let last = pages.end().saturating_sub(1);
    (pages.first / PIECE_PAGES..=last / PIECE_PAGES).filter_map(move |number| {
        let piece = Span {
            first: number * PIECE_PAGES,
            count: PIECE_PAGES,
        };
        Some((u32::try_from(number).ok()?, piece.common(pages)?))
    })
}

/// Returns which Page of its piece this one is.
fn index_of(page: u64) -> u8 {
    u8::try_from(page % PIECE_PAGES).unwrap_or(u8::MAX)
}

/// Returns the half of an Untyped in which a piece lies. `size` is the size of the half.
fn half_with(pair: u8, number: u32, size: u32) -> DeviceNode {
    let is_upper = (number >> (size - PIECE_BITS)) & 1 != 0;
    DeviceNode::Half(pair * 2 + u8::from(is_upper))
}

impl Devices {
    /// Starts without device memory.
    pub(crate) const fn new() -> Self {
        Self {
            blocks: [Block::NONE; _],
            uses: [Use::Free; _],
            pairs: [Pair::NONE; _],
            pieces: [Piece::NONE; _],
        }
    }

    /// Notes the Untypeds from the kernel, sorted by their addresses. This comes before
    /// everything else.
    pub(crate) fn add(&mut self, devices: &[UntypedBlock]) {
        for (entry, block) in self.blocks.iter_mut().zip(devices) {
            *entry = Block::new(block);
        }
    }

    /// Returns whether all of these Pages are device memory that the kernel has given out.
    pub(crate) fn has(&self, pages: Span) -> bool {
        let mut next = pages.first;
        for block in &self.blocks {
            if block.size() > 0 && block.pages().contains(next) {
                next = block.pages().end();
            }
        }
        next >= pages.end()
    }

    /// Returns the entry of the piece with this number, if it exists.
    fn piece(&self, number: u32) -> Option<usize> {
        let mut pieces = self.pieces.iter();
        pieces.position(|piece| !piece.is_free() && piece.number == number)
    }

    /// Returns whether one of these Pages is mapped.
    pub(crate) fn is_mapped(&self, pages: Span) -> bool {
        parts(pages).any(|(number, part)| {
            let piece = self.piece(number).and_then(|entry| self.pieces.get(entry));
            piece.is_some_and(|piece| {
                (part.first..part.end()).any(|page| piece.is_mapped(index_of(page)))
            })
        })
    }

    /// Returns what has been made from an Untyped.
    fn use_of(&self, node: DeviceNode) -> Option<Use> {
        match node {
            DeviceNode::Boot(index) => self.uses.get(usize::from(index)).copied(),
            DeviceNode::Half(number) => {
                let pair = self.pairs.get(usize::from(number / 2))?;
                pair.halves.get(usize::from(number % 2)).copied()
            }
        }
    }

    /// Notes what has been made from an Untyped.
    fn set_use(&mut self, node: DeviceNode, new: Use) -> Option<()> {
        let entry = match node {
            DeviceNode::Boot(index) => self.uses.get_mut(usize::from(index)),
            DeviceNode::Half(number) => {
                let pair = self.pairs.get_mut(usize::from(number / 2))?;
                pair.halves.get_mut(usize::from(number % 2))
            }
        };
        *entry? = new;
        Some(())
    }

    /// Returns the smallest Untyped in which all of a piece lies, and its size as a power of
    /// two. That is the piece itself if it exists. Returns `None` if the kernel has given out
    /// only smaller ones there.
    fn smallest_with(&self, number: u32) -> Option<(DeviceNode, u32)> {
        let index = self.blocks.iter().position(|b| b.has_piece(number))?;
        let mut size = self.blocks.get(index)?.size();
        let mut node = DeviceNode::Boot(u8::try_from(index).ok()?);
        while let Use::Split(pair) = self.use_of(node)? {
            size = size.checked_sub(1).filter(|size| *size >= PIECE_BITS)?;
            node = half_with(pair, number, size);
        }
        Some((node, size))
    }

    /// Returns how many new pieces these Pages need, and how many Untypeds have to be split
    /// for them. All of the Pages are device memory.
    fn needs(&self, pages: Span) -> (usize, usize) {
        let (mut pieces, mut pairs) = (0, 0);
        // What the piece before needs.
        let mut before: Option<(DeviceNode, u32)> = None;
        for (number, _) in parts(pages) {
            if self.piece(number).is_some() {
                continue;
            }
            pieces += 1;
            let Some((node, size)) = self.smallest_with(number) else {
                continue;
            };
            let halvings = match before {
                // The first piece splits the same Untyped. The way to the second one leaves
                // that of the first one at the highest bit in which their numbers differ.
                Some((other, first)) if other == node => (first ^ number).ilog2(),
                _ => size - PIECE_BITS,
            };
            pairs += usize::try_from(halvings).unwrap_or(PAIRS);
            before = Some((node, number));
        }
        (pieces, pairs)
    }

    /// Returns whether there are slots for all pieces that these Pages need. All of them are
    /// device memory.
    pub(crate) fn has_room(&self, pages: Span) -> bool {
        let (pieces, pairs) = self.needs(pages);
        let free_pieces = self.pieces.iter().filter(|piece| piece.is_free()).count();
        let free_pairs = self.pairs.iter().filter(|pair| pair.parent.is_none());
        pieces <= free_pieces && pairs <= free_pairs.count()
    }

    /// Maps these Pages at the Page `target` of a program and at those after it, and returns
    /// the first one.
    ///
    /// They are [there](Self::has), none is [mapped](Self::is_mapped), there is
    /// [room](Self::has_room), and the program has the PageTables.
    pub(crate) fn map(
        &mut self,
        machine: &mut impl Machine,
        pages: Span,
        place: Place,
        target: u64,
        access: DeviceAccess,
    ) -> Option<DevicePage> {
        let mut result = None;
        for (number, part) in parts(pages) {
            let entry = match self.piece(number) {
                Some(entry) => entry,
                None => self.make_piece(machine, number)?,
            };
            let piece = self.pieces.get_mut(entry)?;
            for page in part.first..part.end() {
                let index = index_of(page);
                piece.set_mapped(index, true);
                let device = DevicePage {
                    piece: u8::try_from(entry).ok()?,
                    index,
                };
                let address = (target + (page - pages.first)) * PAGE_SIZE;
                machine.map_device(device, place, address, access);
                result = result.or(Some(device));
            }
        }
        result
    }

    /// Returns the number of the Page whose slot this is. Its piece exists.
    pub(crate) fn number_of(&self, page: DevicePage) -> Option<u64> {
        let piece = self.pieces.get(usize::from(page.piece))?;
        Some(u64::from(piece.number) * PIECE_PAGES + u64::from(page.index))
    }

    /// Unmaps these Pages, and returns how many pieces have disappeared.
    pub(crate) fn unmap(&mut self, machine: &mut impl Machine, pages: Span) -> u64 {
        let mut gone = 0;
        for (number, part) in parts(pages) {
            let entry = self.piece(number);
            let Some((entry, piece)) = entry.and_then(|e| Some((e, self.pieces.get_mut(e)?)))
            else {
                debug_assert!(false, "piece {number:#x} does not exist");
                continue;
            };
            for page in part.first..part.end() {
                let index = index_of(page);
                debug_assert!(piece.is_mapped(index), "Page {page:#x} is not mapped");
                piece.set_mapped(index, false);
                machine.unmap_device(DevicePage {
                    piece: u8::try_from(entry).unwrap_or(u8::MAX),
                    index,
                });
            }
            if piece.is_free() {
                self.end_piece(machine, number);
                gone += 1;
            }
        }
        gone
    }

    /// Makes the Pages of a piece, and returns its entry. The caller marks a Page as mapped
    /// before it does something else, because an entry without one is free.
    fn make_piece(&mut self, machine: &mut impl Machine, number: u32) -> Option<usize> {
        let entry = self.pieces.iter().position(Piece::is_free)?;
        let piece = u8::try_from(entry).ok()?;
        if let Some((mut node, mut size)) = self.smallest_with(number) {
            while size > PIECE_BITS {
                let index = self.pairs.iter().position(|pair| pair.parent.is_none())?;
                let pair = u8::try_from(index).ok()?;
                size -= 1;
                machine.split_device(node, size, pair * 2);
                self.set_use(node, Use::Split(pair))?;
                *self.pairs.get_mut(index)? = Pair {
                    parent: Some(node),
                    ..Pair::NONE
                };
                node = half_with(pair, number, size);
            }
            self.set_use(node, Use::Pages)?;
            let first = DevicePage { piece, index: 0 };
            machine.make_device_pages(node, first, u16::try_from(PIECE_PAGES).ok()?);
        } else {
            let mut blocks = self.blocks.iter().zip(&mut self.uses).zip(0..);
            for ((block, state), index) in &mut blocks {
                if block.is_part_of(number) {
                    let pages = block.pages();
                    let first = DevicePage {
                        piece,
                        index: index_of(pages.first),
                    };
                    let count = u16::try_from(pages.count).ok()?;
                    machine.make_device_pages(DeviceNode::Boot(index), first, count);
                    *state = Use::Pages;
                }
            }
        }
        self.pieces.get_mut(entry)?.number = number;
        Some(entry)
    }

    /// Takes back the Pages of a piece, of which none is mapped any more, and joins all halves
    /// that nobody needs now.
    fn end_piece(&mut self, machine: &mut impl Machine, number: u32) {
        let Some((mut node, _)) = self.smallest_with(number) else {
            for ((block, state), index) in self.blocks.iter().zip(&mut self.uses).zip(0..) {
                if block.is_part_of(number) {
                    machine.clear_device(DeviceNode::Boot(index));
                    *state = Use::Free;
                }
            }
            return;
        };
        loop {
            machine.clear_device(node);
            self.set_use(node, Use::Free);
            let DeviceNode::Half(half) = node else {
                return;
            };
            let Some(pair) = self.pairs.get_mut(usize::from(half / 2)) else {
                return;
            };
            if pair.halves != [Use::Free; 2] {
                return;
            }
            let Some(parent) = pair.parent.take() else {
                return;
            };
            node = parent;
        }
    }

    /// Checks the notes for a test, and returns all Pages that are mapped, by their numbers.
    ///
    /// # Panics
    /// If two notes contradict each other, or if something is split for nothing.
    #[cfg(feature = "fake")]
    pub(crate) fn check(&self, fake: &crate::fake::Fake) -> std::collections::BTreeSet<u64> {
        use std::vec::Vec;

        let boot = (0..=u8::MAX).map(DeviceNode::Boot).zip(self.uses);
        let halves = self.pairs.iter().flat_map(|pair| {
            let halves = pair.halves;
            if pair.parent.is_none() {
                assert_eq!(halves, [Use::Free; 2], "a free pair is in use");
            } else {
                assert_ne!(halves, [Use::Free; 2], "{pair:?} is split for nothing");
            }
            halves
        });
        let all = boot.chain((0..=u8::MAX).map(DeviceNode::Half).zip(halves));
        let (mut split, mut with_pages) = (0, Vec::new());
        for (node, state) in all {
            match state {
                Use::Free => {}
                Use::Split(pair) => {
                    let found = self.pairs.get(usize::from(pair));
                    let parent = found.and_then(|pair| pair.parent);
                    assert_eq!(parent, Some(node), "the parent of pair {pair}");
                    split += 1;
                }
                Use::Pages => with_pages.push(node),
            }
        }
        let pairs = self.pairs.iter().filter(|pair| pair.parent.is_some());
        assert_eq!(pairs.count(), split, "a pair without an Untyped above it");
        assert_eq!(fake.device_halves(), 2 * split, "halves");

        let (mut mapped, mut nodes) = (std::collections::BTreeSet::new(), Vec::new());
        for (piece, entry) in self.pieces.iter().zip(0..) {
            if piece.is_free() {
                continue;
            }
            let number = piece.number;
            assert_eq!(
                self.piece(number),
                Some(usize::from(entry)),
                "{number:#x} exists twice"
            );
            if let Some((node, size)) = self.smallest_with(number) {
                assert_eq!(size, PIECE_BITS, "the size of piece {number:#x}");
                nodes.push(node);
            } else {
                let blocks = (0..=u8::MAX).zip(&self.blocks);
                let blocks = blocks.filter(|(_, block)| block.is_part_of(number));
                nodes.extend(blocks.map(|(index, _)| DeviceNode::Boot(index)));
            }
            for index in (0..=u8::MAX).filter(|index| piece.is_mapped(*index)) {
                let page = DevicePage {
                    piece: entry,
                    index,
                };
                mapped.extend(self.number_of(page));
            }
        }
        nodes.sort_unstable();
        with_pages.sort_unstable();
        assert_eq!(nodes, with_pages, "the Untypeds of all pieces");
        let pieces = self.pieces.iter().filter(|piece| !piece.is_free());
        assert_eq!(fake.device_pieces(), pieces.count(), "pieces");
        mapped
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::vec;
    use std::vec::Vec;

    use protocol::Error;
    use protocol::memory::{
        Answer, DeviceAddress, DeviceRange, Limit, Pages, Place as Target, Range, Request,
    };
    use protocol::programs::MAX_DEVICE_PROGRAMS;

    use super::*;
    use crate::fake::Fake;
    use crate::frames::ChunkNote;
    use crate::memory::{DriverNote, FrameNote, Memory, Others, Program, Sizes, Storage};

    /// The size of a piece in bytes.
    const MIB: u64 = 1 << 20;

    /// Everybody may use everything.
    struct Everybody;

    impl Others for Everybody {
        fn find(&self, _: Place, _: u64) -> Option<Place> {
            None
        }

        fn may_use(&self, _: Place, _: DeviceRange) -> bool {
            true
        }
    }

    /// A computer with three programs.
    struct World<'a> {
        memory: Memory<'a>,
        fake: Fake,
    }

    fn block(start: u64, size: u64) -> UntypedBlock {
        UntypedBlock { start, size }
    }

    /// Runs a test on a computer with this device memory.
    fn with(devices: &[UntypedBlock], test: impl FnOnce(&mut World)) {
        const CHUNKS: usize = 400;
        let sizes = Sizes::new(CHUNKS).unwrap();
        let mut chunks = vec![ChunkNote::EMPTY; sizes.chunks];
        let mut frames = vec![FrameNote::EMPTY; sizes.frames];
        let mut programs = vec![Program::EMPTY; 3];
        let mut drivers = [DriverNote::EMPTY; MAX_DEVICE_PROGRAMS];
        let mut memory = Memory::new(Storage {
            chunks: &mut chunks,
            frames: &mut frames,
            programs: &mut programs,
            drivers: &mut drivers,
        })
        .unwrap();
        let mut fake = Fake::new(CHUNKS, 0);
        fake.add_devices(devices);
        memory.add_devices(devices);
        let limit = Limit::new(10_000).unwrap();
        for place in [0, 1, 2].map(place) {
            memory.create(&mut fake, place, limit, None).unwrap();
        }
        test(&mut World { memory, fake });
    }

    fn place(index: usize) -> Place {
        Place::new(index).unwrap()
    }

    impl World<'_> {
        /// Maps Pages at an address that the memory server chooses.
        fn map(&mut self, who: usize, device: u64, pages: u64) -> Result<u64, Error> {
            let request = Request::MapDevice {
                device: DeviceAddress::new(device).unwrap(),
                access: DeviceAccess::Registers,
                place: Target::Any(Pages::new(pages).unwrap()),
            };
            let before = self.fake.actions();
            let place = place(who);
            let answer = self
                .memory
                .request(&mut self.fake, place, request, &Everybody);
            self.memory.check(&self.fake);
            match answer {
                Ok(Answer::MapDevice { address }) => {
                    let found = self.fake.device_page(place, address.get());
                    assert_eq!(found, Some((device, DeviceAccess::Registers)));
                    Ok(address.get())
                }
                Ok(other) => panic!("the wrong answer: {other:?}"),
                Err(error) => {
                    assert_eq!(self.fake.actions(), before);
                    Err(error)
                }
            }
        }

        fn unmap(&mut self, who: usize, address: u64) {
            let address = protocol::memory::Address::new(address).unwrap();
            let range = Range::new(address, Pages::new(1).unwrap()).unwrap();
            let request = Request::Unmap { range };
            let answer = self
                .memory
                .request(&mut self.fake, place(who), request, &Everybody);
            assert_eq!(answer, Ok(Answer::Unmap));
            self.memory.check(&self.fake);
        }

        fn pairs(&self) -> usize {
            let pairs = self.memory.devices.pairs.iter();
            pairs.filter(|pair| pair.parent.is_some()).count()
        }
    }

    #[test]
    fn a_block_keeps_only_what_the_kernel_can_give() {
        let kept = |start, size| {
            let block = Block::new(&block(start, size));
            (block.pages().first * PAGE_SIZE, block.size())
        };
        assert_eq!(kept(0x8000_0000, 31), (0x8000_0000, 31));
        assert_eq!(kept(0x1000, 12), (0x1000, 12));
        assert_eq!(kept(0, 47), (0, 47));
        let wrong = [(0, 0), (0x1000, 11), (0x1000, 13), (0, 48), (1 << 47, 12)];
        for (start, size) in wrong {
            assert_eq!(kept(start, size), (0, 0));
        }
    }

    #[test]
    fn the_whole_address_space_is_split_as_often_as_needed() {
        with(&[block(0, 47)], |world| {
            // One Page, in the middle of a piece.
            let first = world.map(0, 0x4000_0000 + 5 * PAGE_SIZE, 1).unwrap();
            assert_eq!((world.pairs(), world.fake.device_pieces()), (27, 1));
            // Another one in the same piece costs nothing.
            let second = world.map(1, 0x4000_0000, 1).unwrap();
            assert_eq!((world.pairs(), world.fake.device_pieces()), (27, 1));
            world.unmap(0, first);
            assert_eq!(world.pairs(), 27);
            world.unmap(1, second);
            assert_eq!((world.pairs(), world.fake.device_pieces()), (0, 0));
            // The two sides of the middle have only the first Untyped in common.
            let both = world.map(2, (1 << 46) - PAGE_SIZE, 2).unwrap();
            assert_eq!((world.pairs(), world.fake.device_pieces()), (53, 2));
            world.unmap(2, both);
            assert_eq!(world.pairs(), 0);
        });
    }

    #[test]
    fn pieces_far_apart_use_up_the_halves() {
        with(&[block(0, 47)], |world| {
            let far = |number: u64| number << 44;
            // 27 for the first, and then 26, 25, 25 and so on, in the order of their numbers.
            for (number, pairs) in [(0, 27), (4, 53), (2, 78), (6, 103)] {
                world.map(0, far(number), 1).unwrap();
                assert_eq!(world.pairs(), pairs);
            }
            // This one needs 24 more, which is exactly what is left.
            world.map(0, far(1), 1).unwrap();
            assert_eq!(world.pairs(), PAIRS);
            assert_eq!(world.map(0, far(3), 1), Err(Error::LimitReached));
            // The neighbour of a piece needs no new halves, but one further away does.
            world.map(0, far(1) + MIB, 1).unwrap();
            assert_eq!(world.map(0, far(1) + 2 * MIB, 1), Err(Error::LimitReached));
            assert_eq!(world.map(0, far(1) + 2 * MIB - PAGE_SIZE, 2), {
                Err(Error::LimitReached)
            });
        });
    }

    #[test]
    fn there_are_63_pieces() {
        with(&[block(0x8000_0000, 31)], |world| {
            for number in 0..63 {
                // Nobody can have so many ranges alone.
                let who = usize::try_from(number % 3).unwrap();
                world.map(who, 0x8000_0000 + number * MIB, 1).unwrap();
            }
            let next = 0x8000_0000 + 63 * MIB;
            assert_eq!(world.map(0, next, 1), Err(Error::LimitReached));
            // One of the two pieces exists.
            assert_eq!(world.map(0, next - PAGE_SIZE, 2), Err(Error::LimitReached));
            world.map(0, next - PAGE_SIZE, 1).unwrap();
        });
    }

    #[test]
    fn small_untypeds_make_a_piece_with_holes() {
        let devices = [
            block(0x10_1000, 12),
            block(0x10_2000, 13),
            // A hole of 4 Pages.
            block(0x10_8000, 15),
            block(0x20_0000, 21),
        ];
        with(&devices, |world| {
            assert_eq!(world.map(0, 0x10_1000, 4), Err(Error::NotAllowed));
            assert_eq!(world.map(0, 0x10_0000, 1), Err(Error::NotAllowed));
            let first = world.map(0, 0x10_1000, 3).unwrap();
            world.map(0, 0x10_8000, 8).unwrap();
            assert_eq!((world.pairs(), world.fake.device_pieces()), (0, 1));
            assert_eq!(world.map(1, 0x10_3000, 1), Err(Error::AlreadyExists));
            world.unmap(0, first);
            world.map(1, 0x10_3000, 1).unwrap();
        });
    }

    /// Maps, unmaps and ends in a random order, and compares what a request needs with what it
    /// has taken. [`Memory::check`] and [`Fake`] look at the rest.
    #[test]
    fn the_notes_agree_after_every_step() {
        // Sizes from one Page to 2^46 bytes, with gaps.
        let devices = [
            block(0x3000, 12),
            block(0x4000, 14),
            block(0x8_0000, 19),
            block(0x10_0000, 20),
            block(0x20_0000, 21),
            block(0x40_0000, 17),
            block(0x8000_0000, 31),
            block(1 << 46, 46),
        ];
        with(&devices, |world| {
            let mut ranges: [BTreeMap<u64, u64>; 3] = Default::default();
            let mut dice = 7_u64;
            let mut roll = |count: u64| {
                dice = dice.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(9);
                (dice >> 33) % count
            };
            let (mut worked, mut refused) = (0, 0);
            for _ in 0..3_000 {
                let who = usize::try_from(roll(3)).unwrap();
                let own = &mut ranges[who];
                let choice = roll(40);
                if choice == 0 {
                    while !world.memory.end(&mut world.fake, place(who)) {
                        world.memory.check(&world.fake);
                    }
                    own.clear();
                    let limit = Limit::new(10_000).unwrap();
                    let created = world
                        .memory
                        .create(&mut world.fake, place(who), limit, None);
                    created.unwrap();
                } else if choice < 16 && !own.is_empty() {
                    let index = usize::try_from(roll(own.len() as u64)).unwrap();
                    let (address, pages) = own.iter().nth(index).map(|(a, p)| (*a, *p)).unwrap();
                    own.remove(&address);
                    world.unmap(who, address + roll(pages) * PAGE_SIZE);
                } else {
                    let start = match roll(5) {
                        0 => 0,
                        1 => 0x8000_0000 + roll(70) * MIB,
                        // Far apart.
                        2 => (1 << 46) + (roll(8) << 43),
                        3 => (1 << 46) + roll(1 << 26) * MIB,
                        _ => roll(5) * MIB,
                    };
                    let device = start + roll(256) * PAGE_SIZE;
                    let pages = [1, 2, 200, 256][usize::try_from(roll(4)).unwrap()];
                    let span = Span {
                        first: device / PAGE_SIZE,
                        count: pages,
                    };
                    let needs = world.memory.devices.needs(span);
                    let before = (world.fake.device_pieces(), world.pairs());
                    match world.map(who, device, pages) {
                        Ok(address) => {
                            let after = (world.fake.device_pieces(), world.pairs());
                            assert_eq!(after, (before.0 + needs.0, before.1 + needs.1));
                            own.insert(address, pages);
                            worked += 1;
                        }
                        Err(Error::LimitReached) => refused += 1,
                        Err(error) => {
                            assert!(matches!(error, Error::NotAllowed | Error::AlreadyExists));
                        }
                    }
                }
            }
            assert!(worked > 500 && refused > 50, "{worked} {refused}");
            for index in 0..3 {
                while !world.memory.end(&mut world.fake, place(index)) {}
            }
            world.memory.check(&world.fake);
            assert_eq!((world.fake.device_pieces(), world.pairs()), (0, 0));
            let left: Vec<_> = world.fake.device_mappings().collect();
            assert!(left.is_empty());
        });
    }
}
