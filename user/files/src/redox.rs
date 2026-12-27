//! Keeps files and folders on a disk, with the file system RedoxFS.
//!
//! `docs/design/disk-files.md` explains how a change gets to the disk. This page of the
//! reference lists what the library does not do, and where this module does it.
//!
//! # What RedoxFS 0.9.0 leaves to us
//!
//! | The library | Here |
//! |---|---|
//! | Never flushes | [`CachedDisk`] does, before and after each header |
//! | Goes on with the old state after a failed write, although the new one can be on the disk | [`DiskFiles::repair`] |
//! | Leaves old bytes behind the end of a file | [`write_part`] fills every gap with zeros |
//! | Loses the last part of a file that is shortened or removed | [`fill_last_record`] |
//! | Needs free blocks also to remove something | [`DiskFiles::kept`] |
//! | Mixes up its list of removed files that are still open, as soon as that has a second block | [`MAX_NAMELESS`] |
//! | Can write after a request that only reads, at every 1,024th state | [`DiskFiles::read`] never ends a transaction with success |
//! | Sets no times of folders or links, and none backwards | [`touch`] |
//! | Loses names without an error if too many long ones, or too many with the same checksum, are in one block of a folder | [`DiskFiles::add_name`] counts them |
//! | Stores a block of a folder as the compiler lays it out | A test notices if a new compiler does it in another way |
//! | Takes a failed read for a name that does not exist, in some places | [`CachedDisk`] refuses to write after one |
//! | Believes every header with the right checksum | [`DiskFiles::open`] checks what it can |
//!
//! # Numbers
//! RedoxFS gives each file and folder a number from 1 to 2^32 − 1, and the folder at the top
//! has 1. These are also the numbers that programs see.

use alloc::collections::BTreeSet;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;
use core::ops::Range;

use protocol::Error;
use protocol::files::{DISK_FAILED, FULL, Moment, Thing, check_name};
use redoxfs::{
    BLOCK_SIZE, DirEntry, FileSystem, HEADER_RING, Header, Node as DiskNode, SIGNATURE,
    Transaction, TreeData, TreePtr, VERSION,
};
use syscall::error::{self as code, EAGAIN, EEXIST, EIO, ENOENT, ENOMEM, ENOSPC};

use crate::ahead::Readers;
use crate::blocks::{BLOCK, Blocks, Broken, MOST};
use crate::cached::{CachedDisk, RedoxDisk};
use crate::memory;
use crate::store::{New, Node, Number, Space, Store};

/// The result of a function of the library.
type DiskResult<T = ()> = code::Result<T>;

/// Something that the library reads or changes in one step.
type Step<'a, D> = Transaction<'a, D>;

/// How many blocks the cache of the server can hold: 4 MiB.
pub const CACHE: usize = 1024;

/// The fewest blocks that are kept back.
const LEAST_KEPT: u64 = 256;

/// One of so many blocks is kept back.
const KEPT_SHARE: u64 = 64;

/// The most files that can be open without a name. The list of them has one block then.
///
/// With a second block, `release_unused_nodes` of the library links the older one to the newer
/// one instead of the other way round. The list would then point to free blocks.
const MAX_NAMELESS: usize = 1020;

/// The number of the folder that holds everything else.
pub(crate) const TOP: Number = Number::MIN;

/// The first block that the library uses for anything but headers.
const FIRST_BLOCK: u64 = HEADER_RING + 1;

/// A disk whose newest header has a higher generation was made to do harm. The library adds 1 for
/// each change, and nobody gets this far.
const HIGHEST_GENERATION: u64 = 1 << 62;

/// The memory that any request needs: some records of 128 KiB, and the blocks on the way there.
const FOR_READING: usize = 1 << 19;

/// The memory that a change needs, which keeps all new blocks until the end. A `write` of 256 KiB
/// can touch 3 records of 128 KiB, and behind a gap also the last one before it.
const FOR_CHANGING: usize = 5 << 18;

/// The memory for each row of free blocks: the library copies the list of them for each
/// request, and writes it down again from time to time.
const FOR_FREE_ROW: usize = 128;

/// The memory for each record of a file that is removed or emptied.
const FOR_RECORD: u64 = 160;

/// How many headers are read at the same time.
const HEADERS_AT_ONCE: usize = 4 * MOST;

/// The most entries that a block of a folder can have, with names of one byte.
const MAX_ENTRIES: u64 = 682;

/// Zeros for a gap in a file.
static ZEROS: [u8; MOST * BLOCK] = [0; MOST * BLOCK];

/// Why the server does not use a disk. It has not changed anything there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WhyNot {
    /// It does not answer, or cannot be read.
    Broken,
    /// It has only zeros where a file system would begin.
    Empty,
    /// It holds something else.
    Unknown,
    /// It holds RedoxFS in a version that the server does not know.
    OtherVersion(u64),
    /// The file system is encrypted.
    Encrypted,
    /// There are headers of more than one file system, so nobody knows which one counts.
    Mixed,
    /// The file system is larger than the disk.
    TooLarge,
    /// What the newest header points to does not fit together, or cannot be read.
    Damaged,
    /// More removed files than the library can handle have been open at the end.
    TooManyRemoved,
    /// The server has too little memory for it.
    NoMemory,
}

impl fmt::Display for WhyNot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Broken => "it cannot be read",
            Self::Empty => "it is empty",
            Self::Unknown => "it holds no file system that this server knows",
            Self::OtherVersion(version) => {
                return write!(
                    f,
                    "it holds RedoxFS in version {version}, and not {VERSION}"
                );
            }
            Self::Encrypted => "its file system is encrypted",
            Self::Mixed => "it holds the headers of several file systems",
            Self::TooLarge => "its file system is larger than the disk",
            Self::Damaged => "its file system is damaged",
            Self::TooManyRemoved => "its file system has too many removed files to clean up",
            Self::NoMemory => "there is not enough memory for its file system",
        };
        f.write_str(text)
    }
}

/// Returns why a disk cannot be used that the library cannot read. If only memory is missing, nobody
/// may think that the disk is damaged, and make a new file system.
fn why_not(error: code::Error) -> WhyNot {
    if error.errno == ENOMEM {
        WhyNot::NoMemory
    } else {
        WhyNot::Damaged
    }
}

/// The files and folders of a disk.
///
/// # A change
/// 1. The server finishes what an earlier failure has left: [`repair`](Self::repair).
/// 2. The library does everything in memory. If something goes wrong, nothing has happened.
/// 3. It writes the new blocks to unused places, and then the header, as [`CachedDisk`]
///    explains.
/// 4. If that fails, the old state goes on to count here, and the next change begins with a
///    repair.
pub struct DiskFiles<D: RedoxDisk> {
    /// The library, with the newest header that counts.
    fs: FileSystem<D>,
    /// The folder at the top. Only this server changes it, so nobody has to read it again. All
    /// requests need it, also those for `/bin`, which work without the disk.
    top: Node,
    /// `None` if the header of [`fs`](Self::fs) is stored for certain, and is the newest one on
    /// the disk. Otherwise the highest generation that can be there.
    tried: Option<u64>,
    /// The files that have lost their name, but are still on the disk because of a stream.
    nameless: BTreeSet<u32>,
    /// Whether some of them have no stream any more.
    has_leftovers: bool,
    /// How many blocks are kept back.
    kept: u64,
    /// Who reads a file from front to back.
    readers: Readers,
}

impl<D: RedoxDisk> fmt::Debug for DiskFiles<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiskFiles")
            .field("header", &self.fs.header)
            .field("tried", &self.tried)
            .field("nameless", &self.nameless)
            .finish_non_exhaustive()
    }
}

impl<D: RedoxDisk> DiskFiles<D> {
    /// Looks for the file system, and opens it. `places` is how many blocks the cache can hold.
    /// [`CACHE`] is a good number. If the disk can be written, this also frees the
    /// files that were open without a name when the server or the computer stopped.
    ///
    /// # Errors
    /// Why that does not work. The disk has not changed then.
    pub fn open(blocks: D::Blocks, places: usize) -> Result<Self, WhyNot> {
        memory::check_for(FOR_CHANGING).map_err(|_| WhyNot::NoMemory)?;
        let mut disk = CachedDisk::new(blocks, places).map_err(|Broken| WhyNot::Broken)?;
        let (header_block, start) = find_header(&mut disk)?;
        let newest = check_ring(&mut disk, start)?;
        disk.set_ring(start);
        disk.begin();
        // Without cleaning up, because that writes, and loses parts of files.
        let fs =
            FileSystem::open(D::new(disk), None, Some(header_block), false).map_err(why_not)?;
        if fs.block != start || fs.header.generation() != newest.generation() {
            return Err(WhyNot::Damaged);
        }
        check_free(&fs)?;
        let blocks = newest.size() / BLOCK_SIZE;
        let mut files = Self {
            top: Node {
                number: TOP,
                thing: Thing::Folder,
                size: 0,
                time: Moment::default(),
            },
            tried: Some(newest.generation()),
            nameless: BTreeSet::new(),
            has_leftovers: false,
            kept: (blocks / KEPT_SHARE).max(LEAST_KEPT),
            readers: Readers::default(),
            fs,
        };
        files.check_contents()?;
        if files.can_change() {
            // The first flush can also report what an earlier server has lost. The second one
            // cannot. If the disk still fails then, the next change tries again.
            let result = files.repair().or_else(|_| files.repair());
            let _ = result.and_then(|()| files.tidy());
        }
        Ok(files)
    }

    /// Reads the top folder and the list of files without a name, which nobody holds now.
    fn check_contents(&mut self) -> Result<(), WhyNot> {
        let nameless = self.look_into(|step| {
            let top = step.read_tree(TreePtr::<DiskNode>::root())?;
            let top = node_of(&top).filter(|top| top.thing == Thing::Folder);
            let top = top.ok_or(code::Error::new(EIO))?;
            let list = step.header.release;
            if list.is_null() {
                return Ok((top, Some(BTreeSet::new())));
            }
            let list = step.read_block(list)?;
            if !{ list.data().prev }.is_null() {
                return Ok((top, None));
            }
            let entries = list.data().entries;
            let ids = entries.iter().map(TreePtr::id).filter(|id| *id != 0);
            Ok((top, Some(ids.collect())))
        });
        match nameless {
            Ok((top, Some(nameless))) => {
                self.top = top;
                self.has_leftovers = !nameless.is_empty();
                self.nameless = nameless;
                Ok(())
            }
            Ok((_, None)) => Err(WhyNot::TooManyRemoved),
            // Reading needs no room on the disk, so this can only be the memory.
            Err(FULL) => Err(WhyNot::NoMemory),
            Err(_) => Err(WhyNot::Damaged),
        }
    }

    /// Frees the files without a name, and lets the library write its list of free blocks
    /// afresh, so that it does not have to go through a long one the next time.
    fn tidy(&mut self) -> DiskResult {
        self.repair()?;
        match self.clean_up() {
            // They can wait until there is more memory.
            Err(error) if error.errno == ENOMEM => {}
            result => result?,
        }
        self.fs.disk.begin();
        let result = self.fs.cleanup();
        self.note(result)
    }

    /// Returns whether the disk can be written. Otherwise its files can only be read.
    #[must_use]
    pub fn can_change(&self) -> bool {
        self.fs.disk.disk_size().is_writable
    }

    /// Returns how many rows of free blocks there are.
    fn free_rows(&self) -> usize {
        let levels = self.fs.allocator().levels();
        levels.iter().map(BTreeSet::len).sum()
    }

    /// Makes sure that there is memory for a request, and for everything that the library
    /// copies with it.
    fn check_memory(&self, bytes: usize) -> Result<(), Error> {
        let rows = self.free_rows().saturating_mul(FOR_FREE_ROW);
        memory::check_for(bytes.saturating_add(rows))
    }

    /// Lets the library read something.
    ///
    /// The transaction always ends with an error, also if everything has worked. Otherwise the
    /// library would write its list of free blocks afresh at every 1,024th state.
    fn look_into<T>(
        &mut self,
        read: impl FnOnce(&mut Step<'_, D>) -> DiskResult<T>,
    ) -> Result<T, Error> {
        self.check_memory(FOR_READING)?;
        self.fs.disk.begin();
        let mut result = Err(code::Error::new(EIO));
        // Nothing has changed, so nothing has to be repaired either.
        let _ = self.fs.tx(|step| {
            result = read(step);
            Err::<(), _>(code::Error::new(EIO))
        });
        match result {
            Ok(_) if self.fs.disk.has_failed() => Err(DISK_FAILED),
            result => result.map_err(|error| self.meaning(error)),
        }
    }

    /// Begins to read these bytes of a file, and does not wait for them. So a program that reads
    /// from front to back finds them there.
    ///
    /// The library finds the blocks: it reads one byte of each record from a disk that says "I
    /// cannot" instead of waiting, and begins to read then. If a block with pointers to records is
    /// missing, only that one is on its way after this, and the record comes when somebody wants
    /// it.
    fn look_ahead(&mut self, file: TreePtr<DiskNode>, bytes: Range<u64>, record: u64) {
        if bytes.is_empty() {
            return;
        }
        self.fs.disk.look_ahead(true);
        let mut position = bytes.start;
        while position < bytes.end && self.fs.disk.is_ahead() {
            // Nobody waits for this, so nobody hears of an error.
            let _ = self.look_into(|step| {
                let node = step.read_tree(file)?;
                step.read_node_inner(&node, position, &mut [0])
            });
            position = position.saturating_add(record);
        }
        self.fs.disk.look_ahead(false);
    }

    /// Changes something in one transaction: all of it or nothing.
    fn change<T>(
        &mut self,
        change: impl FnOnce(&mut Step<'_, D>) -> DiskResult<T>,
    ) -> DiskResult<T> {
        self.repair()?;
        if self.clean_up().is_err() {
            // The files without a name can wait, but the state of the disk must be known.
            self.repair()?;
        }
        self.attempt(change)
    }

    /// Changes something and adds a name to `folder`, which has `added` names more then. A
    /// `rename` can also take names away from it.
    ///
    /// When the library splits a full block of names, one half can be too large for a block: if
    /// more than 16 names have the same checksum of 32 bits, or if all long names come to the same
    /// side. It loses the names that do not fit, and says nothing. A split makes the folder
    /// larger, so only then all names are counted, before and after. The folder also stays as
    /// large if a block disappears in the same moment, by a `rename` within it. That is not
    /// noticed.
    fn add_name<T>(
        &mut self,
        folder: TreePtr<DiskNode>,
        added: isize,
        change: impl Fn(&mut Step<'_, D>) -> DiskResult<T>,
    ) -> DiskResult<T> {
        let result = self.change(|step| {
            let before = step.read_tree(folder)?.data().size();
            let result = change(step)?;
            let after = step.read_tree(folder)?.data().size();
            // Before the first name, a folder has no block at all.
            let is_split = before > 0 && before != after;
            (!is_split)
                .then_some(result)
                .ok_or(code::Error::new(EAGAIN))
        });
        match result {
            Err(error) if error.errno == EAGAIN => {}
            result => return result,
        }
        let mut before = 0;
        self.change(|step| {
            before = entries_of(step, folder)?.len();
            let result = change(step)?;
            let after = entries_of(step, folder)?.len();
            let is_complete = before.checked_add_signed(added) == Some(after);
            is_complete
                .then_some(result)
                .ok_or(code::Error::new(ENOSPC))
        })
    }

    /// Does the same, if the state of the disk is known.
    fn attempt<T>(
        &mut self,
        change: impl FnOnce(&mut Step<'_, D>) -> DiskResult<T>,
    ) -> DiskResult<T> {
        self.check_memory(FOR_CHANGING)
            .map_err(|_| code::Error::new(ENOMEM))?;
        self.fs.disk.begin();
        let result = self.fs.tx(change);
        self.note(result)
    }

    /// Notes whether a change has left the disk in a state that nobody knows.
    fn note<T>(&mut self, result: DiskResult<T>) -> DiskResult<T> {
        if result.is_err() && self.fs.disk.is_unsure() {
            self.tried = self.fs.header.generation().checked_add(1);
        }
        result
    }

    /// Writes the state that counts here again, as the newest one on the disk.
    ///
    /// After a failure, the header of the failed change can be on the disk, although the server
    /// has said that nothing has changed. RedoxFS would go on from the old state, and use the
    /// blocks to which that header points for something else. If the power failed then before
    /// the next header, the newest one on the disk would lead to wrong blocks.
    ///
    /// The same goes for the start: what the server reads then can still wait in the cache of
    /// the disk, if the server has crashed before.
    ///
    /// Until this has worked, nothing else is written.
    fn repair(&mut self) -> DiskResult {
        let Some(tried) = self.tried else {
            return Ok(());
        };
        // If this fails, the next time writes the same bytes to the same block. So the newest
        // header that is stored for certain stays, however often that happens.
        let mut header = self.fs.header;
        header.generation = tried.into();
        let generation = header.update(None);
        let block = self.fs.block.saturating_add(generation % HEADER_RING);
        let result = self.fs.disk.write_header(block, &header);
        result.map_err(|Broken| code::Error::new(EIO))?;
        self.fs.header = header;
        self.tried = None;
        Ok(())
    }

    /// Frees the files without a name that nobody holds any more.
    fn clean_up(&mut self) -> DiskResult {
        if !self.has_leftovers {
            return Ok(());
        }
        self.repair()?;
        let held = &self.fs.node_usages;
        let unused = self.nameless.iter().copied();
        let unused: Vec<u32> = unused.filter(|id| !held.contains_key(id)).collect();
        self.attempt(|step| {
            let mut bytes = 0_u64;
            for id in &unused {
                let node = step.read_tree(TreePtr::new(*id))?;
                bytes = bytes.saturating_add(memory_for_records(&node));
            }
            check_for_records(bytes)?;
            for id in &unused {
                fill_last_record(step, TreePtr::new(*id))?;
            }
            step.release_unused_nodes()
        })?;
        for id in unused {
            self.nameless.remove(&id);
        }
        self.has_leftovers = false;
        Ok(())
    }

    /// Returns how many blocks are free, without those that are kept back.
    fn free(&self) -> u64 {
        self.fs.allocator().free().saturating_sub(self.kept)
    }

    /// Makes sure that there is room for something new.
    fn check_room(&self) -> Result<(), Error> {
        (self.free() > 0).then_some(()).ok_or(FULL)
    }

    /// Notes that these folders have a new time on the disk.
    fn note_time(&mut self, folders: &[Number], time: Moment) {
        if folders.contains(&TOP) {
            self.top.time = time;
        }
    }

    /// Returns whether a stream leads to this file.
    fn is_held(&self, id: u32) -> bool {
        self.fs.node_usages.contains_key(&id)
    }

    /// Returns what happens when this loses a name.
    ///
    /// # Errors
    /// [`FULL`] if there are too many files without a name already.
    fn leaves(&self, node: &TreeData<DiskNode>) -> Result<Leaves, Error> {
        if node.data().links() > 1 {
            Ok(Leaves::OtherName)
        } else if !self.is_held(node.id()) {
            Ok(Leaves::Nothing)
        } else if self.nameless.len() < MAX_NAMELESS {
            Ok(Leaves::Nameless)
        } else {
            Err(FULL)
        }
    }

    /// Notes what has happened when something has lost a name.
    fn note_leaving(&mut self, node: &TreeData<DiskNode>, leaves: Leaves) {
        if leaves == Leaves::Nameless {
            self.nameless.insert(node.id());
        }
    }

    /// Turns an error of the library into one of the protocol. If the disk could not be read,
    /// some functions of the library report that as something else.
    fn meaning(&self, error: code::Error) -> Error {
        match error.errno {
            _ if self.fs.disk.has_failed() => DISK_FAILED,
            ENOENT => Error::NotFound,
            EEXIST => Error::AlreadyExists,
            ENOSPC | ENOMEM => FULL,
            _ => DISK_FAILED,
        }
    }
}

/// What happens to a file or folder that loses a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leaves {
    /// It is gone.
    Nothing,
    /// The file stays without a name, because of a stream.
    Nameless,
    /// It has another name. Only another system can give a file two.
    OtherName,
}

impl Leaves {
    /// Does what must happen before the library removes the name.
    fn prepare<D: RedoxDisk>(
        self,
        step: &mut Step<'_, D>,
        node: &TreeData<DiskNode>,
    ) -> DiskResult {
        match self {
            Self::Nothing => {
                check_records(node)?;
                fill_last_record(step, node.ptr())
            }
            // Its size must stay as it is.
            Self::Nameless | Self::OtherName => Ok(()),
        }
    }
}

/// Reads the 256 blocks from `start` on, and passes each one to `each` as a header, until that
/// returns something. Most of them can be anything.
fn go_through_headers<B: Blocks, T>(
    disk: &mut CachedDisk<B>,
    start: u64,
    mut each: impl FnMut(u64, &Header) -> Option<T>,
) -> Result<Option<T>, WhyNot> {
    let end = start.saturating_add(HEADER_RING);
    let end = end.min(disk.disk_size().blocks);
    let mut bytes = vec![0; HEADERS_AT_ONCE.saturating_mul(BLOCK)];
    let mut block = start;
    while block < end {
        let left = usize::try_from(end.saturating_sub(block)).unwrap_or(HEADERS_AT_ONCE);
        let part = left.min(HEADERS_AT_ONCE).saturating_mul(BLOCK);
        let part = bytes.get_mut(..part).unwrap_or_default();
        disk.copy(block, part).map_err(|Broken| WhyNot::Broken)?;
        for copy in part.as_chunks::<BLOCK>().0 {
            let mut header = Header::default();
            header.copy_from_slice(copy);
            if let Some(found) = each(block, &header) {
                return Ok(Some(found));
            }
            block = block.saturating_add(1);
        }
    }
    Ok(None)
}

/// Looks for a header at the start of the disk. Returns its block, and the first block of its
/// file system.
fn find_header<B: Blocks>(disk: &mut CachedDisk<B>) -> Result<(u64, u64), WhyNot> {
    let mut why = WhyNot::Empty;
    let found = go_through_headers(disk, 0, |block, header| {
        // The generation of a header says in which of the 256 blocks it lies.
        let start = block.checked_sub(header.generation() % HEADER_RING);
        if let Some(start) = start.filter(|_| header.valid()) {
            return Some((block, start));
        }
        let version = { header.version }.to_ne();
        if header.signature == *SIGNATURE && version != VERSION {
            why = WhyNot::OtherVersion(version);
        } else if why == WhyNot::Empty && header.iter().any(|byte| *byte != 0) {
            why = WhyNot::Unknown;
        }
        None
    })?;
    found.ok_or(why)
}

/// Checks all headers of the file system that starts at a block. Returns the newest one.
fn check_ring<B: Blocks>(disk: &mut CachedDisk<B>, start: u64) -> Result<Header, WhyNot> {
    let blocks = disk.disk_size().blocks;
    if start
        .checked_add(HEADER_RING)
        .is_none_or(|end| end > blocks)
    {
        return Err(WhyNot::TooLarge);
    }
    let mut newest: Option<Header> = None;
    let mixed = go_through_headers(disk, start, |_, header| {
        if !header.valid() {
            return None;
        }
        match &newest {
            Some(newest) if newest.uuid() != header.uuid() => return Some(()),
            Some(newest) if newest.generation() >= header.generation() => {}
            _ => newest = Some(*header),
        }
        None
    })?;
    if mixed.is_some() {
        return Err(WhyNot::Mixed);
    }
    let newest = newest.ok_or(WhyNot::Damaged)?;
    if newest.encrypted() {
        return Err(WhyNot::Encrypted);
    }
    if newest.generation() > HIGHEST_GENERATION {
        return Err(WhyNot::Damaged);
    }
    let end = start.checked_add(newest.size() / BLOCK_SIZE);
    if end.is_none_or(|end| end > blocks) {
        return Err(WhyNot::TooLarge);
    }
    Ok(newest)
}

/// Checks that the free blocks of the file system lie in it, behind the headers, and that none
/// is in the list twice. Otherwise the library would overwrite something.
fn check_free<D: RedoxDisk>(fs: &FileSystem<D>) -> Result<(), WhyNot> {
    let mut rows = Vec::new();
    for (level, starts) in fs.allocator().levels().iter().enumerate() {
        let size = u32::try_from(level).ok();
        let size = size.and_then(|level| 1_u64.checked_shl(level));
        let size = size.ok_or(WhyNot::Damaged)?;
        rows.try_reserve(starts.len())
            .map_err(|_| WhyNot::NoMemory)?;
        rows.extend(starts.iter().map(|start| (*start, size)));
    }
    rows.sort_unstable();
    let mut last_end = FIRST_BLOCK;
    for (start, size) in rows {
        if start < last_end {
            return Err(WhyNot::Damaged);
        }
        last_end = start.checked_add(size).ok_or(WhyNot::Damaged)?;
    }
    let blocks = fs.header.size() / BLOCK_SIZE;
    (last_end <= blocks).then_some(()).ok_or(WhyNot::Damaged)
}

/// Returns the number of a file or folder as the library has it. Each one comes from the library.
///
/// # Errors
/// [`Error::NotFound`] if it is too large for that.
fn id_of(number: Number) -> Result<u32, Error> {
    u32::try_from(number.get()).map_err(|_| Error::NotFound)
}

/// Returns what the library needs to find a file or folder.
fn pointer(number: Number) -> Result<TreePtr<DiskNode>, Error> {
    id_of(number).map(TreePtr::new)
}

/// Returns what programs learn about a file, folder or link. `None` for anything else, such as a
/// socket.
fn node_of(node: &TreeData<DiskNode>) -> Option<Node> {
    let number = Number::new(u64::from(node.id()))?;
    let (thing, size) = if node.data().is_file() {
        (Thing::File, node.data().size())
    } else if node.data().is_dir() {
        (Thing::Folder, 0)
    } else if node.data().is_symlink() {
        (Thing::Link, node.data().size())
    } else {
        return None;
    };
    let (seconds, nanoseconds) = node.data().mtime();
    Some(Node {
        number,
        thing,
        size,
        // Another system can have stored a time that programs could not know.
        time: Moment::new(seconds, nanoseconds).unwrap_or_default(),
    })
}

/// Returns how many bytes a record of a file has: 128 KiB, unless the disk says otherwise. One of a
/// link has 4,096.
fn record_size(node: &TreeData<DiskNode>) -> u64 {
    node.data().record_level().bytes()
}

/// Makes a file so long that its last record is full. What follows must remove or empty it.
///
/// `truncate_node` of the library frees the records up to `size / 128 KiB`, rounded down. So the
/// last one would stay in use for ever, unless it is full.
fn fill_last_record<D: RedoxDisk>(step: &mut Step<'_, D>, file: TreePtr<DiskNode>) -> DiskResult {
    let mut node = step.read_tree(file)?;
    if lengthen(&mut node)? {
        step.sync_tree(node)?;
    }
    Ok(())
}

/// Does the same with a file in memory. Returns whether that has changed it.
fn lengthen(node: &mut TreeData<DiskNode>) -> DiskResult<bool> {
    // What is short lies in the block with its size, and a folder has whole records.
    if node.data().is_dir() || node.data().has_inline_data() {
        return Ok(false);
    }
    let size = node.data().size();
    let full = size.checked_next_multiple_of(record_size(node));
    let full = full.ok_or(code::Error::new(EIO))?;
    node.data_mut().set_size(full);
    Ok(full != size)
}

/// Returns how much memory the library needs to free all records of a file.
fn memory_for_records(node: &TreeData<DiskNode>) -> u64 {
    let records = node.data().size() / record_size(node);
    records.min(node.data().blocks()).saturating_mul(FOR_RECORD)
}

/// Makes sure that there is memory to free all records of a file.
fn check_records(node: &TreeData<DiskNode>) -> DiskResult {
    check_for_records(memory_for_records(node))
}

/// Makes sure that there is so much memory, and what every change needs.
fn check_for_records(bytes: u64) -> DiskResult {
    let bytes = usize::try_from(bytes).unwrap_or(usize::MAX);
    memory::check_for(bytes.saturating_add(FOR_CHANGING)).map_err(|_| code::Error::new(ENOMEM))
}

/// Sets the time of anything, also backwards. The library sets that of a folder only when it makes
/// one.
fn touch<D: RedoxDisk>(
    step: &mut Step<'_, D>,
    node: TreePtr<DiskNode>,
    time: Moment,
) -> DiskResult {
    let mut node = step.read_tree(node)?;
    set_time(&mut node, time);
    step.sync_tree(node)
}

/// Sets the time of something in memory.
fn set_time(node: &mut TreeData<DiskNode>, time: Moment) {
    node.data_mut()
        .set_mtime(time.seconds(), time.nanoseconds());
}

/// Finds something in a folder, of any kind.
fn find<D: RedoxDisk>(
    step: &mut Step<'_, D>,
    folder: TreePtr<DiskNode>,
    name: &str,
) -> DiskResult<Option<TreeData<DiskNode>>> {
    match step.find_node(folder, name) {
        Ok(node) => Ok(Some(node)),
        Err(error) if error.errno == ENOENT => Ok(None),
        Err(error) => Err(error),
    }
}

/// Returns everything in a folder, also what programs do not see.
fn entries_of<D: RedoxDisk>(
    step: &mut Step<'_, D>,
    folder: TreePtr<DiskNode>,
) -> DiskResult<Vec<DirEntry>> {
    let size = step.read_tree(folder)?.data().size();
    // The library puts all entries into this `Vec`, and could not report that there is no memory
    // for more. So the `Vec` is large enough from the start.
    let most = (size / BLOCK_SIZE).saturating_mul(MAX_ENTRIES);
    let most = usize::try_from(most).unwrap_or(usize::MAX);
    let mut entries = Vec::new();
    let has_room = entries.try_reserve_exact(most).is_ok();
    if !has_room {
        return Err(code::Error::new(ENOMEM));
    }
    step.child_nodes(folder, &mut entries)?;
    Ok(entries)
}

/// Makes sure that a name leads to this number. The library can lose a new name without an error,
/// as [`DiskFiles::add_name`] says.
fn check_entry<D: RedoxDisk>(
    step: &mut Step<'_, D>,
    folder: TreePtr<DiskNode>,
    name: &str,
    id: u32,
) -> DiskResult {
    let is_there = find(step, folder, name)?.is_some_and(|node| node.id() == id);
    is_there.then_some(()).ok_or(code::Error::new(ENOSPC))
}

/// Writes a part of a file, with zeros between its end and `position`. Without `bytes`, the file only
/// gets so long.
fn write_part<D: RedoxDisk>(
    step: &mut Step<'_, D>,
    file: TreePtr<DiskNode>,
    position: u64,
    bytes: &[u8],
    time: Moment,
    room: u64,
) -> DiskResult {
    let mut node = step.read_tree(file)?;
    let size = node.data().size();
    let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let end = position.saturating_add(length);
    if end > size {
        free_behind_the_end(step, &mut node, end)?;
    }
    let blocks = node.data().blocks();
    // Old bytes can lie between the end of the file and the end of the record there, also in an
    // empty file. All records
    // behind that are missing, and are read as zeros. `truncate_node_inner` could do this too,
    // but leaves the bytes of an emptied file that lie in the node itself.
    let after = size.saturating_add(1);
    let last_record = after.checked_next_multiple_of(record_size(&node));
    let zeros_end = last_record.map_or(position, |end| end.min(position));
    let mut place = size;
    while place < zeros_end {
        let gap = usize::try_from(zeros_end.saturating_sub(place)).unwrap_or(ZEROS.len());
        let zeros = ZEROS.get(..gap.min(ZEROS.len())).unwrap_or_default();
        step.write_node_inner(&mut node, &mut place, zeros)?;
    }
    let mut place = position;
    step.write_node_inner(&mut node, &mut place, bytes)?;
    if node.data().blocks().saturating_sub(blocks) > room {
        return Err(code::Error::new(ENOSPC));
    }
    set_time(&mut node, time);
    step.sync_tree(node)
}

/// Frees records between the end of a file and `end`. There are none, unless somebody else has
/// shortened the file with the library: see [`fill_last_record`]. They would appear in the file
/// again.
fn free_behind_the_end<D: RedoxDisk>(
    step: &mut Step<'_, D>,
    node: &mut TreeData<DiskNode>,
    end: u64,
) -> DiskResult {
    let too_long = || code::Error::new(ENOSPC);
    let size = node.data().size();
    let used = size.checked_next_multiple_of(record_size(node));
    let used = used.ok_or_else(too_long)?;
    let needed = end.checked_next_multiple_of(record_size(node));
    let needed = needed.ok_or_else(too_long)?;
    if needed > used && !node.data().has_inline_data() {
        node.data_mut().set_size(needed);
        step.truncate_node_inner(node, used)?;
        node.data_mut().set_size(size);
    }
    Ok(())
}

impl<D: RedoxDisk> Store for DiskFiles<D> {
    fn top(&mut self) -> Result<Node, Error> {
        Ok(self.top)
    }

    fn look(&mut self, number: Number) -> Result<Node, Error> {
        let pointer = pointer(number)?;
        let node = self.look_into(|step| step.read_tree(pointer))?;
        node_of(&node).ok_or(Error::NotFound)
    }

    fn find(&mut self, folder: Number, name: &str) -> Result<Option<Node>, Error> {
        let folder = pointer(folder)?;
        let node = self.look_into(|step| find(step, folder, name))?;
        Ok(node.as_ref().and_then(node_of))
    }

    /// Something that appears in no list also counts, such as a socket.
    fn is_empty(&mut self, folder: Number) -> Result<bool, Error> {
        let folder = pointer(folder)?;
        let node = self.look_into(|step| step.read_tree(folder))?;
        Ok(node.data().size() == 0)
    }

    fn list(
        &mut self,
        folder: Number,
        after: &str,
        mut each: impl FnMut(&str, Node) -> bool,
    ) -> Result<(), Error> {
        let folder = pointer(folder)?;
        self.look_into(|step| {
            let mut entries = entries_of(step, folder)?;
            entries.retain(|entry| {
                let name = entry.name().and_then(|name| check_name(name.as_bytes()));
                name.is_some_and(|name| name > after)
            });
            // No two are equal.
            entries.sort_unstable_by(|a, b| a.name().cmp(&b.name()));
            for entry in &entries {
                let node = step.read_tree(entry.node_ptr())?;
                if let Some((name, node)) = entry.name().zip(node_of(&node))
                    && !each(name, node)
                {
                    break;
                }
            }
            Ok(())
        })
    }

    fn make(
        &mut self,
        folder: Number,
        name: &str,
        new: New<'_>,
        time: Moment,
    ) -> Result<Node, Error> {
        let above = folder;
        let folder = pointer(folder)?;
        self.check_room()?;
        let mode = match new {
            New::File => DiskNode::MODE_FILE | 0o644,
            New::Folder => DiskNode::MODE_DIR | 0o755,
            New::Link(_) => DiskNode::MODE_SYMLINK | 0o777,
        };
        let node = self.add_name(folder, 1, |step| {
            let (seconds, nanoseconds) = (time.seconds(), time.nanoseconds());
            let node = step.create_node(folder, name, mode, seconds, nanoseconds)?;
            let node = node.ptr();
            check_entry(step, folder, name, node.id())?;
            if let New::Link(target) = new {
                let mut link = step.read_tree(node)?;
                step.write_node_inner(&mut link, &mut 0, target.as_bytes())?;
                step.sync_tree(link)?;
            }
            touch(step, folder, time)?;
            step.read_tree(node)
        });
        let node = node.map_err(|error| self.meaning(error))?;
        self.note_time(&[above], time);
        node_of(&node).ok_or(DISK_FAILED)
    }

    fn remove(&mut self, folder: Number, name: &str, time: Moment) -> Result<(), Error> {
        let above = folder;
        let folder = pointer(folder)?;
        let found = self.look_into(|step| find(step, folder, name))?;
        let node = found.ok_or(Error::NotFound)?;
        let leaves = self.leaves(&node)?;
        let result = self.change(|step| {
            leaves.prepare(step, &node)?;
            step.remove_node(folder, name, node.data().mode())?;
            touch(step, folder, time)
        });
        result.map_err(|error| self.meaning(error))?;
        self.note_leaving(&node, leaves);
        self.note_time(&[above], time);
        Ok(())
    }

    fn rename(
        &mut self,
        (from, old): (Number, &str),
        (to, new): (Number, &str),
        time: Moment,
    ) -> Result<(), Error> {
        let folders = [from, to];
        let (from, to) = (pointer(from)?, pointer(to)?);
        let (moved, replaced) = self.look_into(|step| {
            let moved = step.find_node(from, old)?;
            Ok((moved, find(step, to, new)?))
        })?;
        let replaced = match replaced {
            // Two names of one file, from another system.
            Some(node) if node.id() == moved.id() => return Ok(()),
            // Programs do not see it, so nobody can have wanted to replace it.
            Some(node) if node_of(&node).is_none() => return Err(Error::AlreadyExists),
            Some(node) => Some((self.leaves(&node)?, node)),
            None => None,
        };
        // `to` gets a name. It loses one if something is replaced, and one if it is also `from`.
        let mut added = 1_isize;
        for is_lost in [replaced.is_some(), from.id() == to.id()] {
            added = added.saturating_sub(isize::from(is_lost));
        }
        let result = self.add_name(to, added, |step| {
            if let Some((leaves, node)) = &replaced {
                leaves.prepare(step, node)?;
            }
            step.rename_node(from, old, to, new)?;
            check_entry(step, to, new, moved.id())?;
            touch(step, from, time)?;
            touch(step, to, time)
        });
        result.map_err(|error| self.meaning(error))?;
        if let Some((leaves, node)) = &replaced {
            self.note_leaving(node, *leaves);
        }
        self.note_time(&folders, time);
        Ok(())
    }

    fn read(&mut self, file: Number, position: u64, bytes: &mut [u8]) -> Result<usize, Error> {
        let file = pointer(file)?;
        let (count, record, size) = self.look_into(|step| {
            let node = step.read_tree(file)?;
            let count = step.read_node_inner(&node, position, bytes)?;
            Ok((count, record_size(&node), node.data().size()))
        })?;
        let end = u64::try_from(count).map_or(position, |count| position.saturating_add(count));
        let next = self.readers.note(file.id(), position..end, record);
        self.look_ahead(file, next.start..next.end.min(size), record);
        Ok(count)
    }

    fn write(
        &mut self,
        file: Number,
        position: u64,
        bytes: &[u8],
        time: Moment,
    ) -> Result<usize, Error> {
        let file = pointer(file)?;
        self.check_room()?;
        let room = self.free();
        let mut count = bytes.len();
        loop {
            let part = bytes.get(..count).unwrap_or_default();
            let result = self.change(|step| write_part(step, file, position, part, time, room));
            match result {
                Ok(()) => return Ok(count),
                // The free blocks can be too few, or lie apart. A smaller part can still fit.
                Err(error) if error.errno == ENOSPC && count > 1 => count /= 2,
                Err(error) => return Err(self.meaning(error)),
            }
        }
    }

    fn clear(&mut self, file: Number, time: Moment) -> Result<Node, Error> {
        let file = pointer(file)?;
        let node = self.change(|step| {
            let mut node = step.read_tree(file)?;
            check_records(&node)?;
            lengthen(&mut node)?;
            step.truncate_node_inner(&mut node, 0)?;
            set_time(&mut node, time);
            let changed = node_of(&node);
            step.sync_tree(node)?;
            Ok(changed)
        });
        let node = node.map_err(|error| self.meaning(error))?;
        node.ok_or(DISK_FAILED)
    }

    fn set_size(&mut self, file: Number, size: u64, time: Moment) -> Result<(), Error> {
        let before = self.look(file)?.size;
        let file = pointer(file)?;
        let result = if size > before {
            self.check_room()?;
            let room = self.free();
            self.change(|step| write_part(step, file, size, &[], time, room))
        } else {
            // This works also without free blocks, like emptying a file.
            self.change(|step| {
                let mut node = step.read_tree(file)?;
                check_records(&node)?;
                if size < before {
                    lengthen(&mut node)?;
                    step.truncate_node_inner(&mut node, size)?;
                }
                set_time(&mut node, time);
                step.sync_tree(node)
            })
        };
        result.map_err(|error| self.meaning(error))
    }

    fn set_time(&mut self, number: Number, time: Moment) -> Result<(), Error> {
        let node = pointer(number)?;
        let result = self.change(|step| touch(step, node, time));
        result.map_err(|error| self.meaning(error))?;
        self.note_time(&[number], time);
        Ok(())
    }

    /// Only notes it in memory, so it cannot fail. If the computer stops, nobody holds the file
    /// any more.
    fn hold(&mut self, file: Number) -> Result<(), Error> {
        let count = self.fs.node_usages.entry(id_of(file)?).or_insert(0);
        *count = count.saturating_add(1);
        Ok(())
    }

    fn release(&mut self, file: Number) -> Result<(), Error> {
        let id = id_of(file)?;
        let count = self.fs.node_usages.get_mut(&id).ok_or(Error::NotFound)?;
        *count = count.saturating_sub(1);
        if *count > 0 {
            return Ok(());
        }
        // `on_close_node` of the library does this too, but only within a transaction.
        self.fs.node_usages.remove(&id);
        if self.nameless.contains(&id) {
            self.has_leftovers = true;
            // If the disk cannot do it now, the next change tries again. The stream has ended all
            // the same, so this is no failure.
            let _ = self.clean_up();
        }
        Ok(())
    }

    fn space(&mut self) -> Result<Space, Error> {
        let blocks = self.fs.header.size() / BLOCK_SIZE;
        let pages = blocks.saturating_sub(self.kept);
        Ok(Space {
            pages,
            free: self.free().min(pages),
        })
    }

    fn is_writable(&self) -> bool {
        self.can_change()
    }
}
