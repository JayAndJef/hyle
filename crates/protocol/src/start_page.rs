//! What a new program finds in its memory: the words of its command, and its first streams.
//!
//! `docs/spec/start-page.md` specifies the format. No request carries it. The program that
//! starts another one writes it, and the runtime of the new program reads it.
//!
//! A program for Hyle reads both versions as a [`StartPage`]. The library of Unix programs needs
//! all of version 2, which is a [`UnixPage`].

use core::num::NonZeroU64;

use crate::name::Name;

mod unix;

pub use unix::{
    Alarm, Descriptor, Descriptors, Entries, Object, UNIX_HEADER_SIZE, UNIX_VERSION, UnixPage,
    UnixStart, Use, write_unix,
};

/// The first bytes of every start page.
const MAGIC: [u8; 8] = *b"hyle-run";

/// The version of the format for programs for Hyle.
pub const VERSION: u32 = 1;

/// How many bytes there are before the first word in version 1. Version 2 begins with the same.
pub const HEADER_SIZE: usize = 120;

/// The most Pages that a start page can have.
pub const MAX_PAGES: usize = 64;

/// The most bytes that it can have.
pub const MAX_SIZE: usize = MAX_PAGES * 4_096;

/// How many bytes a stream has.
const STREAM_SIZE: usize = 32;

/// How many bytes the length of a word has.
const LENGTH_SIZE: usize = 4;

/// Where the first stream is.
const STREAMS_AT: usize = 24;

/// A stream that a program has from the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stream {
    /// The name of the service that has it.
    pub service: Name,
    /// Its number there.
    pub number: NonZeroU64,
}

impl Stream {
    /// Returns the bytes in the page, which are all 0 without a stream.
    fn to_bytes(stream: Option<Self>) -> [u8; STREAM_SIZE] {
        let words = stream.map_or([0; 4], |Self { service, number }| {
            let [first, second, third] = service.words();
            [first, second, third, number.get()]
        });
        let mut bytes = [0; STREAM_SIZE];
        for (place, word) in bytes.as_chunks_mut().0.iter_mut().zip(words) {
            *place = word.to_le_bytes();
        }
        bytes
    }

    /// Undoes [`Stream::to_bytes`]. The outer `None` means that the bytes are wrong.
    fn from_bytes(bytes: &[u8]) -> Option<Option<Self>> {
        let (chunks, []) = bytes.as_chunks::<8>() else {
            return None;
        };
        let [first, second, third, number] = chunks else {
            return None;
        };
        let words = [first, second, third].map(|word| u64::from_le_bytes(*word));
        match (words, NonZeroU64::new(u64::from_le_bytes(*number))) {
            ([0, 0, 0], None) => Some(None),
            (_, None) => None,
            (words, Some(number)) => {
                let service = Name::from_words(words)?;
                Some(Some(Self { service, number }))
            }
        }
    }
}

/// The three streams that every program can have.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Streams {
    /// For reading.
    pub stdin: Option<Stream>,
    /// For printing.
    pub stdout: Option<Stream>,
    /// For messages about errors.
    pub stderr: Option<Stream>,
}

/// Which of the three streams lead nowhere. A program that prints there loses its text, and one
/// that reads there finds the end. Without a stream, it would print to the log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Nowhere {
    /// The one for reading.
    pub stdin: bool,
    /// The one for printing.
    pub stdout: bool,
    /// The one for messages about errors.
    pub stderr: bool,
}

impl Nowhere {
    /// Returns the sum in the page.
    fn to_sum(self) -> u32 {
        u32::from(self.stdin) | u32::from(self.stdout) << 1 | u32::from(self.stderr) << 2
    }

    /// Undoes [`Nowhere::to_sum`]. Returns `None` if the sum has an unknown part, or if one of
    /// these streams leads somewhere.
    fn from_sum(sum: u32, streams: Streams) -> Option<Self> {
        let nowhere = Self {
            stdin: sum & 1 != 0,
            stdout: sum & 2 != 0,
            stderr: sum & 4 != 0,
        };
        let is_wrong = nowhere.stdin && streams.stdin.is_some()
            || nowhere.stdout && streams.stdout.is_some()
            || nowhere.stderr && streams.stderr.is_some();
        (nowhere.to_sum() == sum && !is_wrong).then_some(nowhere)
    }
}

/// A start page of one of the two versions, with what a program for Hyle uses of it. That has
/// passed all checks.
///
/// # Examples
/// ```
/// use protocol::Name;
/// use protocol::start_page::{StartPage, Stream, Streams, write};
///
/// let stream = |service, number: u64| Stream {
///     service: Name::new(service).unwrap(),
///     number: number.try_into().unwrap(),
/// };
/// let streams = Streams {
///     stdin: Some(stream("terminal/1", 1)),
///     stdout: Some(stream("files", 5)),
///     stderr: Some(stream("terminal/1", 2)),
/// };
/// let mut page = Vec::new();
/// let used = write(&streams, ["ls", "-l"], |bytes| page.extend(bytes));
/// assert_eq!((used, page.len()), (Some(132), 132));
///
/// let start = StartPage::read(&page).unwrap();
/// assert_eq!(start.streams(), streams);
/// assert!(start.words().eq(["ls", "-l"]));
/// ```
#[derive(Clone, Copy, Debug)]
pub struct StartPage<'a> {
    /// The three streams.
    streams: Streams,
    /// Which of them lead nowhere.
    nowhere: Nowhere,
    /// All words, with their lengths. They have been checked.
    words: &'a [u8],
}

impl<'a> StartPage<'a> {
    /// Returns how many bytes of the page are used, from its first [`HEADER_SIZE`] bytes.
    /// Returns `None` if this is no start page of one of the two versions. Then nothing more must be read,
    /// because nobody knows whether it exists.
    #[must_use]
    pub fn used_size(header: &[u8; HEADER_SIZE]) -> Option<usize> {
        let (magic, rest) = header.split_first_chunk()?;
        let (version, rest) = rest.split_first_chunk()?;
        let (used, _) = rest.split_first_chunk()?;
        let used = usize::try_from(u32::from_le_bytes(*used)).ok()?;
        let least = match u32::from_le_bytes(*version) {
            VERSION => HEADER_SIZE,
            UNIX_VERSION => UNIX_HEADER_SIZE,
            _ => return None,
        };
        (*magic == MAGIC && (least..=MAX_SIZE).contains(&used)).then_some(used)
    }

    /// Reads a page. `bytes` are those that are used, and no others.
    ///
    /// Returns `None` if anything in it is wrong.
    #[must_use]
    pub fn read(bytes: &'a [u8]) -> Option<Self> {
        let header = Header::read(bytes)?;
        let is_unix = header.version == UNIX_VERSION;
        let (nowhere, all) = if is_unix {
            let sum = number_at(bytes, unix::NOWHERE_AT)?;
            let nowhere = Nowhere::from_sum(sum, header.streams)?;
            (nowhere, bytes.get(UNIX_HEADER_SIZE..)?)
        } else {
            (Nowhere::default(), bytes.get(HEADER_SIZE..)?)
        };
        let mut rest = all;
        // Every word takes at least 4 bytes, so a wrong count ends this soon.
        for _ in 0..header.words {
            (_, rest) = read_word(rest)?;
        }
        // In version 2, the rest is for the library of Unix programs.
        if !is_unix && !(rest.is_empty() && header.descriptors == 0) {
            return None;
        }
        let words = all.get(..all.len().checked_sub(rest.len())?)?;
        Some(Self {
            streams: header.streams,
            nowhere,
            words,
        })
    }

    /// Returns the three streams.
    #[must_use]
    pub const fn streams(&self) -> Streams {
        self.streams
    }

    /// Returns which of the three streams lead nowhere.
    #[must_use]
    pub const fn nowhere(&self) -> Nowhere {
        self.nowhere
    }

    /// Returns the words. For a tool, the first one is its name.
    #[must_use]
    pub const fn words(&self) -> Words<'a> {
        Words { rest: self.words }
    }
}

/// The bytes that both versions begin with.
struct Header {
    /// Which version it is.
    version: u32,
    /// How many words there are.
    words: u32,
    /// How many descriptors there are. In version 1, this must be 0.
    descriptors: u32,
    /// The three streams.
    streams: Streams,
}

impl Header {
    /// Reads them from a page with exactly the bytes that are used.
    fn read(page: &[u8]) -> Option<Self> {
        if StartPage::used_size(page.first_chunk()?)? != page.len() {
            return None;
        }
        let (streams, _) = page
            .get(STREAMS_AT..HEADER_SIZE)?
            .as_chunks::<STREAM_SIZE>();
        let mut streams = streams.iter();
        let mut next = || Stream::from_bytes(streams.next()?);
        Some(Self {
            version: number_at(page, 8)?,
            words: number_at(page, 16)?,
            descriptors: number_at(page, 20)?,
            streams: Streams {
                stdin: next()?,
                stdout: next()?,
                stderr: next()?,
            },
        })
    }
}

/// Reads the number with 32 bits at this place.
fn number_at(bytes: &[u8], place: usize) -> Option<u32> {
    let number = bytes.get(place..)?.first_chunk()?;
    Some(u32::from_le_bytes(*number))
}

/// Goes through the words of a [`StartPage`].
#[derive(Clone, Debug, Default)]
pub struct Words<'a> {
    /// Those that follow, with their lengths.
    rest: &'a [u8],
}

impl<'a> Iterator for Words<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let (word, rest) = read_word(self.rest)?;
        self.rest = rest;
        Some(word)
    }
}

/// Reads the word at the start of `bytes`. Returns what follows it too.
fn read_word(bytes: &[u8]) -> Option<(&str, &[u8])> {
    let (word, rest) = read_entry(bytes)?;
    Some((str::from_utf8(word).ok()?, rest))
}

/// The same for bytes that need not be text.
fn read_entry(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let (length, rest) = bytes.split_first_chunk()?;
    let length = usize::try_from(u32::from_le_bytes(*length)).ok()?;
    rest.split_at_checked(length)
}

/// Passes the bytes of a start page to `put`, piece by piece. Returns how many they are. The
/// rest of the last Page must be zeros, which are not among them.
///
/// Returns `None` if there would be more than [`MAX_SIZE`]. Then `put` has got nothing.
pub fn write<'a>(
    streams: &Streams,
    words: impl IntoIterator<Item = &'a str> + Clone,
    mut put: impl FnMut(&[u8]),
) -> Option<usize> {
    let (mut size, mut count) = (HEADER_SIZE, 0_u32);
    for word in words.clone() {
        size = size.checked_add(LENGTH_SIZE)?.checked_add(word.len())?;
        // Ends it early, also if there are words without end.
        if size > MAX_SIZE {
            return None;
        }
        count = count.checked_add(1)?;
    }
    put(&MAGIC);
    for number in [VERSION, u32::try_from(size).ok()?, count, 0] {
        put(&number.to_le_bytes());
    }
    for stream in [streams.stdin, streams.stdout, streams.stderr] {
        put(&Stream::to_bytes(stream));
    }
    for word in words {
        // It fits, because every word is shorter than the page.
        put(&u32::try_from(word.len()).unwrap_or(0).to_le_bytes());
        put(word.as_bytes());
    }
    Some(size)
}
