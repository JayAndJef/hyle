//! Finds the frame for a Page or a PageTable of a program.
//!
//! Each program has a **tree** of its own, so no program can make a search in the memory of
//! another one longer. The tree needs no space besides the notes of the frames in it:
//!
//! - A **leaf** is a frame with its key.
//! - A **fork** compares one bit of the key, and leads to two subtrees: one for the keys where
//!   the bit is 0, and one for 1. All keys below it are equal in the bits above that one.
//!
//! `n` leaves need `n - 1` forks. So the note of each frame has room for one leaf, which is
//! the frame itself, and for one fork, which belongs to any part of the tree.
//!
//! **How long a search is.** The bit gets lower with each fork, and a key has 37 bits. So a
//! search takes at most 37 steps, whatever addresses a program chooses. For Pages in a row,
//! it is about the logarithm of their number.
//!
//! **Which fork a frame holds.** It always lies on the way from the top to the leaf of the
//! same frame, or the frame holds none. So a search for a leaf also finds its fork, and
//! [`Index::remove`] can move that to the note that becomes free.

use crate::frames::Link;
use crate::machine::Frame;

/// How many bits of an address each level of PageTables uses.
const LEVEL_BITS: u32 = 9;

/// Where the level starts in the upper half of a [`Key`]. The number of a Page has 35 bits.
const LEVEL_SHIFT: u32 = 3;

/// What a frame is for: a Page or a PageTable at one address of a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    /// The level, and the upper 3 bits of the number. Two halves need no space between the
    /// parts of a [`FrameNote`].
    upper: u32,
    /// The other bits of the number.
    lower: u32,
}

impl Key {
    /// Fills the notes of frames that are in no tree.
    const NONE: Self = Self { upper: 0, lower: 0 };

    /// Names the PageTable of this level, from 1 to 3, that leads to a Page. Level 0 is the
    /// Page itself. The Page lies in memory that a program can have, so its number has at
    /// most 35 bits.
    pub(crate) fn new(level: u32, page: u64) -> Self {
        let number = table_number(level, page);
        let upper = u32::try_from(number >> 32).unwrap_or(u32::MAX);
        Self {
            upper: (level << LEVEL_SHIFT) | upper,
            lower: u32::try_from(number & u64::from(u32::MAX)).unwrap_or(u32::MAX),
        }
    }

    /// Returns all bits as one number.
    fn bits(self) -> u64 {
        (u64::from(self.upper) << 32) | u64::from(self.lower)
    }

    /// Undoes [`Key::new`]: returns the level and the first Page.
    #[cfg(feature = "fake")]
    pub(crate) fn parts(self) -> (u32, u64) {
        let level = self.upper >> LEVEL_SHIFT;
        let number = self.bits() & ((1 << (32 + LEVEL_SHIFT)) - 1);
        (level, number << (LEVEL_BITS * level))
    }
}

/// Returns which PageTable of a level leads to a Page, counted from address 0. For level 0,
/// that is the number of the Page.
pub(crate) const fn table_number(level: u32, page: u64) -> u64 {
    page >> (LEVEL_BITS * level)
}

/// How far a frame for a Page has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    /// It belongs to an address, but nothing has been made from it.
    Promised,
    /// It is a Page, which its program cannot use yet. Another one may, if it borrows it.
    Made,
    /// Its program can use it.
    Mapped,
}

/// Leads to a part of a tree: to nothing, a leaf, or a fork.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tree(Link);

/// What a [`Tree`] leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Node {
    /// The frame itself.
    Leaf(Frame),
    /// The fork in the note of this frame.
    Fork(Frame),
}

impl Tree {
    /// Has nothing in it.
    pub(crate) const EMPTY: Self = Self(Link::NONE);

    /// Leads to a node. Numbers of frames have 31 bits, as [`frames_in`] says, so there is one
    /// left that tells leaves and forks apart.
    ///
    /// [`frames_in`]: crate::frames::frames_in
    const fn to(node: Node) -> Self {
        Self(Link::to(match node {
            Node::Leaf(frame) => frame.0 << 1,
            Node::Fork(frame) => (frame.0 << 1) | 1,
        }))
    }

    /// Returns the node to which it leads.
    fn node(self) -> Option<Node> {
        let number = self.0.get()?;
        let frame = Frame(number >> 1);
        Some(if number & 1 == 0 {
            Node::Leaf(frame)
        } else {
            Node::Fork(frame)
        })
    }
}

/// A place in a tree that leads on: the top, or one side of a fork.
#[derive(Clone, Copy, Debug)]
enum Position {
    /// The top of the tree.
    Top,
    /// A side of the fork in the note of this frame.
    Side(Frame, usize),
}

/// What [`Memory`](super::Memory) knows about one frame.
#[derive(Clone, Copy, Debug)]
pub struct FrameNote {
    /// What it is for, if it is in a tree.
    key: Key,
    /// The fork that it holds, if there is one: where the keys lead whose bit is 0, and 1.
    sides: [Tree; 2],
    /// For a PageTable: how many Pages of ranges, used or not, or how many PageTables are
    /// in it. It has 512 entries.
    pub(crate) contents: u16,
    /// For a Page: how far it has come.
    pub(crate) progress: Progress,
    /// Which bit of the key the fork compares.
    bit: u8,
}

// The page about the design counts on this.
const _: () = assert!(size_of::<FrameNote>() == 20);

impl FrameNote {
    /// A value to fill new space with.
    pub const EMPTY: Self = Self {
        key: Key::NONE,
        sides: [Tree::EMPTY; 2],
        contents: 0,
        progress: Progress::Promised,
        bit: 0,
    };

    /// Returns to which side of its fork a key belongs.
    fn side(&self, key: Key) -> usize {
        usize::from((key.bits() >> self.bit) & 1 != 0)
    }
}

/// The notes of all frames, with the trees in them.
#[derive(Debug)]
pub(crate) struct Index<'a> {
    /// The note of each frame.
    notes: &'a mut [FrameNote],
}

/// Turns the number of a frame into an index of the notes.
fn position(frame: Frame) -> usize {
    usize::try_from(frame.0).unwrap_or(usize::MAX)
}

impl<'a> Index<'a> {
    /// Starts without trees. What the notes hold does not matter.
    pub(crate) fn new(notes: &'a mut [FrameNote]) -> Self {
        Self { notes }
    }

    /// Returns the note of a frame.
    pub(crate) fn note(&self, frame: Frame) -> Option<&FrameNote> {
        self.notes.get(position(frame))
    }

    /// Returns the note of a frame, to change it.
    pub(crate) fn note_mut(&mut self, frame: Frame) -> Option<&mut FrameNote> {
        self.notes.get_mut(position(frame))
    }

    /// Returns the only leaf that can have this key.
    fn leaf(&self, tree: Tree, key: Key) -> Option<Frame> {
        let mut node = tree.node()?;
        loop {
            match node {
                Node::Leaf(frame) => return Some(frame),
                Node::Fork(frame) => {
                    let note = self.note(frame)?;
                    node = note.sides.get(note.side(key))?.node()?;
                }
            }
        }
    }

    /// Returns the frame for a key.
    pub(crate) fn find(&self, tree: Tree, key: Key) -> Option<Frame> {
        let frame = self.leaf(tree, key)?;
        (self.note(frame)?.key == key).then_some(frame)
    }

    /// Returns what is at a position.
    fn at(&self, top: Tree, position: Position) -> Option<Tree> {
        match position {
            Position::Top => Some(top),
            Position::Side(frame, side) => self.note(frame)?.sides.get(side).copied(),
        }
    }

    /// Changes what is at a position.
    fn set(&mut self, top: &mut Tree, position: Position, to: Tree) -> Option<()> {
        match position {
            Position::Top => *top = to,
            Position::Side(frame, side) => *self.note_mut(frame)?.sides.get_mut(side)? = to,
        }
        Some(())
    }

    /// Adds a frame for a key that has none, and starts a new note about it. The frame is in
    /// no tree.
    pub(crate) fn insert(&mut self, tree: &mut Tree, key: Key, frame: Frame) -> Option<()> {
        *self.note_mut(frame)? = FrameNote {
            key,
            ..FrameNote::EMPTY
        };
        let leaf = Tree::to(Node::Leaf(frame));
        let Some(nearest) = self.leaf(*tree, key) else {
            *tree = leaf;
            return Some(());
        };
        // The highest bit in which the key differs from the one that is most similar.
        let different = self.note(nearest)?.key.bits() ^ key.bits();
        let bit = u8::try_from(different.checked_ilog2()?).ok()?;

        // The new fork comes before the first one with a lower bit.
        let mut place = Position::Top;
        let rest = loop {
            let here = self.at(*tree, place)?;
            match here.node()? {
                Node::Fork(fork) if self.note(fork)?.bit > bit => {
                    place = Position::Side(fork, self.note(fork)?.side(key));
                }
                _ => break here,
            }
        };
        let note = self.note_mut(frame)?;
        note.bit = bit;
        note.sides = [rest; 2];
        let side = note.side(key);
        *note.sides.get_mut(side)? = leaf;
        self.set(tree, place, Tree::to(Node::Fork(frame)))
    }

    /// Takes out the frame for a key, and returns it with its last note.
    pub(crate) fn remove(&mut self, tree: &mut Tree, key: Key) -> Option<(Frame, FrameNote)> {
        let frame = self.find(*tree, key)?;
        let own_fork = Tree::to(Node::Fork(frame));
        // Where the last fork before the leaf is, and where the own fork of the frame is.
        let (mut last, mut own) = (None, None);
        let mut place = Position::Top;
        while let Some(Node::Fork(fork)) = self.at(*tree, place)?.node() {
            if fork == frame {
                own = Some(place);
            }
            last = Some((place, fork));
            place = Position::Side(fork, self.note(fork)?.side(key));
        }
        let Some((before, fork)) = last else {
            // It was the only one.
            *tree = Tree::EMPTY;
            return Some((frame, *self.note(frame)?));
        };
        // The last fork has only one side left, which takes its place.
        let note = self.note(fork)?;
        let other = *note.sides.get(1 - note.side(key))?;
        self.set(tree, before, other)?;
        // Its note is free now. So the own fork can go there, unless they are the same.
        let old = *self.note(frame)?;
        if let Some(own) = own
            && fork != frame
        {
            debug_assert_eq!(self.at(*tree, own), Some(own_fork));
            let note = self.note_mut(fork)?;
            note.sides = old.sides;
            note.bit = old.bit;
            self.set(tree, own, Tree::to(Node::Fork(fork)))?;
        }
        Some((frame, old))
    }

    /// Returns every frame in a tree with its key and note, for a test.
    ///
    /// # Panics
    /// If the tree breaks one of the rules at the top of this module.
    #[cfg(feature = "fake")]
    pub(crate) fn entries(&self, tree: Tree) -> std::vec::Vec<(Key, Frame, FrameNote)> {
        let mut found = std::vec::Vec::new();
        // All frames that hold a fork, and those whose fork is above their leaf.
        let (mut forks, mut right) = (std::vec::Vec::new(), std::vec::Vec::new());
        let mut open = std::vec![(tree, std::vec::Vec::new(), 64)];
        while let Some((tree, above, last_bit)) = open.pop() {
            let Some(node) = tree.node() else {
                assert!(above.is_empty(), "a fork with only one side");
                continue;
            };
            let (Node::Leaf(frame) | Node::Fork(frame)) = node;
            let note = self.note(frame).copied().unwrap_or(FrameNote::EMPTY);
            if node == Node::Leaf(frame) {
                found.push((note.key, frame, note));
                if above.contains(&frame) {
                    right.push(frame);
                }
                continue;
            }
            assert!(note.bit < last_bit, "the forks are in the wrong order");
            forks.push(frame);
            for side in note.sides {
                let mut above = above.clone();
                above.push(frame);
                open.push((side, above, note.bit));
            }
        }
        forks.sort_unstable();
        right.sort_unstable();
        assert_eq!(forks, right, "a fork is not above the leaf of its frame");
        found
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::vec;

    use super::*;

    #[test]
    fn keys_can_be_undone() {
        // The last Page of the archive has the highest number: 512 MiB from `ARCHIVE_START`.
        for page in [0, 0x10, 0x7_0000_0001, 0x7_8002_0000 - 1] {
            for level in 0..4 {
                let first = table_number(level, page) << (LEVEL_BITS * level);
                assert_eq!(Key::new(level, page).parts(), (level, first));
            }
        }
    }

    /// Adds and removes frames in many orders, and compares the tree with a list.
    #[test]
    fn a_tree_finds_what_was_added() {
        const FRAMES: u32 = 64;
        // Pages in a row, far apart, and PageTables of all levels.
        let keys: vec::Vec<Key> = (0..24)
            .map(|n| Key::new(0, 0x2_0000_0000 + n))
            .chain((0..20).map(|n| Key::new(0, 1 << n)))
            .chain((0..20).map(|n| Key::new(1 + n % 3, 0x1234_5678 * u64::from(n))))
            .collect();
        let mut notes = vec![FrameNote::EMPTY; 64];
        let mut index = Index::new(&mut notes);
        let mut tree = Tree::EMPTY;
        let mut list: BTreeMap<u64, (Key, Frame)> = BTreeMap::new();
        let mut free: vec::Vec<Frame> = (0..FRAMES).map(Frame).collect();
        let mut dice = 1_u64;
        for _ in 0..20_000 {
            // A generator of numbers that are random enough for this.
            dice = dice.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(9);
            let choice = usize::try_from(dice >> 40).unwrap();
            let key = keys[choice % keys.len()];
            let known = list.get(&key.bits()).copied();
            assert_eq!(index.find(tree, key), known.map(|(_, frame)| frame));
            if let Some((_, frame)) = known {
                let removed = index.remove(&mut tree, key).unwrap();
                assert_eq!((removed.0, removed.1.key), (frame, key));
                list.remove(&key.bits());
                free.push(frame);
            } else {
                let frame = free.swap_remove(choice / 64 % free.len());
                index.insert(&mut tree, key, frame).unwrap();
                list.insert(key.bits(), (key, frame));
            }
            let mut found = index.entries(tree);
            found.sort_unstable_by_key(|(key, ..)| key.bits());
            let found = found.into_iter().map(|(key, frame, _)| (key, frame));
            assert!(found.eq(list.values().copied()));
        }
    }

    /// The bound in the comment at the top rests on this: all keys of a program differ only
    /// in 37 bits.
    #[test]
    fn a_key_has_37_bits() {
        assert!(Key::new(3, u64::from(u32::MAX) << 3).bits() < 1 << 37);
        assert!(Key::new(0, (1 << 35) - 1).bits() < 1 << 37);
    }
}
