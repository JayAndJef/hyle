//! Random tables with right checksums, compared with the rules of the page in their shortest
//! form, and disks that return anything.

use partitions::{HYLE, Id, Partition, Sectors, Wanted, find};
use proptest::prelude::*;

use super::disk::{Entry, LINUX, Paper, id};
use super::{DISK, MINE};

/// The rules as the page has them, on numbers that cannot overflow and with the whole list at
/// once. It does not look at checksums, because those are right.
fn model(paper: &Paper, wanted: Wanted) -> Option<Partition> {
    let header = &paper.header;
    let wide = u128::from;
    let sector = wide(paper.size.into());
    // When the table counts.
    let kinds = [0, 1, 2, 3].map(|entry| paper.first[446 + 16 * entry + 4]);
    let is_first_right = paper.first[510..] == [0x55, 0xaa]
        && kinds.contains(&0xee)
        && kinds.iter().all(|kind| [0, 0xee].contains(kind));
    let size = wide(header.entries.into()) * wide(header.entry_size.into());
    let sectors = size.div_ceil(sector);
    let is_table_right = is_first_right
        && header.signature == *b"EFI PART"
        && header.version == 0x0001_0000
        && header.size >= 92
        && wide(header.size.into()) <= sector
        && header.own == 1
        && header.entries >= 1
        && header.entries <= 1_024
        && [128, 256, 512].contains(&header.entry_size)
        && header.list >= 2
        && wide(header.list) + sectors <= wide(header.first_usable)
        && header.first_usable <= header.last_usable
        && header.second < paper.count
        && wide(header.last_usable) + sectors < wide(header.second);
    if !is_table_right {
        return None;
    }
    // Which partition is used.
    let entries = paper.entries.iter().take(header.entries as usize);
    let entries = entries.filter(|entry| entry.kind != Entry::EMPTY.kind);
    let entries: Vec<_> = entries.copied().collect();
    let meant: Vec<_> = (0..entries.len())
        .filter(|index| match wanted {
            Wanted::Partition(id) => entries[*index].id == id,
            Wanted::BootDisk(_) => entries[*index].kind == HYLE,
        })
        .collect();
    let [index] = meant[..] else { return None };
    let own = entries[index];
    if own.kind != HYLE || matches!(wanted, Wanted::BootDisk(id) if id != header.disk) {
        return None;
    }
    // When a partition counts.
    let is_right = own.first <= own.last
        && own.first >= header.first_usable
        && own.last <= header.last_usable
        && (wide(own.first) * sector).is_multiple_of(4_096)
        && (wide(own.last) + 1 - wide(own.first)) * sector >= 4_096;
    let is_alone = entries.iter().enumerate().all(|(other_index, other)| {
        other.first <= other.last
            && (other_index == index || other.last < own.first || own.last < other.first)
    });
    (is_right && is_alone).then_some(Partition {
        disk: header.disk,
        id: own.id,
        first_sector: own.first,
        last_sector: own.last,
    })
}

/// How many sectors the disk has. So few that random partitions often touch each other.
const COUNT: u64 = 600;

/// The number of a sector near an interesting one, or any number.
fn sector() -> impl Strategy<Value = u64> {
    prop_oneof![
        12 => 0..COUNT + 4,
        // The first sectors of blocks.
        12 => (4..COUNT / 8).prop_map(|block| block * 8),
        1 => (0..9_u64).prop_map(|less| u64::MAX - less),
        1 => any::<u64>(),
    ]
}

fn entry() -> impl Strategy<Value = Entry> {
    let kind = prop_oneof![3 => Just(HYLE), 4 => Just(LINUX), 2 => Just(Entry::EMPTY.kind)];
    let own = prop_oneof![1 => Just(MINE), 1 => (0..200_u8).prop_map(id)];
    // Mostly a few blocks, so that several fit onto the disk.
    let last = prop_oneof![
        8 => (0..60_u64).prop_map(Ok),
        1 => sector().prop_map(Err),
    ];
    (kind, own, sector(), last).prop_map(|(kind, id, first, last)| {
        let last = last.map_or_else(|last| last, |more| first.saturating_add(more));
        Entry::new(kind, id, first, last)
    })
}

/// One change of a good header or of sector 0.
#[derive(Clone, Debug)]
enum Change {
    First(usize, u8),
    Size(u32),
    Own(u64),
    Second(u64),
    FirstUsable(u64),
    LastUsable(u64),
    List(u64),
    Entries(u32),
    EntrySize(u32),
    Disk,
    Count(u64),
}

fn change() -> impl Strategy<Value = Change> {
    let kind = prop_oneof![Just(0), Just(0xee), any::<u8>()];
    let count = prop_oneof![0..140_u32, 1_020..1_030_u32, any::<u32>()];
    let sizes = prop::sample::select(vec![0, 64, 127, 128, 192, 256, 512, 1_024, u32::MAX]);
    prop_oneof![
        (
            prop::sample::select(vec![450, 466, 482, 498, 510, 511]),
            kind
        )
            .prop_map(|(place, value)| Change::First(place, value)),
        prop_oneof![88..100_u32, 505..520_u32, 4_090..4_100_u32, any::<u32>()]
            .prop_map(Change::Size),
        sector().prop_map(Change::Own),
        sector().prop_map(Change::Second),
        sector().prop_map(Change::FirstUsable),
        sector().prop_map(Change::LastUsable),
        sector().prop_map(Change::List),
        count.prop_map(Change::Entries),
        sizes.prop_map(Change::EntrySize),
        Just(Change::Disk),
        sector().prop_map(Change::Count),
    ]
}

fn paper() -> impl Strategy<Value = Paper> {
    let size = prop::sample::select(vec![512, 4_096]);
    let entries = prop::collection::vec(entry(), 1..4);
    let changes = prop_oneof![
        2 => Just(Vec::new()),
        1 => prop::collection::vec(change(), 1..3),
    ];
    (size, entries, changes).prop_map(|(size, entries, changes)| {
        let mut paper = Paper::new(size, COUNT);
        paper.entries = entries;
        let header = &mut paper.header;
        for change in changes {
            match change {
                Change::First(place, value) => paper.first[place] = value,
                Change::Size(size) => header.size = size,
                Change::Own(place) => header.own = place,
                Change::Second(place) => header.second = place,
                Change::FirstUsable(place) => header.first_usable = place,
                Change::LastUsable(place) => header.last_usable = place,
                Change::List(place) => header.list = place,
                Change::Entries(count) => header.entries = count,
                Change::EntrySize(size) => header.entry_size = size,
                Change::Disk => header.disk = id(200),
                Change::Count(count) => paper.count = count,
            }
        }
        paper
    })
}

/// Checks what must be true whatever is on the disk.
fn check(paper: &Paper, found: &Partition) {
    assert!(found.first_sector <= found.last_sector);
    assert!(found.last_sector < paper.count);
    assert!(found.first_sector > 2, "it covers the table");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4_000))]

    #[test]
    fn it_finds_what_the_page_allows(paper in paper()) {
        for wanted in [Wanted::Partition(MINE), Wanted::BootDisk(DISK)] {
            let mut paper = paper.clone();
            let found = find(&mut paper, wanted);
            prop_assert_eq!(found.ok(), model(&paper, wanted), "{:?}", found);
            if let Ok(found) = found {
                check(&paper, &found);
            }
            prop_assert!(paper.reads.values().all(|reads| *reads <= 2));
        }
    }

    /// The bytes of a good disk, with a few that are different. The checksums are not repaired,
    /// and each round can bring others.
    #[test]
    fn damage_without_a_right_checksum_is_never_accepted(
        sector in 0..34_u64,
        byte in 0..512_usize,
        bits in 1..=255_u8,
    ) {
        let mut paper = Paper::new(512, COUNT);
        paper.header.size = 512;
        paper.entries = vec![Entry::new(HYLE, MINE, 80, 159)];
        let expected = find(&mut paper.clone(), Wanted::Partition(MINE)).unwrap();
        paper.flipped = Some((sector, byte, bits));
        match find(&mut paper, Wanted::Partition(MINE)) {
            // Most of sector 0 holds a program that nobody else reads.
            Ok(found) => {
                prop_assert_eq!(sector, 0);
                prop_assert_eq!(found, expected);
            }
            Err(reason) => prop_assert!(!reason.to_string().is_empty()),
        }
    }

    /// Nothing makes it panic, and it reads only what is on the disk.
    #[test]
    fn any_disk_gets_an_answer(
        size in prop_oneof![Just(512), Just(4_096), any::<u32>()],
        count in prop_oneof![0..5_u64, any::<u64>()],
        bytes in prop::collection::vec(any::<u8>(), 1..200),
    ) {
        struct Noise(u32, u64, Vec<u8>, usize);
        impl Sectors for Noise {
            type Error = u8;
            fn sector_size(&self) -> u32 {
                self.0
            }
            fn count(&self) -> u64 {
                self.1
            }
            fn read(&mut self, first: u64, bytes: &mut [u8]) -> Result<(), u8> {
                let sectors = bytes.len() as u64 / u64::from(self.0);
                assert!(first.checked_add(sectors).is_some_and(|end| end <= self.1));
                for byte in bytes.iter_mut() {
                    self.3 += 1;
                    *byte = self.2[self.3 % self.2.len()];
                }
                // So that it often gets past the first rules.
                if first == 0 {
                    bytes[446..510].fill(0);
                    bytes[450] = 0xee;
                    bytes[510..512].copy_from_slice(&[0x55, 0xaa]);
                }
                Ok(())
            }
        }
        let mut disk = Noise(size, count, bytes, 0);
        prop_assert!(find(&mut disk, Wanted::Partition(MINE)).is_err());
    }

    #[test]
    fn every_number_survives_as_text(bytes in any::<[u8; 16]>()) {
        let id = Id::from_bytes(bytes);
        let text = id.to_string();
        prop_assert_eq!(text.len(), 36);
        prop_assert_eq!(Id::parse(&text), Some(id));
        prop_assert_eq!(Id::parse(&text.to_uppercase()), Some(id));
        prop_assert_eq!(id.bytes(), bytes);
    }

    #[test]
    fn no_text_makes_it_panic(text in "[-0-9a-fA-F]{34,38}|.{0,40}") {
        if let Some(id) = Id::parse(&text) {
            prop_assert_eq!(id.to_string(), text.to_lowercase());
        }
    }
}

/// The random tables above must reach both answers often, or they show nothing.
#[test]
fn the_random_tables_are_a_mixture() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    let mut runner = TestRunner::deterministic();
    let papers = (0..3_000).map(|_| paper().new_tree(&mut runner).unwrap().current());
    let papers: Vec<_> = papers.collect();
    for wanted in [Wanted::Partition(MINE), Wanted::BootDisk(DISK)] {
        let good = papers.iter().filter(|paper| model(paper, wanted).is_some());
        let good = good.count();
        assert!((200..2_000).contains(&good), "{wanted:?}: {good}");
    }
}
