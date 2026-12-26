//! A disk on paper.

use std::collections::BTreeMap;

use partitions::Sectors;

/// The most often that `find` may read a sector. The contract says "a small, fixed number".
const MOST_READS: u32 = 8;

/// The largest list of partitions, in bytes.
const LARGEST_LIST: u64 = 1024 * 512;

/// Why a read has failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The test wanted this call to fail. The first call has the number 0.
    Broken(u32),
    /// The disk has no such sector.
    Outside,
}

/// Sectors that hold something. All others are full of zeros.
pub type Contents = BTreeMap<u64, Vec<u8>>;

/// A disk that counts what is read.
#[derive(Clone, Debug)]
pub struct Disk {
    pub sector_size: u32,
    pub count: u64,
    pub contents: Contents,
    /// From this call on, the disk has other contents.
    pub change: Option<(u32, Contents)>,
    /// Only this call fails.
    pub fails_at: Option<u32>,
    /// How many calls there were.
    pub calls: u32,
    /// How often each sector was read.
    pub reads: BTreeMap<u64, u32>,
}

impl Disk {
    pub fn new(sector_size: u32, count: u64) -> Self {
        Self {
            sector_size,
            count,
            contents: Contents::new(),
            change: None,
            fails_at: None,
            calls: 0,
            reads: BTreeMap::new(),
        }
    }

    /// Writes bytes from the start of a sector on, as far as the disk goes.
    pub fn write(&mut self, first: u64, bytes: &[u8]) {
        let size = self.sector_size as usize;
        for (position, piece) in bytes.chunks(size).enumerate() {
            let Some(sector) = first.checked_add(position as u64) else {
                return;
            };
            if sector < self.count {
                let mut whole = piece.to_vec();
                whole.resize(size, 0);
                self.contents.insert(sector, whole);
            }
        }
    }

    /// Returns bytes from the start of a sector on. What lies behind the end of the disk is 0.
    pub fn bytes(&self, first: u64, count: usize) -> Vec<u8> {
        let size = self.sector_size as usize;
        let mut bytes = Vec::new();
        for position in 0..count.div_ceil(size) {
            let sector = first.checked_add(position as u64);
            match sector.and_then(|sector| self.contents.get(&sector)) {
                Some(whole) => bytes.extend_from_slice(whole),
                None => bytes.resize(bytes.len() + size, 0),
            }
        }
        bytes.truncate(count);
        bytes
    }

    /// Checks that no sector was read too often, and not more than a table can have.
    #[track_caller]
    pub fn check_reads(&self) {
        for (sector, reads) in &self.reads {
            assert!(
                *reads <= MOST_READS,
                "sector {sector} was read {reads} times"
            );
        }
        let most = 2 + LARGEST_LIST / u64::from(self.sector_size.max(1));
        let sectors = self.reads.len() as u64;
        assert!(sectors <= most, "{sectors} sectors were read");
    }
}

impl Sectors for Disk {
    type Error = Failure;

    fn sector_size(&self) -> u32 {
        self.sector_size
    }

    fn count(&self) -> u64 {
        self.count
    }

    fn read(&mut self, first: u64, bytes: &mut [u8]) -> Result<(), Failure> {
        let size = self.sector_size as usize;
        assert!(
            !bytes.is_empty() && bytes.len() <= 4096,
            "{} bytes",
            bytes.len()
        );
        assert!(bytes.len().is_multiple_of(size), "{} bytes", bytes.len());
        let call = self.calls;
        self.calls += 1;
        if self.change.as_ref().is_some_and(|(when, _)| *when == call) {
            self.contents = self.change.take().expect("it was there").1;
        }
        for (position, sector) in bytes.chunks_mut(size).enumerate() {
            let number = first.checked_add(position as u64);
            let number = number.filter(|number| *number < self.count);
            let number = number.ok_or(Failure::Outside)?;
            *self.reads.entry(number).or_insert(0) += 1;
            match self.contents.get(&number) {
                Some(whole) => sector.copy_from_slice(whole),
                None => sector.fill(0),
            }
        }
        // The right bytes are there. So whoever forgets to look at the result finds a good table.
        if self.fails_at == Some(call) {
            return Err(Failure::Broken(call));
        }
        Ok(())
    }
}
