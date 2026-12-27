//! Version 2 of the start page, for Unix programs.

use super::{
    HEADER_SIZE, Header, LENGTH_SIZE, MAGIC, MAX_SIZE, Nowhere, STREAM_SIZE, Stream, Streams,
    number_at, read_entry,
};
use crate::badge::ProgramNumber;
use crate::name::Name;
use crate::programs::SignalSet;

/// The version of the format for Unix programs.
pub const UNIX_VERSION: u32 = 2;

/// How many bytes there are before the first word in version 2.
pub const UNIX_HEADER_SIZE: usize = 216;

/// Where the sum of the streams is that lead nowhere.
pub(super) const NOWHERE_AT: usize = 208;

/// How many bytes a descriptor has, without the path of a folder.
const DESCRIPTOR_SIZE: usize = 56;

/// How many billionths a second has.
const BILLION: u64 = 1_000_000_000;

/// When the alarm of a program is due.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Alarm {
    /// Whole seconds since 1970.
    pub seconds: u64,
    /// Billionths of a second, fewer than 1,000,000,000.
    pub nanoseconds: u64,
}

/// What a descriptor is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object<'a> {
    /// A stream at a server.
    Stream(Stream),
    /// The folder with this path.
    Folder(&'a [u8]),
    /// `/dev/null`.
    Null,
    /// `/dev/zero`.
    Zero,
    /// `/dev/random`.
    Random,
}

impl<'a> Object<'a> {
    /// Returns the number in the page.
    const fn number(self) -> u32 {
        match self {
            Self::Stream(_) => 1,
            Self::Folder(_) => 2,
            Self::Null => 3,
            Self::Zero => 4,
            Self::Random => 5,
        }
    }

    /// Returns the path of a folder. It is empty for everything else.
    const fn path(self) -> &'a [u8] {
        match self {
            Self::Folder(path) => path,
            Self::Stream(_) | Self::Null | Self::Zero | Self::Random => &[],
        }
    }
}

/// What a program may do with a descriptor, and how.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Use(u32);

impl Use {
    /// Nothing.
    pub const NONE: Self = Self(0);
    /// Reading.
    pub const READ: Self = Self(1);
    /// Writing.
    pub const WRITE: Self = Self(2);
    /// Every write goes to the end.
    pub const APPEND: Self = Self(4);
    /// `O_NONBLOCK`.
    pub const NEVER_WAIT: Self = Self(8);

    /// Returns what is in one of the two.
    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns whether all of `other` is in it.
    #[must_use]
    pub const fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Returns `None` if the sum has an unknown part.
    fn from_sum(sum: u32) -> Option<Self> {
        (sum < 16).then_some(Self(sum))
    }
}

/// A descriptor that a Unix program has from the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Descriptor<'a> {
    /// Its number.
    pub number: u8,
    /// What it is.
    pub object: Object<'a>,
    /// What the program may do with it.
    pub usage: Use,
    /// The number of the lowest descriptor that is the same as this one, because one of them came
    /// from `dup`. Then both have the same object and the same use. Otherwise its own number.
    pub same_as: u8,
}

impl<'a> Descriptor<'a> {
    /// Reads the one at the start of `bytes`. Returns what follows it too.
    fn read(bytes: &'a [u8]) -> Option<(Self, &'a [u8])> {
        let (fixed, rest) = bytes.split_first_chunk::<DESCRIPTOR_SIZE>()?;
        let stream = Stream::from_bytes(fixed.get(16..48)?)?;
        let length = usize::try_from(number_at(fixed, 48)?).ok()?;
        let (path, rest) = rest.split_at_checked(length)?;
        let object = match (number_at(fixed, 4)?, stream, path) {
            (1, Some(stream), []) => Object::Stream(stream),
            (2, None, [_, ..]) if !path.contains(&0) => Object::Folder(path),
            (3, None, []) => Object::Null,
            (4, None, []) => Object::Zero,
            (5, None, []) => Object::Random,
            _ => return None,
        };
        let descriptor = Self {
            number: number_at(fixed, 0)?.try_into().ok()?,
            object,
            usage: Use::from_sum(number_at(fixed, 8)?)?,
            same_as: number_at(fixed, 12)?.try_into().ok()?,
        };
        (number_at(fixed, 52)? == 0).then_some((descriptor, rest))
    }
}

/// What a Unix program gets, apart from its words, its environment and its descriptors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnixStart {
    /// The three streams, for a program for Hyle.
    pub streams: Streams,
    /// Which of them lead nowhere.
    pub nowhere: Nowhere,
    /// The service of the terminal of its session.
    pub terminal: Option<Name>,
    /// The number of the program itself.
    pub program: ProgramNumber,
    /// The number of its creator.
    pub creator: ProgramNumber,
    /// The signals that it ignores.
    pub ignored: SignalSet,
    /// The signals that it blocks.
    pub blocked: SignalSet,
    /// When its alarm is due, if it has one.
    pub alarm: Option<Alarm>,
    /// After how many billionths of a second the alarm comes again, or 0. Without an alarm, it is
    /// 0.
    pub interval: u64,
    /// What `umask` was set to.
    pub umask: u32,
}

/// A start page of version 2 that has passed all checks.
///
/// # Examples
/// ```
/// use protocol::ProgramNumber;
/// use protocol::programs::SignalSet;
/// use protocol::start_page::{
///     Descriptor, Nowhere, Object, StartPage, Streams, UnixPage, UnixStart, Use, write_unix,
/// };
///
/// let start = UnixStart {
///     streams: Streams::default(),
///     nowhere: Nowhere { stdin: true, ..Nowhere::default() },
///     terminal: None,
///     program: ProgramNumber::new(31).unwrap(),
///     creator: ProgramNumber::new(20).unwrap(),
///     ignored: SignalSet::EMPTY,
///     blocked: SignalSet::EMPTY,
///     alarm: None,
///     interval: 0,
///     umask: 0o022,
/// };
/// let null = Descriptor {
///     number: 0,
///     object: Object::Null,
///     usage: Use::READ,
///     same_as: 0,
/// };
/// let words = [&b"env"[..]];
/// let environment = [&b"HOME=/home"[..], b"TERM=hyle"];
/// let mut page = Vec::new();
/// let used = write_unix(&start, words, environment, [null], |bytes| page.extend(bytes));
/// assert_eq!(used, Some(page.len()));
///
/// let unix = UnixPage::read(&page).unwrap();
/// assert_eq!(unix.start(), start);
/// assert!(unix.environment().eq(environment));
/// assert!(unix.descriptors().eq([null]));
/// // A program for Hyle takes only what it knows.
/// assert!(StartPage::read(&page).unwrap().words().eq(["env"]));
/// ```
#[derive(Clone, Copy, Debug)]
pub struct UnixPage<'a> {
    /// What has a fixed place.
    start: UnixStart,
    /// The words. All three parts have been checked.
    words: Entries<'a>,
    /// The environment.
    environment: Entries<'a>,
    /// The descriptors.
    descriptors: Descriptors<'a>,
}

impl<'a> UnixPage<'a> {
    /// Reads a page. `bytes` are those that are used, and no others.
    /// [`StartPage::used_size`](super::StartPage::used_size) says how many they are.
    ///
    /// Returns `None` if anything in it is wrong, or if it has version 1.
    #[must_use]
    pub fn read(bytes: &'a [u8]) -> Option<Self> {
        let header = Header::read(bytes)?;
        if header.version != UNIX_VERSION {
            return None;
        }
        let start = UnixStart::read(bytes, header.streams)?;
        let rest = bytes.get(UNIX_HEADER_SIZE..)?;
        let (words, rest) = Entries::split(rest, header.words)?;
        let (environment, rest) = Entries::split(rest, number_at(bytes, 200)?)?;
        let descriptors = Descriptors { rest };
        (descriptors.count_right()? == header.descriptors).then_some(Self {
            start,
            words,
            environment,
            descriptors,
        })
    }

    /// Returns everything that has a fixed place.
    #[must_use]
    pub const fn start(&self) -> UnixStart {
        self.start
    }

    /// Returns the words. The first one is the name of the program.
    #[must_use]
    pub const fn words(&self) -> Entries<'a> {
        self.words
    }

    /// Returns the environment.
    #[must_use]
    pub const fn environment(&self) -> Entries<'a> {
        self.environment
    }

    /// Returns the descriptors, in the order of their numbers.
    #[must_use]
    pub const fn descriptors(&self) -> Descriptors<'a> {
        self.descriptors
    }
}

/// Goes through the words or the environment of a [`UnixPage`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Entries<'a> {
    /// Those that follow, with their lengths.
    rest: &'a [u8],
}

impl<'a> Entries<'a> {
    /// Takes so many entries from the start of `bytes`. Returns what follows them too. `None`
    /// means that one of them is wrong.
    fn split(bytes: &'a [u8], count: u32) -> Option<(Self, &'a [u8])> {
        let mut rest = bytes;
        // Every entry takes at least 4 bytes, so a wrong count ends this soon.
        for _ in 0..count {
            let entry;
            (entry, rest) = read_entry(rest)?;
            if entry.contains(&0) {
                return None;
            }
        }
        let size = bytes.len().checked_sub(rest.len())?;
        let entries = bytes.get(..size)?;
        Some((Self { rest: entries }, rest))
    }
}

impl<'a> Iterator for Entries<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let (entry, rest) = read_entry(self.rest)?;
        self.rest = rest;
        Some(entry)
    }
}

/// Goes through the descriptors of a [`UnixPage`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Descriptors<'a> {
    /// Those that follow.
    rest: &'a [u8],
}

impl Descriptors<'_> {
    /// Checks all of them, and returns how many they are. `None` means that one is wrong.
    fn count_right(self) -> Option<u32> {
        let (mut left, mut count, mut last) = (self, 0_u32, None);
        while !left.rest.is_empty() {
            let one = left.next()?;
            let is_same = one.same_as == one.number
                || self
                    .take_while(|other| other.number < one.number)
                    .find(|other| other.number == one.same_as)
                    .is_some_and(|other| {
                        let is_first = other.same_as == other.number;
                        is_first && other.object == one.object && other.usage == one.usage
                    });
            if last >= Some(one.number) || !is_same {
                return None;
            }
            last = Some(one.number);
            count = count.checked_add(1)?;
        }
        Some(count)
    }
}

impl<'a> Iterator for Descriptors<'a> {
    type Item = Descriptor<'a>;

    fn next(&mut self) -> Option<Descriptor<'a>> {
        let (descriptor, rest) = Descriptor::read(self.rest)?;
        self.rest = rest;
        Some(descriptor)
    }
}

impl UnixStart {
    /// Reads what is between the bytes that both versions have and the first word.
    fn read(page: &[u8], streams: Streams) -> Option<Self> {
        let (numbers, _) = page.get(HEADER_SIZE..NOWHERE_AT)?.as_chunks::<8>();
        let mut numbers = numbers.iter().map(|bytes| u64::from_le_bytes(*bytes));
        let terminal = [numbers.next()?, numbers.next()?, numbers.next()?];
        let terminal = match terminal {
            [0, 0, 0] => None,
            words => Some(Name::from_words(words)?),
        };
        let program = ProgramNumber::new(numbers.next()?)?;
        let creator = ProgramNumber::new(numbers.next()?)?;
        let (ignored, blocked) = (SignalSet(numbers.next()?), SignalSet(numbers.next()?));
        let (seconds, nanoseconds) = (numbers.next()?, numbers.next()?);
        let interval = numbers.next()?;
        let alarm = Alarm {
            seconds,
            nanoseconds,
        };
        let alarm = ((seconds, nanoseconds) != (0, 0)).then_some(alarm);
        let is_right = nanoseconds < BILLION
            && (alarm.is_some() || interval == 0)
            && number_at(page, 212)? == 0;
        is_right.then_some(Self {
            streams,
            nowhere: Nowhere::from_sum(number_at(page, NOWHERE_AT)?, streams)?,
            terminal,
            program,
            creator,
            ignored,
            blocked,
            alarm,
            interval,
            umask: number_at(page, 204)?,
        })
    }
}

/// Passes the bytes of a start page of version 2 to `put`, piece by piece. Returns how many they
/// are. The rest of the last Page must be zeros, which are not among them.
///
/// No word and no entry of the environment may have the byte 0, and the descriptors come in the
/// order of their numbers. Otherwise the new program refuses the page.
///
/// Returns `None` if there would be more than [`MAX_SIZE`]. Then `put` has got nothing.
pub fn write_unix<'a>(
    start: &UnixStart,
    words: impl IntoIterator<Item = &'a [u8]> + Clone,
    environment: impl IntoIterator<Item = &'a [u8]> + Clone,
    descriptors: impl IntoIterator<Item = Descriptor<'a>> + Clone,
    mut put: impl FnMut(&[u8]),
) -> Option<usize> {
    let mut size = UNIX_HEADER_SIZE;
    let word_count = count(words.clone(), LENGTH_SIZE, &mut size)?;
    let entry_count = count(environment.clone(), LENGTH_SIZE, &mut size)?;
    let paths = descriptors.clone().into_iter().map(|one| one.object.path());
    let descriptor_count = count(paths, DESCRIPTOR_SIZE, &mut size)?;

    put(&MAGIC);
    let size_in_page = u32::try_from(size).ok()?;
    for number in [UNIX_VERSION, size_in_page, word_count, descriptor_count] {
        put(&number.to_le_bytes());
    }
    let Streams {
        stdin,
        stdout,
        stderr,
    } = start.streams;
    for stream in [stdin, stdout, stderr] {
        put(&Stream::to_bytes(stream));
    }
    let [first, second, third] = start.terminal.map_or([0; 3], |name| name.words());
    let alarm = start
        .alarm
        .map_or([0; 2], |alarm| [alarm.seconds, alarm.nanoseconds]);
    let numbers = [
        first,
        second,
        third,
        start.program.get(),
        start.creator.get(),
        start.ignored.0,
        start.blocked.0,
    ];
    for number in numbers.into_iter().chain(alarm).chain([start.interval]) {
        put(&number.to_le_bytes());
    }
    for number in [entry_count, start.umask, start.nowhere.to_sum(), 0] {
        put(&number.to_le_bytes());
    }
    for entry in words.into_iter().chain(environment) {
        put(&length_of(entry));
        put(entry);
    }
    for one in descriptors {
        let stream = match one.object {
            Object::Stream(stream) => Some(stream),
            Object::Folder(_) | Object::Null | Object::Zero | Object::Random => None,
        };
        let path = one.object.path();
        put(&u32::from(one.number).to_le_bytes());
        put(&one.object.number().to_le_bytes());
        put(&one.usage.0.to_le_bytes());
        put(&u32::from(one.same_as).to_le_bytes());
        put(&Stream::to_bytes(stream));
        put(&length_of(path));
        put(&[0; 4]);
        put(path);
    }
    Some(size)
}

/// Returns the length as the page has it. It fits, because every part is shorter than the page.
fn length_of(bytes: &[u8]) -> [u8; LENGTH_SIZE] {
    u32::try_from(bytes.len()).unwrap_or(0).to_le_bytes()
}

/// Counts some parts of the page, and adds their size to `size`: `fixed` bytes for each, and its
/// own. Returns `None` if the page gets too large.
fn count<'a>(
    parts: impl IntoIterator<Item = &'a [u8]>,
    fixed: usize,
    size: &mut usize,
) -> Option<u32> {
    let mut count = 0_u32;
    for part in parts {
        *size = size.checked_add(fixed)?.checked_add(part.len())?;
        // Ends it early, also if there are parts without end.
        if *size > MAX_SIZE {
            return None;
        }
        count = count.checked_add(1)?;
    }
    Some(count)
}

const _: () = assert!(DESCRIPTOR_SIZE == 24 + STREAM_SIZE);
