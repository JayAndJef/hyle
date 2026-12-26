//! Random tables: right ones, in which up to four things are changed. Their checksums are nearly
//! always right. The answer must be that of the [`model`](crate::model).

use proptest::prelude::*;
use proptest::sample::{Index, select};
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, TestRunner};

use crate::disk::Disk;
use crate::model::{self, Question};
use crate::table::{Entry, Table};
use crate::{DISK, LINUX, MARK, boot_disk, find, partition};

/// A number for a place on the disk: near another one that means something, or an extreme one.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// Near one of the numbers of the table.
    Near(Index, i64),
    /// This one.
    At(u64),
}

/// One change of a table.
#[derive(Clone, Debug)]
enum Change {
    First(Index, Place),
    Last(Index, Place),
    Kind(Index, [u8; 16]),
    /// The second partition gets the number of the first one.
    SameId(Index, Index),
    Swap(Index, Index),
    /// The entry has the type 0, but keeps everything else.
    Empty(Index),
    /// The partition has the number 0.
    NoId(Index),
    /// A byte that the page does not name: in sector 0, the header or an entry.
    Unnamed(Index, u8),
    /// The partition is somewhere else in the list.
    Move(Index, Index),
    Remove(Index),
    FirstUsable(Place),
    LastUsable(Place),
    Second(Place),
    List(Place),
    Own(Place),
    Entries(u32),
    EntrySize(u32),
    HeaderSize(u32),
    Version(u32),
    SectorZero(Index, u8),
    End([u8; 2]),
    Disk([u8; 16]),
    Count(Place),
    HeaderChecksum(u32),
    ListChecksum(u32),
}

fn place() -> impl Strategy<Value = Place> {
    prop_oneof![
        8 => (any::<Index>(), -1_i64..=1).prop_map(|(near, more)| Place::Near(near, more)),
        2 => (any::<Index>(), -9_i64..=9).prop_map(|(near, more)| Place::Near(near, more)),
        1 => select(vec![0, 1, 2, 3, 1 << 32, 1 << 63, (1 << 63) - 1, u64::MAX - 1, u64::MAX])
            .prop_map(Place::At),
    ]
}

fn change() -> impl Strategy<Value = Change> {
    let index = any::<Index>;
    let sizes = vec![0, 91, 92, 93, 511, 512, 513, 4095, 4096, 4097, u32::MAX];
    prop_oneof![
        // Most changes are at the partitions.
        8 => (index(), place()).prop_map(|(entry, place)| Change::First(entry, place)),
        8 => (index(), place()).prop_map(|(entry, place)| Change::Last(entry, place)),
        4 => (index(), select(vec![MARK, LINUX])).prop_map(|(entry, kind)| Change::Kind(entry, kind)),
        2 => (index(), index()).prop_map(|(from, to)| Change::SameId(from, to)),
        2 => (index(), index()).prop_map(|(first, second)| Change::Swap(first, second)),
        4 => (index(), index()).prop_map(|(entry, to)| Change::Move(entry, to)),
        1 => index().prop_map(Change::Remove),
        3 => index().prop_map(Change::Empty),
        1 => index().prop_map(Change::NoId),
        3 => (index(), any::<u8>()).prop_map(|(place, byte)| Change::Unnamed(place, byte)),
        3 => place().prop_map(Change::FirstUsable),
        3 => place().prop_map(Change::LastUsable),
        3 => place().prop_map(Change::Second),
        2 => place().prop_map(Change::List),
        1 => place().prop_map(Change::Own),
        2 => select(vec![0, 1, 2, 127, 128, 1023, 1024, 1025, 1 << 25, u32::MAX])
            .prop_map(Change::Entries),
        2 => select(vec![0, 64, 128, 192, 256, 512, 1024, 1 << 31]).prop_map(Change::EntrySize),
        2 => select(sizes).prop_map(Change::HeaderSize),
        1 => select(vec![0, 0x1_0000, 0x1_0001, 0x2_0000, 0x100]).prop_map(Change::Version),
        2 => (index(), select(vec![0, 0xee, 0x07, 0x83]))
            .prop_map(|(entry, kind)| Change::SectorZero(entry, kind)),
        1 => select(vec![[0x55, 0xaa], [0xaa, 0x55], [0, 0]]).prop_map(Change::End),
        1 => select(vec![DISK, [0xd1; 16], [0; 16]]).prop_map(Change::Disk),
        2 => place().prop_map(Change::Count),
        1 => any::<u32>().prop_map(Change::HeaderChecksum),
        1 => any::<u32>().prop_map(Change::ListChecksum),
    ]
}

/// The number of a partition in a random table.
fn id(position: usize) -> [u8; 16] {
    Entry::linux(position as u32, 0, 0).id
}

prop_compose! {
    /// A right table with up to six partitions that share nothing. About a third is marked.
    fn right_table()(
        sector_size in select(vec![512, 4096]),
        entries in select(vec![1_u32, 2, 3, 5, 8, 33, 128, 129, 200, 1024]),
        entry_size in select(vec![128, 256, 512]),
        blocks in prop_oneof![3 => 600_u64..2_000, 1 => 1_u64 << 50..=1 << 51],
        // The gap before each partition and its size, both in blocks, and what it is.
        partitions in prop::collection::vec((0_u64..3, 1_u64..60, 0..3), 1..=6),
        places in prop::collection::vec(any::<Index>(), 6),
        gap in 0_u64..3,
        starts_high in any::<bool>(),
    ) -> Table {
        let block = u64::from(4096 / sector_size);
        let mut table = Table::new(sector_size, blocks * block, entries, entry_size);
        table.header.list += gap;
        table.header.first_usable += 2 * gap;
        let start = table.header.first_usable.div_ceil(block);
        // Large disks also have partitions around 2^52 bytes and more.
        let mut next = if starts_high { start.max(blocks / 2) } else { start };
        for (position, (before, size, kind)) in partitions.into_iter().enumerate() {
            let first = (next + before) * block;
            let last = first + size * block - 1;
            next += before + size;
            if last > table.header.last_usable {
                break;
            }
            let mut entry = Entry::linux(position as u32, first, last);
            entry.kind = if kind == 0 { MARK } else { LINUX };
            // A free place of the list, from a random one on.
            let from = places[position].index(entries as usize);
            let mut free = (0..entries as usize).map(|more| (from + more) % entries as usize);
            let free = free.find(|place| table.entry(*place) == &Entry::EMPTY);
            if let Some(place) = free {
                *table.entry(place) = entry;
            }
        }
        table
    }
}

/// The places of the list that hold something.
fn used(table: &Table) -> Vec<usize> {
    let places = 0..table.entries.len();
    places
        .filter(|place| table.entries[*place] != Entry::EMPTY)
        .collect()
}

/// Turns a place into a number.
fn resolve(table: &Table, place: Place) -> u64 {
    let (index, more) = match place {
        Place::At(number) => return number,
        Place::Near(index, more) => (index, more),
    };
    let header = &table.header;
    let mut numbers = vec![
        header.list,
        header.first_usable,
        header.last_usable,
        header.second,
        header.list.saturating_add(table.list_sectors()),
        table.count,
    ];
    for place in used(table) {
        numbers.extend([table.entries[place].first, table.entries[place].last]);
    }
    numbers[index.index(numbers.len())].wrapping_add_signed(more)
}

fn apply(table: &mut Table, change: &Change) {
    let used = used(table);
    let which = |index: &Index| (!used.is_empty()).then(|| used[index.index(used.len())]);
    match change {
        Change::First(entry, place) => {
            if let Some(entry) = which(entry) {
                table.entries[entry].first = resolve(table, *place);
            }
        }
        Change::Last(entry, place) => {
            if let Some(entry) = which(entry) {
                table.entries[entry].last = resolve(table, *place);
            }
        }
        Change::Kind(entry, kind) => {
            if let Some(entry) = which(entry) {
                table.entries[entry].kind = *kind;
            }
        }
        Change::SameId(from, to) => {
            if let (Some(from), Some(to)) = (which(from), which(to)) {
                table.entries[to].id = table.entries[from].id;
            }
        }
        Change::Swap(first, second) => {
            if let (Some(first), Some(second)) = (which(first), which(second)) {
                table.entries.swap(first, second);
            }
        }
        Change::Move(entry, to) => {
            if let Some(entry) = which(entry) {
                let to = to.index(table.header.entries.clamp(1, 1024) as usize);
                table.entry(to);
                table.entries.swap(entry, to);
            }
        }
        Change::Remove(entry) => {
            if let Some(entry) = which(entry) {
                table.entries[entry] = Entry::EMPTY;
            }
        }
        Change::Empty(entry) => {
            if let Some(entry) = which(entry) {
                table.entries[entry].kind = [0; 16];
            }
        }
        Change::NoId(entry) => {
            if let Some(entry) = which(entry) {
                table.entries[entry].id = [0; 16];
            }
        }
        Change::Unnamed(place, byte) => match place.index(600) {
            place @ 0..446 => table.sector_0_bytes.push((place, *byte)),
            place @ 446..450 => table.header_bytes.push((20 + place - 446, *byte)),
            place @ 450..500 => table.header_bytes.push((92 + place - 450, *byte)),
            // An attribute, or a part of the name, of the first entry.
            place => table.list_bytes.push((48 + (place - 500) % 80, *byte)),
        },
        Change::FirstUsable(place) => table.header.first_usable = resolve(table, *place),
        Change::LastUsable(place) => table.header.last_usable = resolve(table, *place),
        Change::Second(place) => table.header.second = resolve(table, *place),
        Change::List(place) => table.header.list = resolve(table, *place),
        Change::Own(place) => table.header.own = resolve(table, *place),
        Change::Entries(entries) => table.header.entries = *entries,
        Change::EntrySize(size) => table.header.entry_size = *size,
        Change::HeaderSize(size) => table.header.size = *size,
        Change::Version(version) => table.header.version = *version,
        Change::SectorZero(entry, kind) => table.kinds[entry.index(4)] = *kind,
        Change::End(end) => table.end = *end,
        Change::Disk(disk) => table.header.disk = *disk,
        Change::Count(place) => table.count = resolve(table, *place),
        Change::HeaderChecksum(error) => table.header_error = *error,
        Change::ListChecksum(error) => table.list_error = *error,
    }
}

prop_compose! {
    fn table()(
        mut table in right_table(),
        changes in prop::collection::vec(change(), 0..=4),
    ) -> Table {
        for change in &changes {
            apply(&mut table, change);
        }
        table
    }
}

/// Compares every question that can have an answer, and returns how many had one.
fn compare(disk: &Disk) -> Result<u32, TestCaseError> {
    let disks = [DISK, [0xd1; 16], [0; 16]];
    let mut questions = disks.map(Question::BootDisk).to_vec();
    questions.push(Question::Partition([0; 16]));
    questions.extend((0..6).map(|position| Question::Partition(id(position))));
    let table = model::read(disk);
    let mut answers = 0;
    for question in questions {
        let wanted = match question {
            Question::Partition(id) => partition(id),
            Question::BootDisk(id) => boot_disk(id),
        };
        let expected = table
            .as_ref()
            .and_then(|table| model::answer(table, question));
        // The page does not say whether `boot-disk` finds a partition whose own number is 0.
        if expected.as_ref().is_some_and(|row| row.id == [0; 16]) {
            continue;
        }
        let found = find(&mut disk.clone(), wanted);
        let places = found.map(|found| (found.first_sector.into(), found.last_sector.into()));
        let right = expected.as_ref().map(|row| (row.first, row.last));
        prop_assert_eq!(places, right, "{:?}", question);
        let (Some(found), Some(row), Some(table)) = (found, expected, &table) else {
            continue;
        };
        answers += 1;
        prop_assert_eq!(found.id.bytes().to_vec(), row.id);

        // What must hold for each partition that is used, whatever the model says.
        prop_assert_eq!(&found.disk.bytes()[..], &table.disk[..]);
        let (first, last) = (
            u128::from(found.first_sector),
            u128::from(found.last_sector),
        );
        prop_assert!(first <= last && last < u128::from(disk.count));
        // It is behind the first copy of the table, and before the second one.
        prop_assert!(first > 2 && last + table.list_sectors < table.second);
        let same: Vec<_> = table
            .rows
            .iter()
            .filter(|row| row.first <= last && first <= row.last)
            .collect();
        prop_assert_eq!(same.len(), 1, "another one shares a sector");
        prop_assert_eq!(&same[0].kind[..], &MARK[..]);
    }
    Ok(answers)
}

fn config(cases: u32) -> Config {
    Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    }
}

proptest! {
    #![proptest_config(config(1500))]

    #[test]
    fn random_tables_give_what_the_page_says(table in table()) {
        compare(&table.disk())?;
    }

    /// Bytes that differ without a new checksum. Only those that no checksum covers may do so.
    #[test]
    fn random_damage_is_noticed(
        table in right_table(),
        byte in any::<Index>(),
        bit in 0..8_u8,
        sector in 0_u64..4,
    ) {
        let mut disk = table.disk();
        let contents = disk.contents.entry(sector);
        let contents = contents.or_insert_with(|| vec![0; table.sector_size as usize]);
        // Of sector 0, the page only reads the types and the end.
        let place = if sector == 0 {
            [450, 466, 482, 498, 510, 511][byte.index(6)]
        } else {
            byte.index(contents.len())
        };
        contents[place] ^= 1_u8 << bit;
        // The model takes an entry without a type for an empty one, but only a right checksum
        // lets it count.
        compare(&disk)?;
    }

    /// Whatever the disk holds, and however it changes, nothing panics.
    #[test]
    fn a_random_change_while_it_is_read_does_no_harm(
        before in table(),
        after in table(),
        call in 0_u32..12,
    ) {
        for wanted in [boot_disk(DISK), partition(id(0))] {
            let mut disk = before.disk();
            let mut other = after.clone();
            other.sector_size = before.sector_size;
            disk.change = Some((call, other.disk().contents));
            // Each sector is the old or the new one, so this can find something of either.
            if let Some(found) = find(&mut disk, wanted) {
                prop_assert!(found.first_sector <= found.last_sector);
                prop_assert!(found.last_sector < disk.count);
            }
        }
    }
}

/// A random test shows nothing if every table is refused, or none.
#[test]
fn the_random_tables_are_right_and_wrong() {
    let mut runner = TestRunner::deterministic();
    let (mut used, mut unused) = (0, 0);
    for _ in 0..500 {
        let table = table()
            .new_tree(&mut runner)
            .expect("it has no filter")
            .current();
        match compare(&table.disk()) {
            Ok(0) => unused += 1,
            Ok(_) => used += 1,
            Err(error) => panic!("{error}"),
        }
    }
    assert!(
        used > 100 && unused > 100,
        "{used} are used, {unused} are not"
    );
}
