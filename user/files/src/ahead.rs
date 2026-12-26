//! Notices who reads a file from front to back, so that the next bytes can be on their way
//! before somebody asks for them.

use core::ops::Range;

/// How many bytes behind the end of a read should be on their way: two full records. More would
/// leave too few places for others.
const WINDOW: u64 = 1 << 18;

/// How many files can be read from front to back at the same time. If there are more, some of
/// them wait as often as without all this.
const READERS: usize = 4;

/// Somebody who reads a file.
#[derive(Clone, Copy, Debug, Default)]
struct Reader {
    /// The file.
    file: u32,
    /// Where the last read has ended.
    next: u64,
    /// Everything before this position has been asked for.
    begun: u64,
}

/// The last ones who have read a file.
///
/// **Example** with a file whose records have 128 KiB, in reads of 64 KiB:
///
/// | Read | On their way after it |
/// |---|---|
/// | 0 to 64 KiB | The records at 128 and 256 KiB |
/// | 64 to 128 KiB | Nothing more |
/// | 128 to 192 KiB | The one at 384 KiB too |
#[derive(Debug, Default)]
pub(crate) struct Readers {
    /// All of them. An unused one is like a reader of the file 0, which does not exist.
    readers: [Reader; READERS],
    /// Who is replaced next.
    oldest: usize,
}

impl Readers {
    /// Notes that somebody has read these bytes of a file. Returns the bytes that should be on
    /// their way now, in whole records. That is nothing if the read did not go on where another
    /// one has ended, and not at the start of the file either.
    pub(crate) fn note(&mut self, file: u32, read: Range<u64>, record: u64) -> Range<u64> {
        let same = |reader: &Reader| reader.file == file && reader.next == read.start;
        let known = self.readers.iter().position(same);
        let index = known.unwrap_or(self.oldest);
        let Some(reader) = self.readers.get_mut(index) else {
            return 0..0;
        };
        if known.is_none() {
            self.oldest = index.saturating_add(1) % READERS;
            *reader = Reader {
                file,
                ..Reader::default()
            };
        }
        reader.next = read.end;
        if known.is_none() && read.start > 0 {
            return 0..0;
        }
        let round = |position: u64| position.checked_next_multiple_of(record);
        let start = round(read.end).map(|start| start.max(reader.begun));
        let end = round(read.end.saturating_add(WINDOW));
        let (Some(start), Some(end)) = (start, end) else {
            return 0..0;
        };
        reader.begun = reader.begun.max(end);
        start..end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIB: u64 = 1024;

    #[test]
    fn each_record_is_asked_for_once() {
        let mut readers = Readers::default();
        let mut begun = 128 * KIB;
        for number in 0..100 {
            let read = number * 64 * KIB..(number + 1) * 64 * KIB;
            let next = readers.note(7, read.clone(), 128 * KIB);
            if !next.is_empty() {
                assert_eq!(next.start, begun);
                begun = next.end;
            }
            assert!(begun >= read.end + WINDOW && begun < read.end + WINDOW + 128 * KIB);
        }
    }

    #[test]
    fn only_who_reads_on_gets_something() {
        let mut readers = Readers::default();
        assert!(readers.note(7, 500..600, 4096).is_empty());
        assert!(readers.note(7, 700..800, 4096).is_empty());
        assert!(readers.note(8, 600..700, 4096).is_empty());
        assert!(!readers.note(7, 600..700, 4096).is_empty());
        // From the start once more.
        assert_eq!(readers.note(7, 0..100, 4096), 4096..WINDOW + 4096);
        assert_eq!(readers.note(7, 0..100, 4096), 4096..WINDOW + 4096);
    }

    #[test]
    fn several_files_do_not_disturb_each_other() {
        let mut readers = Readers::default();
        for number in 0..20 {
            for file in 1..=READERS as u32 {
                let read = number * 4096..(number + 1) * 4096;
                assert!(!readers.note(file, read, 4096).is_empty());
            }
        }
    }

    #[test]
    fn the_highest_positions_do_no_harm() {
        let mut readers = Readers::default();
        readers.note(7, 0..u64::MAX - 5, 4096);
        assert!(readers.note(7, u64::MAX - 5..u64::MAX, 4096).is_empty());
    }
}
