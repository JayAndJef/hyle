//! RAM of which the processor has newer copies in its caches.
//!
//! An IOMMU whose `ECAP.C` is 0 does not look into these caches (section 3.10). It sees a write
//! only when the line of 64 bytes has reached the RAM. A flush makes sure of that. Without one,
//! the line may arrive at any time or never, because the processor decides when it needs the
//! space.
//!
//! So each line has several versions: the one that is in RAM for certain, and all that were
//! written after it. A coherent IOMMU always reads the last one, and any other IOMMU can read
//! each of them.

use std::collections::HashMap;
use std::ops::Range;

/// How many bytes a line has.
pub const LINE: u64 = 64;

/// What was in RAM before the kernel made a table there, in every word. It looks like the entry
/// of a Page that a device can read and write, so a forgotten flush of zeros is noticed.
pub const DIRT: u64 = 0x12_3456_7803;

type Line = [u64; 8];

static DIRTY: [Line; 1] = [[DIRT; 8]];

/// The RAM.
#[derive(Clone, Debug)]
pub struct Copies {
    /// The versions of each line, from the one that is in RAM to the newest one.
    lines: HashMap<u64, Vec<Line>>,
    /// Where programs have their objects. These lines are full of dirt at first. All others do
    /// not exist before boot writes them.
    objects: Range<u64>,
}

impl Copies {
    pub fn new(objects: Range<u64>) -> Self {
        Self {
            lines: HashMap::new(),
            objects,
        }
    }

    fn versions(&self, line: u64) -> Option<&[Line]> {
        match self.lines.get(&line) {
            Some(versions) => Some(versions),
            None => self.objects.contains(&line).then_some(&DIRTY),
        }
    }

    /// Returns what an IOMMU can read at an address, 8 or 16 bytes at once.
    pub fn read<const WORDS: usize>(
        &self,
        at: u64,
        is_coherent: bool,
    ) -> Option<Vec<[u64; WORDS]>> {
        let line = at & !(LINE - 1);
        let first = usize::try_from(at % LINE / 8).unwrap();
        let versions = self.versions(line)?;
        let versions = if is_coherent {
            &versions[versions.len() - 1..]
        } else {
            versions
        };
        let mut all: Vec<[u64; WORDS]> = Vec::with_capacity(versions.len());
        for version in versions {
            let words = std::array::from_fn(|index| version[first + index]);
            if !all.contains(&words) {
                all.push(words);
            }
        }
        Some(all)
    }

    /// The processor writes these words at once.
    pub fn write(&mut self, at: u64, words: &[u64]) {
        let line = at & !(LINE - 1);
        let first = usize::try_from(at % LINE / 8).unwrap();
        let versions = self.versions(line).expect("a write to RAM");
        let mut new = *versions.last().unwrap();
        new[first..first + words.len()].copy_from_slice(words);
        self.add(line, new);
    }

    /// The processor writes one word everywhere in these 4 KiB.
    pub fn fill(&mut self, at: u64, word: u64) {
        for line in lines_of(at, 4096 / LINE) {
            self.add(line, [word; 8]);
        }
    }

    fn add(&mut self, line: u64, new: Line) {
        if !self.lines.contains_key(&line) {
            let old = self.versions(line).expect("a write to RAM").to_vec();
            self.lines.insert(line, old);
        }
        let versions = self.lines.get_mut(&line).unwrap();
        if versions.last() != Some(&new) {
            versions.push(new);
        }
    }

    /// The processor writes its copies of these lines to RAM.
    pub fn flush(&mut self, at: u64, count: u64) {
        for line in lines_of(at, count) {
            if let Some(versions) = self.lines.get_mut(&line) {
                versions.drain(..versions.len() - 1);
            }
        }
    }

    /// Boot has made 4 KiB of zeros here for the IOMMUs, and has flushed them.
    pub fn boot_table(&mut self, at: u64) {
        for line in lines_of(at, 4096 / LINE) {
            self.lines.entry(line).or_insert_with(|| vec![[0; 8]]);
        }
    }

    /// Boot has written there, and has flushed it.
    pub fn boot(&mut self, at: u64, words: &[u64]) {
        self.write(at, words);
        self.flush(at, 1);
    }
}

fn lines_of(at: u64, count: u64) -> impl Iterator<Item = u64> {
    let first = at & !(LINE - 1);
    (0..count).map(move |index| first + LINE * index)
}

/// A line that was not flushed can have arrived or not, and one that was flushed has.
#[test]
fn a_line_arrives_at_any_time() {
    let mut ram = Copies::new(0..0x2000);
    ram.boot_table(0x9000);
    ram.boot(0x9008, &[5]);
    ram.write(0x9008, &[6]);
    ram.write(0x9010, &[7]);
    // The newer write to the same line cannot arrive before the older one.
    let pairs = ram.read::<2>(0x9008, false).unwrap();
    assert_eq!(pairs, [[5, 0], [6, 0], [6, 7]]);
    assert_eq!(ram.read(0x9008, true), Some(vec![[6, 7]]));
    // Another line helps nothing.
    ram.flush(0x9040, 63);
    assert_eq!(ram.read::<1>(0x9008, false).unwrap().len(), 2);
    ram.flush(0x9038, 1);
    assert_eq!(ram.read(0x9008, false), Some(vec![[6, 7]]));
}

/// New tables lie where something else was.
#[test]
fn zeros_must_be_flushed_too() {
    let mut ram = Copies::new(0..0x2000);
    ram.fill(0x1000, 0);
    assert_eq!(ram.read(0x1ff8, false), Some(vec![[DIRT], [0]]));
    ram.flush(0x1000, 64);
    assert_eq!(ram.read(0x1ff8, false), Some(vec![[0]]));
    assert_eq!(ram.read(0xff8, false), Some(vec![[DIRT]]));
    assert_eq!(ram.read::<1>(0x2000, false), None);
}
