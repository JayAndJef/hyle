//! Reading the first program from an ELF file, the usual format of programs on
//! Linux.
//!
//! The file starts with a header of 64 bytes. It says where the segment table is.
//! Each entry of that table has 56 bytes and describes one part of the file: where
//! its bytes are, and where they go in the program's address space. Only entries
//! of the kind "load" matter here. The file also has a list of sections, for
//! linkers and debuggers, which this module ignores.
//!
//! [`Program::new`] checks everything that the kernel relies on. No file can make
//! this module panic or read outside the file. Numbers in the file can lie at any
//! address, aligned or not.

use crate::addr::SizeBits;
use crate::boot::BootError;

/// The size of the header at the start of the file.
const HEADER: usize = 64;

/// The size of an entry of the segment table.
const ENTRY: usize = 56;

/// The lowest address a segment can have. Page 0 stays free, so that using a null
/// pointer is a fault.
const LOWEST: u64 = 0x1000;

/// The address that every segment must end at or before. That leaves room above
/// it for what the kernel adds, such as the stack.
const LIMIT: u64 = 0x7fff_0000_0000;

/// A part of the program that goes to one place with one kind of access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment<'a> {
    /// Where it starts in the program's address space: a multiple of 4,096.
    pub address: u64,
    /// What its first bytes are. The bytes after them, up to `size`, are zero.
    pub bytes: &'a [u8],
    /// How many bytes it has in RAM: at least 1, and at least as many as `bytes`.
    pub size: u64,
    /// Whether the program may write to it.
    pub writable: bool,
    /// Whether the program may execute it.
    pub executable: bool,
}

impl Segment<'_> {
    /// Returns the address after the last page of the segment. This is exact,
    /// because [`Segment::check`] keeps every segment far below the last address.
    const fn end_of_pages(&self) -> u64 {
        let end = self.address.saturating_add(self.size);
        match end.checked_next_multiple_of(SizeBits::PAGE.bytes()) {
            Some(end) => end,
            None => u64::MAX,
        }
    }

    /// Fails unless the segment can be loaded, whatever the others are.
    const fn check(&self) -> Result<(), BootError> {
        if !self.address.is_multiple_of(SizeBits::PAGE.bytes()) {
            return Err(BootError::SegmentNotAligned);
        }
        let fits = match self.address.checked_add(self.size) {
            Some(end) => self.address >= LOWEST && end <= LIMIT,
            None => false,
        };
        if !fits {
            return Err(BootError::SegmentOutOfRange);
        }
        if self.writable && self.executable {
            return Err(BootError::WritableAndExecutable);
        }
        Ok(())
    }

    /// Reports whether both segments have bytes in the same page.
    const fn shares_page_with(&self, other: &Segment<'_>) -> bool {
        self.address < other.end_of_pages() && other.address < self.end_of_pages()
    }
}

/// A program that has passed all checks.
///
/// # Examples
/// ```no_run
/// use kcore::elf::Program;
///
/// # let file: &[u8] = &[];
/// let program = Program::new(file).unwrap();
/// let mut index = 0;
/// while let Some(segment) = program.segment(index) {
///     // Make Pages for `segment.size` bytes at `segment.address`.
///     index += 1;
/// }
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Program<'a> {
    /// The whole file.
    file: &'a [u8],
    /// The address of the first instruction.
    entry: u64,
    /// Where the segment table starts in the file.
    table: usize,
    /// How many entries the table has, of any kind.
    entries: usize,
}

impl<'a> Program<'a> {
    /// Checks the header and every segment.
    ///
    /// The time grows with the square of the number of segments. A program
    /// usually has three or four.
    ///
    /// # Errors
    /// The first problem found, in this order:
    /// - In the header: `NotElf`, `CutShort`, `Not64Bit`, `NotLittleEndian`,
    ///   `UnknownVersion`, `NotFixedAddress`, `WrongProcessor`, `WrongEntrySize`.
    /// - In each segment: `CutShort`, `SegmentTooSmall`, `SegmentNotAligned`,
    ///   `SegmentOutOfRange`, `WritableAndExecutable`, `SegmentsOverlap`.
    /// - At the end: `EntryNotExecutable`. A program without segments fails here.
    pub fn new(file: &'a [u8]) -> Result<Self, BootError> {
        let program = Self::read_header(file)?;
        let mut entry_found = false;
        let mut index = 0;
        while index < program.entries {
            if let Some(segment) = program.load_entry(index)? {
                segment.check()?;
                let mut earlier = 0;
                while earlier < index {
                    if let Some(other) = program.load_entry(earlier)?
                        && segment.shares_page_with(&other)
                    {
                        return Err(BootError::SegmentsOverlap);
                    }
                    earlier = earlier.saturating_add(1);
                }
                let end = segment.address.saturating_add(segment.size);
                if segment.executable && segment.address <= program.entry && program.entry < end {
                    entry_found = true;
                }
            }
            index = index.saturating_add(1);
        }
        if entry_found {
            Ok(program)
        } else {
            Err(BootError::EntryNotExecutable)
        }
    }

    /// Returns the address of the first instruction.
    #[must_use]
    pub const fn entry(&self) -> u64 {
        self.entry
    }

    /// Returns segment number `index`, in the order of the file, or `None` after
    /// the last one. Leaves out entries that load nothing.
    #[must_use]
    pub fn segment(&self, index: usize) -> Option<Segment<'a>> {
        let mut left = index;
        let mut entry = 0;
        while entry < self.entries {
            // `new` has read every entry once, so none is an error here.
            if let Ok(Some(segment)) = self.load_entry(entry) {
                if left == 0 {
                    return Some(segment);
                }
                left = left.saturating_sub(1);
            }
            entry = entry.saturating_add(1);
        }
        None
    }

    /// Checks the header, and finds the segment table without looking into it.
    fn read_header(file: &'a [u8]) -> Result<Self, BootError> {
        if bytes_at(file, 0) != Some(*b"\x7fELF") {
            return Err(BootError::NotElf);
        }
        let Some(header) = file.get(..HEADER) else {
            return Err(BootError::CutShort);
        };
        // The bytes 4 to 6 say how to read everything after them.
        if bytes_at(header, 4) != Some([2]) {
            return Err(BootError::Not64Bit);
        }
        if bytes_at(header, 5) != Some([1]) {
            return Err(BootError::NotLittleEndian);
        }
        if bytes_at(header, 6) != Some([1]) || read_u32(header, 20)? != 1 {
            return Err(BootError::UnknownVersion);
        }
        // 2 is a program with fixed addresses.
        if read_u16(header, 16)? != 2 {
            return Err(BootError::NotFixedAddress);
        }
        // 62 is x86-64.
        if read_u16(header, 18)? != 62 {
            return Err(BootError::WrongProcessor);
        }
        if usize::from(read_u16(header, 54)?) != ENTRY {
            return Err(BootError::WrongEntrySize);
        }
        Ok(Self {
            file,
            entry: read_u64(header, 24)?,
            table: read_offset(header, 32)?,
            entries: usize::from(read_u16(header, 56)?),
        })
    }

    /// Reads one entry of the segment table. Returns `None` if it loads nothing:
    /// it is of another kind, or has no bytes in RAM.
    ///
    /// Checks that the entry and its bytes lie in the file, and that the bytes fit
    /// into the segment. [`Segment::check`] does the rest.
    fn load_entry(&self, index: usize) -> Result<Option<Segment<'a>>, BootError> {
        let start = self.table.saturating_add(index.saturating_mul(ENTRY));
        let Some(entry) = self.file.get(start..start.saturating_add(ENTRY)) else {
            return Err(BootError::CutShort);
        };
        // 1 is the kind "load".
        if read_u32(entry, 0)? != 1 {
            return Ok(None);
        }
        let flags = read_u32(entry, 4)?;
        let offset = read_offset(entry, 8)?;
        let size_in_file = read_u64(entry, 32)?;
        let size = read_u64(entry, 40)?;
        if size_in_file > size {
            return Err(BootError::SegmentTooSmall);
        }
        if size == 0 {
            return Ok(None);
        }
        // Without bytes in the file, the offset has no meaning.
        let bytes = if size_in_file == 0 {
            &[]
        } else {
            let len = usize::try_from(size_in_file).unwrap_or(usize::MAX);
            let Some(bytes) = self.file.get(offset..offset.saturating_add(len)) else {
                return Err(BootError::CutShort);
            };
            bytes
        };
        Ok(Some(Segment {
            address: read_u64(entry, 16)?,
            bytes,
            size,
            writable: flags & 2 != 0,
            executable: flags & 1 != 0,
        }))
    }
}

/// Returns the `N` bytes at `offset`, or `None` if they are not all there.
fn bytes_at<const N: usize>(from: &[u8], offset: usize) -> Option<[u8; N]> {
    let bytes = from.get(offset..offset.checked_add(N)?)?;
    <[u8; N]>::try_from(bytes).ok()
}

/// Reads a number of 2 bytes, lowest byte first.
fn read_u16(from: &[u8], offset: usize) -> Result<u16, BootError> {
    match bytes_at(from, offset) {
        Some(bytes) => Ok(u16::from_le_bytes(bytes)),
        None => Err(BootError::CutShort),
    }
}

/// Reads a number of 4 bytes, lowest byte first.
fn read_u32(from: &[u8], offset: usize) -> Result<u32, BootError> {
    match bytes_at(from, offset) {
        Some(bytes) => Ok(u32::from_le_bytes(bytes)),
        None => Err(BootError::CutShort),
    }
}

/// Reads a number of 8 bytes, lowest byte first.
fn read_u64(from: &[u8], offset: usize) -> Result<u64, BootError> {
    match bytes_at(from, offset) {
        Some(bytes) => Ok(u64::from_le_bytes(bytes)),
        None => Err(BootError::CutShort),
    }
}

/// Reads a position in the file. One that does not fit in a pointer is outside
/// every file.
fn read_offset(from: &[u8], offset: usize) -> Result<usize, BootError> {
    Ok(usize::try_from(read_u64(from, offset)?).unwrap_or(usize::MAX))
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Reading an entry never panics, wherever the header says that the table is
    /// and whatever the entry contains. A segment never has more bytes in the file
    /// than in RAM.
    #[kani::proof]
    fn any_entry_can_be_read() {
        let file: [u8; HEADER + ENTRY] = kani::any();
        let len: usize = kani::any();
        let program = Program {
            file: file.get(..len).unwrap_or(&file),
            entry: 0,
            table: kani::any(),
            entries: 1,
        };
        if let Ok(Some(segment)) = program.load_entry(kani::any()) {
            assert!(segment.size >= 1);
            assert!(segment.bytes.len() as u64 <= segment.size);
        }
    }

    /// Two segments that pass the checks and share no page have no address in
    /// common, not even within a page.
    #[kani::proof]
    fn separate_segments_have_no_page_in_common() {
        let any_segment = || Segment {
            address: kani::any(),
            bytes: &[],
            size: kani::any(),
            writable: kani::any(),
            executable: kani::any(),
        };
        let (a, b) = (any_segment(), any_segment());
        let (in_a, in_b): (u64, u64) = (kani::any(), kani::any());
        if a.check().is_ok()
            && b.check().is_ok()
            && !a.shares_page_with(&b)
            && in_a < a.size
            && in_b < b.size
        {
            assert!((a.address + in_a) >> 12 != (b.address + in_b) >> 12);
            assert!(a.address + in_a >= LOWEST && a.address + in_a < LIMIT);
        }
    }
}
