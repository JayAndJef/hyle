//! Compares the notes of [`Memory`] with what the kernel would know, for tests.

extern crate std;

use std::collections::{BTreeMap, BTreeSet};
use std::format;
use std::string::String;
use std::vec::Vec;

use protocol::memory::{MAX_BORROWED, MAX_DEVICE_RANGES, MAX_RANGES};

use super::index::FrameNote;
use super::*;
use crate::fake::{ChunkState, Fake, Object};
use crate::frames::State;
use crate::machine::Chunk;

/// Who has each block, by its first frame.
#[derive(Default)]
struct Owners {
    /// What each block is used for. `None` means that nothing has been made from it.
    blocks: BTreeMap<Frame, (Parts, Option<Object>)>,
    /// What each chunk is that is not split.
    chunks: BTreeMap<Chunk, ChunkState>,
}

impl Owners {
    /// Notes the owner of a block, which must be the only one.
    fn claim(&mut self, block: Frame, parts: Parts, object: Option<Object>) {
        let old = self.blocks.insert(block, (parts, object));
        assert!(
            old.is_none(),
            "{block:?} has two owners: {old:?}, {object:?}"
        );
    }
}

impl Memory<'_> {
    /// Checks all notes against each other and against the kernel on paper:
    ///
    /// - Every block is free or has exactly one owner, and is what its owner needs.
    /// - Each Page of a range has a frame, and each PageTable is needed.
    /// - `used` is the sum of what counts, and all limits hold.
    /// - A program can use only Pages of its own and those of shares that exist, with the
    ///   access of the range.
    /// - A device that the kernel limits reaches exactly the ranges of its driver for it.
    /// - The Pages of devices that are mapped are exactly those of the ranges, and each one is
    ///   mapped once. No Untyped of device memory is split for nothing.
    ///
    /// # Panics
    /// If something is wrong.
    pub fn check(&self, fake: &Fake) {
        let mut owners = Owners::default();
        let mut used_places = Vec::new();
        for place in (0..self.programs.len()).filter_map(Place::new) {
            if let Some(program) = self.program(place) {
                used_places.push(place);
                let entries = self.index.entries(program.tree);
                self.check_program(place, program, &entries, fake, &mut owners);
                for (key, frame, note) in entries {
                    self.check_note(place, program, key, frame, note, &mut owners);
                }
            }
        }
        for place in fake.places() {
            assert!(used_places.contains(&place), "{place:?} has left something");
        }
        self.check_lent(fake, &mut owners);
        self.check_limits(fake, &mut owners);
        self.check_blocks(fake, &owners);
        self.check_devices(fake);
        self.frames.check();
    }

    /// Checks the RAM that devices can use: each range has a chunk for itself, and so has each
    /// one that is gone. No program can have more than its share of them.
    fn check_lent(&self, fake: &Fake, owners: &mut Owners) {
        let mut in_use = BTreeMap::new();
        for place in (0..self.programs.len()).filter_map(Place::new) {
            let ranges = self.program(place).map(|p| p.ranges.as_slice());
            for range in ranges.unwrap_or_default() {
                let Source::Lent { first } = range.source else {
                    continue;
                };
                assert_eq!(range.access, Access::ReadWrite);
                assert!((1..=4).contains(&range.span.count), "{range:?}");
                let old = in_use.insert(first.get(), (place, range.span.count));
                assert_eq!(old, None, "{first:?} is lent twice");
            }
        }
        for (place, chunk) in self.lent.chunks() {
            let used = in_use.remove(&chunk.first_frame());
            assert!(used.is_none_or(|(user, _)| Some(user) == place));
            let count = used.map_or(0, |(_, count)| count);
            for (frame, index) in chunk.frames().zip(0..) {
                // The capabilities for all Pages of a range that is gone are gone too.
                let object = (index < count).then_some(Object::Page);
                owners.claim(frame, Parts::Quarters, object);
                assert_eq!(fake.object(frame), object, "{frame:?} for a device");
            }
        }
        assert!(in_use.is_empty(), "lent, but not noted: {in_use:?}");
    }

    /// Checks what limited devices can reach: the ranges for them, each one at the address that
    /// follows from its number, and nothing else.
    fn check_limits(&self, fake: &Fake, owners: &mut Owners) {
        let mut connected = BTreeSet::new();
        for (device, limits, chunks) in self.lent.limited() {
            assert!(connected.insert(device), "{device:?} has two drivers");
            let old = owners.chunks.insert(limits.copies, ChunkState::CopyTable);
            assert_eq!(old, None, "a table for copies has two owners");
            owners.claim(limits.space, Parts::Halves, Some(Object::DeviceSpace));
            for table in limits.tables {
                let object = Object::DeviceTable(limits.space);
                owners.claim(table, Parts::Halves, Some(object));
            }
            let mut expected = Vec::new();
            for (chunk, range) in chunks.iter().zip(0..) {
                let frames = chunk.iter().flat_map(|chunk| chunk.frames());
                for (frame, page) in frames.zip(0..) {
                    // What a range does not need of its chunk is no Page.
                    if fake.object(frame).is_some() {
                        let address = DEVICE_START + (4 * range + page) * PAGE_SIZE;
                        expected.push((address, frame));
                    }
                }
            }
            let found: Vec<_> = fake.reached(device).collect();
            assert_eq!(found, expected, "what {device:?} reaches");
        }
        let found: BTreeSet<_> = fake.connected().collect();
        assert_eq!(found, connected, "devices that are connected");
    }

    /// Checks which device memory is mapped.
    fn check_devices(&self, fake: &Fake) {
        let mut expected = Vec::new();
        for place in (0..self.programs.len()).filter_map(Place::new) {
            let ranges = self.program(place).map(|p| p.ranges.as_slice());
            for range in ranges.unwrap_or_default() {
                let Source::Device { first, access } = range.source else {
                    continue;
                };
                assert_eq!(range.access, Access::ReadWrite);
                let first = self.devices.number_of(first).unwrap_or(u64::MAX);
                expected.extend((0..range.span.count).map(|page| {
                    let address = (range.span.first + page) * PAGE_SIZE;
                    (place, address, (first + page) * PAGE_SIZE, access)
                }));
            }
        }
        let found: Vec<_> = fake.device_mappings().collect();
        assert_eq!(found, expected, "Pages of devices");
        let pages = expected.iter().map(|(_, _, device, _)| device / PAGE_SIZE);
        let different: BTreeSet<u64> = pages.collect();
        assert_eq!(different.len(), expected.len(), "a Page is mapped twice");
        assert_eq!(self.devices.check(fake), different, "the notes on pieces");
    }

    /// Writes down all notes, so that a test can see whether something has changed.
    #[must_use]
    pub fn notes(&self) -> String {
        let programs: Vec<_> = (0..self.programs.len())
            .filter_map(|index| self.program(Place::new(index)?))
            .map(|program| {
                let borrowed: Vec<_> = program.borrowed.iter().flatten().collect();
                let numbers = (program.first, program.pot, program.used, program.given);
                let numbers = (numbers, program.archive_pages, program.offered);
                let ranges = program.ranges.as_slice();
                let shares: Vec<_> = program.shares.iter().flatten().collect();
                let tree = self.index.entries(program.tree);
                format!("{numbers:?} {ranges:?} {shares:?} {borrowed:?} {tree:?}")
            })
            .collect();
        let rest = (&self.frames, self.next_share, &self.devices, &self.lent);
        format!("{programs:?} {rest:?}")
    }

    /// How many Pages of a program count for others that it has created.
    #[must_use]
    pub fn given(&self, place: Place) -> Option<u64> {
        Some(self.program(place)?.given)
    }

    /// Checks one program, and notes the blocks that it has outside the index.
    fn check_program(
        &self,
        place: Place,
        program: &Program,
        entries: &[(Key, Frame, FrameNote)],
        fake: &Fake,
        owners: &mut Owners,
    ) {
        if let Some(core) = program.core {
            let space = Some(Object::AddressSpace(place));
            owners.claim(core.address_space, Parts::Halves, space);
            let kept = Some(Object::KeptTable(place));
            owners.claim(core.kept_table, Parts::Halves, kept);
            let table = ChunkState::CapTable(place);
            let old = owners.chunks.insert(core.cap_table, table);
            assert_eq!(old, None, "a CapTable has two owners");
            // The module for programs decides what is in these two.
            for frame in [core.objects.thread, core.objects.objects] {
                owners.claim(frame, Parts::Quarters, fake.object(frame));
            }
        }
        let ranges = program.ranges.as_slice();
        for pair in ranges.windows(2) {
            if let [before, after] = pair {
                let is_apart = before.span.end() < after.span.first;
                let is_other = before.access != after.access || !before.is_own() || !after.is_own();
                let is_in_order = before.span.end() <= after.span.first;
                assert!(is_in_order && (is_apart || is_other), "{pair:?}");
            }
        }
        let borrowed: Vec<_> = ranges.iter().filter_map(ProgramRange::borrowed).collect();
        let known = program.borrowed.iter().flatten().count();
        assert_eq!(borrowed.len(), known, "borrowed ranges of {place:?}");
        assert!(ranges.len() as u64 <= MAX_RANGES, "too many ranges");
        assert!(known as u64 <= MAX_BORROWED, "too many borrowed ranges");
        let of_devices = ranges.iter().filter(|range| range.is_device()).count();
        assert!(
            of_devices as u64 <= MAX_DEVICE_RANGES,
            "too many of devices"
        );

        // Only the module for programs knows whether `given` is right.
        let mut used = CORE_PAGES + program.given;
        if self.lent.counts(place) {
            used += DEVICE_COST;
        }
        for range in ranges {
            let number = match range.source {
                Source::Own => {
                    self.check_pages(place, range.span);
                    continue;
                }
                // Only its PageTables count.
                Source::Device { .. } => continue,
                Source::Lent { .. } => {
                    used += range.span.count;
                    continue;
                }
                Source::Borrowed(number) => number,
            };
            used += room_pages(range.span.count);
            self.check_borrow(place, program, *range, number, owners);
        }
        self.check_pages(place, STACK);
        let archive = Span {
            first: ARCHIVE_START / PAGE_SIZE,
            count: program.archive_pages,
        };
        self.check_pages(place, archive);
        for (key, _, _) in entries {
            used += match key.parts() {
                (0, _) => 1,
                _ => TABLE_PAGES,
            };
        }
        assert_eq!(program.used, used, "what counts for {place:?}");
        self.check_pot(place, program);
        self.check_shares(place, program);
        self.check_mapped(place, program, entries, fake);
    }

    /// Checks that what counts for a pot is the sum of what counts for its programs, if this is
    /// the first one.
    fn check_pot(&self, place: Place, program: &Program) {
        if program.first != place {
            let first = self.program(program.first);
            let is_first = first.is_some_and(|first| first.first == program.first);
            assert!(is_first, "the pot of {place:?} has no first program");
            assert_eq!(program.pot, Pot::EMPTY, "{place:?} is not the first one");
            return;
        }
        let places = (0..self.programs.len()).filter_map(Place::new);
        let all = places.filter_map(|other| self.program(other));
        let mut expected = Pot {
            used: program.pot.gone * PROGRAM_PAGES,
            given: 0,
            ..program.pot
        };
        for member in all.filter(|member| member.first == place) {
            expected.used += share_of(member.used);
            expected.given += member.given;
        }
        assert_eq!(
            program.pot, expected,
            "what counts for the pot of {place:?}"
        );
        assert!(
            expected.used <= expected.limit,
            "{place:?} exceeds its limit"
        );
    }

    /// Checks that each of these Pages has a frame.
    fn check_pages(&self, place: Place, span: Span) {
        for page in span.first..span.end() {
            let frame = self.find(place, Key::new(0, page));
            assert!(frame.is_some(), "{place:?} has no frame for Page {page:#x}");
        }
    }

    /// Checks a borrowed range against its share.
    fn check_borrow(
        &self,
        place: Place,
        program: &Program,
        range: ProgramRange,
        number: u8,
        owners: &mut Owners,
    ) {
        let borrow = program.borrow(number);
        assert!(borrow.is_some(), "{range:?} has no entry");
        let Some(borrow) = borrow else { return };
        let rooms = borrow.rooms.iter().flatten().count() as u64;
        let Some(number_of_share) = borrow.share else {
            assert_eq!(rooms, 0, "frames for a share that has ended");
            return;
        };
        assert_eq!(rooms, rooms_for(range.span.count));
        for (room, part) in borrow.rooms.iter().flatten().zip(0..) {
            let object = Object::BorrowedRoom {
                place,
                range: number,
                number: part,
            };
            owners.claim(*room, Parts::Halves, Some(object));
        }
        let share = self.share_with(number_of_share);
        let found = share.map(|s| (s.borrower, s.mapped, s.span.count, s.access.into()));
        let expected = (place, Some(number), range.span.count, range.access);
        assert_eq!(found, Some(expected), "the share of {range:?}");
    }

    /// Returns the share with this number.
    fn share_with(&self, number: ShareNumber) -> Option<Share> {
        let share = self.share_at(number.entry()?);
        share.filter(|share| share.number == number)
    }

    /// Returns the entries of everything that others share with this program.
    fn offered_to(&self, program: &Program) -> Vec<u32> {
        let share = |item| self.share_at(ShareEntry::from_number(item)?);
        program.offered.items(|item| Some(share(item)?.links))
    }

    /// Checks that a program shares only Pages of its own, and that the others know of it.
    fn check_shares(&self, place: Place, program: &Program) {
        if !program.offered.is_empty() {
            for item in self.offered_to(program) {
                let share = ShareEntry::from_number(item).and_then(|entry| self.share_at(entry));
                let borrower = share.map(|share| share.borrower);
                assert_eq!(borrower, Some(place), "a list with a wrong share");
            }
        }
        for (index, share) in program.shares.iter().enumerate() {
            let Some(share) = share else { continue };
            let entry = ShareEntry {
                owner: place,
                index,
            };
            assert_eq!(share.number.entry(), Some(entry));
            for page in share.span.first..share.span.end() {
                let range = program.ranges.find(page);
                let is_right = range.is_some_and(|range| {
                    range.is_own() && allows(range.access, share.access.into())
                });
                assert!(is_right, "{place:?} shares Page {page:#x} of {range:?}");
            }
            let borrower = self.program(share.borrower);
            let offered = borrower.map(|borrower| self.offered_to(borrower));
            let is_listed = offered
                .zip(entry.number())
                .is_some_and(|(all, n)| all.contains(&n));
            assert!(
                is_listed,
                "{share:?} is for nobody, or that one does not know"
            );
            if let Some(number) = share.mapped {
                let borrow = borrower.and_then(|program| program.borrow(number));
                let back = borrow.and_then(|borrow| borrow.share);
                assert_eq!(back, Some(share.number), "{share:?} is mapped nowhere");
            }
        }
    }

    /// Checks that a program can use exactly the Pages that the notes say.
    fn check_mapped(
        &self,
        place: Place,
        program: &Program,
        entries: &[(Key, Frame, FrameNote)],
        fake: &Fake,
    ) {
        let mut mapped: BTreeMap<u64, (Frame, Access)> = BTreeMap::new();
        for &(key, frame, note) in entries {
            if let (0, page) = key.parts()
                && note.progress == Progress::Mapped
            {
                let access = match self.area(place, page) {
                    Some(Area::Range(range)) => range.access,
                    Some(Area::Archive(_)) => Access::Read,
                    _ => Access::ReadWrite,
                };
                mapped.insert(page * PAGE_SIZE, (frame, access));
            }
        }
        for range in program.ranges.as_slice() {
            if let Source::Lent { first } = range.source {
                for (page, frame) in (range.span.first..range.span.end()).zip(first.get().0..) {
                    let old = mapped.insert(page * PAGE_SIZE, (Frame(frame), range.access));
                    assert_eq!(old, None, "Page {page:#x} is mapped twice");
                }
            }
            let borrow = range.borrowed().and_then(|number| program.borrow(number));
            let Some((borrow, number)) = borrow.and_then(|b| Some((b, b.share?))) else {
                continue;
            };
            let Some((entry, share)) = number.entry().zip(self.share_with(number)) else {
                continue;
            };
            let pages = (range.span.first..range.span.end()).zip(share.span.first..);
            for ((page, theirs), offset) in pages.zip(0..=u8::MAX) {
                if borrow.is_mapped(offset) {
                    let frame = self.find(entry.owner, Key::new(0, theirs));
                    let frame = frame.unwrap_or(Frame(u32::MAX));
                    let old = mapped.insert(page * PAGE_SIZE, (frame, range.access));
                    assert_eq!(old, None, "Page {page:#x} is mapped twice");
                }
            }
        }
        let found = fake
            .mapped(place)
            .map(|(at, frame, access)| (at, (frame, access)));
        assert_eq!(
            found.collect::<BTreeMap<_, _>>(),
            mapped,
            "Pages of {place:?}"
        );
    }

    /// Checks one entry of a tree, and notes its frame.
    fn check_note(
        &self,
        place: Place,
        program: &Program,
        key: Key,
        frame: Frame,
        note: FrameNote,
        owners: &mut Owners,
    ) {
        let (level, page) = key.parts();
        assert_eq!(self.find(place, key), Some(frame), "two frames for {key:?}");
        if level == 0 {
            let area = self.area(place, page);
            assert!(
                area.is_some(),
                "{frame:?} is for Page {page:#x} in no range"
            );
            if let Some(Area::Range(range)) = area {
                let is_other = range.is_device() || range.is_lent();
                assert!(!is_other, "{frame:?} is for a Page of a device");
            }
            if let Some(Area::Range(range)) = area
                && let Some(number) = range.borrowed()
            {
                let share = program.borrow(number).and_then(|borrow| borrow.share);
                assert!(share.is_none(), "a new Page although the share exists");
            }
            let object = (note.progress != Progress::Promised).then_some(Object::Page);
            owners.claim(frame, Parts::Quarters, object);
            return;
        }
        owners.claim(frame, Parts::Halves, Some(Object::PageTable(place)));
        let table = Span {
            first: page,
            count: 1 << (9 * level),
        };
        let archive = Span {
            first: ARCHIVE_START / PAGE_SIZE,
            count: program.archive_pages,
        };
        let ranges = program.ranges.as_slice().iter().map(|range| range.span);
        let parts = ranges.chain([STACK, archive]);
        let parts = parts.filter_map(|span| span.common(table));
        let contents = if level == 1 {
            parts.map(|part| part.count).sum::<u64>()
        } else {
            let mut below: Vec<_> = parts
                .flat_map(|part| tables_of(part, level - 1))
                .map(|part| table_number(level - 1, part.first))
                .collect();
            below.sort_unstable();
            below.dedup();
            below.len() as u64
        };
        assert!(contents > 0, "nothing needs {frame:?} of level {level}");
        assert_eq!(u64::from(note.contents), contents, "contents of {frame:?}");
    }

    /// Checks that every block is either free or has an owner, and is what that one needs.
    fn check_blocks(&self, fake: &Fake, owners: &Owners) {
        let mut in_use = 0;
        for ((state, free), number) in self.frames.states().zip(0..) {
            let chunk = Chunk(number);
            let expected = match state {
                State::Free => ChunkState::Free,
                State::Split(parts) => ChunkState::Split(parts),
                State::Whole => {
                    let owner = owners.chunks.get(&chunk).copied();
                    assert!(owner.is_some(), "{chunk:?} is lost");
                    owner.unwrap_or(ChunkState::Free)
                }
            };
            let index = usize::try_from(number).unwrap_or(usize::MAX);
            assert_eq!(fake.chunks().get(index), Some(&expected), "{chunk:?}");
            let State::Split(parts) = state else {
                continue;
            };
            let size = match parts {
                Parts::Halves => 2,
                Parts::Quarters => 1,
            };
            for block in 0..FRAMES_PER_CHUNK / size {
                let frame = Frame(number * FRAMES_PER_CHUNK + block * size);
                let owner = owners.blocks.get(&frame);
                let is_free = free & (1 << block) != 0;
                assert_eq!(owner.is_none(), is_free, "{frame:?} belongs to {owner:?}");
                let object = owner.map(|&(size, object)| {
                    assert_eq!(size, parts, "{frame:?} has the wrong size");
                    in_use += 1;
                    object
                });
                assert_eq!(fake.object(frame), object.flatten(), "{frame:?}");
            }
        }
        assert_eq!(
            in_use,
            owners.blocks.len(),
            "blocks in chunks that are not split"
        );
        let whole = self
            .frames
            .states()
            .filter(|(state, _)| *state == State::Whole);
        assert_eq!(whole.count(), owners.chunks.len());
    }
}
