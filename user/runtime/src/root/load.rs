//! Starting a program from its file.

use kcore::boot::BootError;
use kcore::elf::{Program, Segment};
use protocol::memory::{Access, Address, Limit, MAP_END, MAP_START, PAGE_SIZE, PROGRAM_PAGES};
use protocol::programs::{Permission, Priority, StartAddress};
use protocol::start_page::{self, Descriptor, Streams, UnixStart, write_unix};
use protocol::{Error, Failure, Name, ProgramNumber};

use super::memory::in_64_bits;
use super::{Root, RootCalls};

/// The most entries that the segment table of a file may have. The linker makes three for
/// our programs, and about a dozen for others.
///
/// The time for checking a file grows with the square of this number. Without a limit, a file
/// of 4 MB could make its reader compare over two billion pairs.
pub const MAX_ENTRIES: u16 = 64;

/// Where the header of a file holds the number of entries, in 2 bytes.
const ENTRIES_AT: usize = 56;

/// Byte 7 of the header of a Unix program. In all others, it is 0.
const UNIX_MARK: u8 = 72;

/// Returns whether this is the file of a Unix program, as `docs/spec/unix.md` describes them. Everybody can
/// write the mark into a file, so it only says how the program wants to be started.
#[must_use]
pub fn is_unix(file: &[u8]) -> bool {
    file.get(7) == Some(&UNIX_MARK)
}

/// The size of a Page in bytes.
const PAGE: usize = 4096;

/// How a new program is made.
#[derive(Clone, Copy, Debug)]
pub struct Settings<'a> {
    /// How many Pages it may have: 80 for itself, those of its file, and what it maps later.
    pub limit: Limit,
    /// Its priority. A server needs a higher one than its clients.
    pub priority: Priority,
    /// Whether it can use AVX-512.
    pub avx512: bool,
    /// The services that it may connect to or offer. To print, it needs `log`.
    pub services: &'a [(Name, Permission)],
}

/// A new program with the contents of its file, which waits for [`Root::begin`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use = "the program exists until somebody stops it"]
pub struct Loaded {
    /// Its number.
    pub program: ProgramNumber,
    /// Where its first instruction is.
    pub start: StartAddress,
    /// The first address behind the contents of its file, where its creator can put more.
    pub end: Address,
}

/// Why a file has not become a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartError {
    /// The file is not a complete ELF file for this computer, or breaks a rule for programs.
    Damaged(BootError),
    /// Its segment table has more than [`MAX_ENTRIES`] entries.
    TooManyEntries,
    /// It wants memory where a program cannot have any.
    OutsideMemory,
    /// The root program has refused a request.
    Failed(Failure),
}

impl From<Failure> for StartError {
    fn from(failure: Failure) -> Self {
        Self::Failed(failure)
    }
}

/// A file that has passed all checks.
struct Checked<'a> {
    /// Its segments.
    program: Program<'a>,
    /// Where its first instruction is.
    start: StartAddress,
    /// The first Page behind all segments.
    end: Address,
}

impl<'a> Checked<'a> {
    /// Checks a file, and that it fits into `limit` if there is one.
    ///
    /// # Errors
    /// Says what is wrong with it.
    fn new(file: &'a [u8], limit: Option<Limit>) -> Result<Self, StartError> {
        let entries = file.get(ENTRIES_AT..).and_then(|rest| rest.first_chunk());
        // A file without this number is too short, which the next check reports.
        if entries.is_some_and(|entries| u16::from_le_bytes(*entries) > MAX_ENTRIES) {
            return Err(StartError::TooManyEntries);
        }
        let program = Program::new(file).map_err(StartError::Damaged)?;
        let mut needed = PROGRAM_PAGES;
        let mut last = MAP_START;
        for segment in segments(program) {
            let end = segment.address.checked_add(segment.size);
            if Address::new(segment.address).is_none() || end.is_none_or(|end| end > MAP_END) {
                return Err(StartError::OutsideMemory);
            }
            last = last.max(end.unwrap_or(MAP_END));
            // Segments never share a Page, so all of them together fit into 64 bits.
            needed = needed.saturating_add(segment.size.div_ceil(PAGE_SIZE));
        }
        // The root program would say so too, but only after it has copied that much.
        if limit.is_some_and(|limit| needed > limit.get()) {
            return Err(StartError::Failed(Error::LimitReached.into()));
        }
        let start = StartAddress::new(program.entry()).ok_or(StartError::OutsideMemory)?;
        let end = Address::new(last.next_multiple_of(PAGE_SIZE));
        let end = end.ok_or(StartError::OutsideMemory)?;
        Ok(Self {
            program,
            start,
            end,
        })
    }
}

/// Returns all segments of a program.
fn segments(program: Program<'_>) -> impl Iterator<Item = Segment<'_>> {
    (0..).map_while(move |index| program.segment(index))
}

/// One Page in the memory of this program, from which the root program can copy.
#[repr(align(4096))]
struct Page([u8; PAGE]);

impl<C: RootCalls> Root<C> {
    /// Makes a program from an ELF file and lets it run. Its register `rdi` holds `argument`.
    ///
    /// A file that is damaged or cut short never becomes a program. If the root program
    /// refuses something halfway, the unfinished program is ended, and its result fetched. So
    /// after an error, nothing is left of it.
    ///
    /// # Errors
    /// - [`StartError::Damaged`], [`StartError::TooManyEntries`] and
    ///   [`StartError::OutsideMemory`] if the file cannot be a program.
    /// - [`StartError::Failed`] with [`Error::LimitReached`] also if the limit is too small for
    ///   the file.
    /// - [`StartError::Failed`] with the errors of [`create`](Self::create),
    ///   [`fill`](Self::fill) and [`allow`](Self::allow).
    ///
    /// # Examples
    /// ```no_run
    /// use protocol::memory::Limit;
    /// use protocol::programs::{Ending, Permission, Priority};
    /// use protocol::Name;
    /// use runtime::root::{Root, Settings};
    ///
    /// # let file: &[u8] = &[];
    /// let root = Root::new();
    /// let settings = Settings {
    ///     limit: Limit::new(1000).unwrap(),
    ///     priority: Priority::new(10).unwrap(),
    ///     avx512: false,
    ///     services: &[(Name::new("log").unwrap(), Permission::Connect)],
    /// };
    /// let program = root.start(file, &settings, 0).unwrap();
    /// assert_eq!(root.wait(program)?, Ending::Exited { code: 0 });
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn start(
        &self,
        file: &[u8],
        settings: &Settings<'_>,
        argument: u64,
    ) -> Result<ProgramNumber, StartError> {
        let Loaded { program, start, .. } = self.load(file, settings)?;
        self.begin(program, start, argument)
            .inspect_err(|_| self.give_up(program))?;
        Ok(program)
    }

    /// Does the same, but does not let the program run yet. So its number is known before it
    /// starts, for example to pass it on in the argument of [`begin`](Self::begin). A program
    /// has no other way to learn its own number.
    ///
    /// # Errors
    /// As for [`start`](Self::start).
    ///
    /// # Examples
    /// ```no_run
    /// # use runtime::root::{Root, Settings, StartError};
    /// # fn example(file: &[u8], settings: &Settings<'_>) -> Result<(), StartError> {
    /// let root = Root::new();
    /// let loaded = root.load(file, settings)?;
    /// root.begin(loaded.program, loaded.start, loaded.program.get())?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn load(&self, file: &[u8], settings: &Settings<'_>) -> Result<Loaded, StartError> {
        let Checked {
            program: file,
            start,
            end,
        } = Checked::new(file, Some(settings.limit))?;
        let program = self.create(settings.limit, settings.priority, settings.avx512)?;
        self.finish(program, file, settings.services)
            .inspect_err(|_| self.give_up(program))?;
        Ok(Loaded {
            program,
            start,
            end,
        })
    }

    /// Makes a program from an ELF file in the [pot](Self::create_here) of this one, for `exec` and
    /// `posix_spawn`. It may use no service yet.
    ///
    /// # Errors
    /// As for [`start`](Self::start), but with the errors of [`create_here`](Self::create_here).
    ///
    /// # Examples
    /// ```no_run
    /// # use protocol::programs::Priority;
    /// # use runtime::root::{Root, StartError};
    /// # fn example(file: &[u8]) -> Result<(), StartError> {
    /// let root = Root::new();
    /// let loaded = root.load_here(file, Priority::new(5).unwrap())?;
    /// root.begin(loaded.program, loaded.start, 0)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn load_here(&self, file: &[u8], priority: Priority) -> Result<Loaded, StartError> {
        let Checked {
            program: file,
            start,
            end,
        } = Checked::new(file, None)?;
        let program = self.create_here(priority, false)?;
        self.finish(program, file, &[])
            .inspect_err(|_| self.give_up(program))?;
        Ok(Loaded {
            program,
            start,
            end,
        })
    }

    /// Gives a new program its [start page](protocol::start_page), directly behind the contents
    /// of its file. Returns the argument for [`begin`](Self::begin).
    ///
    /// The program must also be admitted to the streams, at their servers. After an error,
    /// [`stop`](Self::stop) it.
    ///
    /// # Errors
    /// - [`Error::LimitReached`] if the words have more than about 256 KiB together, or if the
    ///   limit of the new program is too small.
    /// - The others of [`fill`](Self::fill).
    ///
    /// # Examples
    /// ```no_run
    /// # use protocol::start_page::Streams;
    /// # use runtime::root::{Root, Settings, StartError};
    /// # fn example(file: &[u8], settings: &Settings<'_>) -> Result<(), StartError> {
    /// let root = Root::new();
    /// let loaded = root.load(file, settings)?;
    /// let argument = root.give_words(&loaded, &Streams::default(), ["ls", "-l"])?;
    /// root.begin(loaded.program, loaded.start, argument)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn give_words<'a>(
        &self,
        loaded: &Loaded,
        streams: &Streams,
        words: impl IntoIterator<Item = &'a str> + Clone,
    ) -> Result<u64, Failure> {
        let mut filler = self.filler(loaded);
        let size = start_page::write(streams, words, |bytes| filler.add(bytes));
        filler.finish(size)?;
        Ok(loaded.end.get())
    }

    /// Does the same for a Unix program, whose start page also has an environment and descriptors.
    ///
    /// # Errors
    /// Those of [`give_words`](Self::give_words).
    pub fn give_unix_start<'a>(
        &self,
        loaded: &Loaded,
        start: &UnixStart,
        words: impl IntoIterator<Item = &'a [u8]> + Clone,
        environment: impl IntoIterator<Item = &'a [u8]> + Clone,
        descriptors: impl IntoIterator<Item = Descriptor<'a>> + Clone,
    ) -> Result<u64, Failure> {
        let mut filler = self.filler(loaded);
        let size = write_unix(start, words, environment, descriptors, |bytes| {
            filler.add(bytes);
        });
        filler.finish(size)?;
        Ok(loaded.end.get())
    }

    /// Returns what copies bytes behind the contents of a new program.
    const fn filler(&self, loaded: &Loaded) -> Filler<'_, C> {
        Filler {
            root: self,
            program: loaded.program,
            address: loaded.end.get(),
            page: Page([0; PAGE]),
            length: 0,
            result: Ok(()),
        }
    }

    /// Gives a new program its memory and its permissions.
    fn finish(
        &self,
        program: ProgramNumber,
        file: Program<'_>,
        services: &[(Name, Permission)],
    ) -> Result<(), Failure> {
        for segment in segments(file) {
            self.fill_segment(program, &segment)?;
        }
        for (name, permission) in services {
            self.allow(program, *permission, *name)?;
        }
        Ok(())
    }

    /// Copies a segment into a new program.
    fn fill_segment(&self, program: ProgramNumber, segment: &Segment<'_>) -> Result<(), Failure> {
        let access = match (segment.writable, segment.executable) {
            (true, _) => Access::ReadWrite,
            (_, true) => Access::ReadExecute,
            _ => Access::Read,
        };
        // It lies in the part for `map`, as `Checked::new` has made sure.
        let address = |page: u64| {
            Address::new(segment.address.saturating_add(page * PAGE_SIZE))
                .ok_or(Failure::Error(Error::NotAllowed))
        };
        // The root program copies whole Pages, from addresses that are multiples of 4,096. In
        // an archive, most Pages of a file lie like this already.
        let (whole, rest) = if segment.bytes.as_ptr().addr().is_multiple_of(PAGE) {
            let (whole, rest) = segment.bytes.as_chunks::<PAGE>();
            (whole.as_flattened(), rest)
        } else {
            (&[][..], segment.bytes)
        };
        if !whole.is_empty() {
            self.fill(program, address(0)?, whole, access)?;
        }
        // All others go through a Page of our own: what lies behind the segment in the file is
        // not for the new program, and has to be zeros there.
        let mut rest = rest.chunks(PAGE);
        let first = in_64_bits(whole.len()) / PAGE_SIZE;
        let mut page = Page([0; PAGE]);
        for number in first..segment.size.div_ceil(PAGE_SIZE) {
            let bytes = rest.next().unwrap_or_default();
            let (start, end) = page.0.split_at_mut(bytes.len());
            start.copy_from_slice(bytes);
            end.fill(0);
            self.fill(program, address(number)?, &page.0, access)?;
        }
        Ok(())
    }

    /// Ends a program that has not started, and fetches its result, so that nothing is left.
    fn give_up(&self, program: ProgramNumber) {
        // Both fail only if the root program has forgotten the program already.
        let _ = self.stop(program);
        let _ = self.wait(program);
    }
}

/// Copies bytes into a new program, one Page after the other, which it can only read.
struct Filler<'a, C> {
    /// Copies the Pages.
    root: &'a Root<C>,
    /// The new program.
    program: ProgramNumber,
    /// Where the next Page goes.
    address: u64,
    /// The next Page.
    page: Page,
    /// How many of its bytes are filled. The others are zeros.
    length: usize,
    /// The first error.
    result: Result<(), Failure>,
}

impl<C: RootCalls> Filler<'_, C> {
    /// Adds bytes.
    fn add(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let count = bytes.len().min(PAGE.saturating_sub(self.length));
            let (part, rest) = bytes.split_at_checked(count).unwrap_or_default();
            let end = self.length.saturating_add(count);
            if let Some(place) = self.page.0.get_mut(self.length..end) {
                place.copy_from_slice(part);
            }
            self.length = end;
            bytes = rest;
            if self.length == PAGE {
                self.flush();
            }
        }
    }

    /// Copies the last Page. `size` is how many bytes there were, or `None` if they were too many.
    fn finish(mut self, size: Option<usize>) -> Result<(), Failure> {
        size.ok_or(Error::LimitReached)?;
        self.flush();
        self.result
    }

    /// Copies the Page, if it has anything.
    fn flush(&mut self) {
        if self.length == 0 || self.result.is_err() {
            return;
        }
        self.result = match Address::new(self.address) {
            Some(address) => self
                .root
                .fill(self.program, address, &self.page.0, Access::Read),
            None => Err(Error::LimitReached.into()),
        };
        self.address = self.address.saturating_add(PAGE_SIZE);
        self.page.0.fill(0);
        self.length = 0;
    }
}
