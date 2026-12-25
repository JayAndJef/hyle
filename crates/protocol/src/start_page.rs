//! What a new program finds in its memory: the words of its command, and its first streams.
//!
//! `docs/spec/start-page.md` specifies the format. No request carries it. The program that
//! starts another one writes it, and the runtime of the new program reads it.

use core::num::NonZeroU64;

use crate::name::Name;

/// The first bytes of every start page.
const MAGIC: [u8; 8] = *b"locOSrun";

/// The version of the format.
pub const VERSION: u32 = 1;

/// How many bytes there are before the first word.
pub const HEADER_SIZE: usize = 120;

/// The most Pages that a start page can have.
pub const MAX_PAGES: usize = 64;

/// The most bytes that it can have.
pub const MAX_SIZE: usize = MAX_PAGES * 4_096;

/// How many bytes a stream has.
const STREAM_SIZE: usize = 32;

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

/// A start page that has passed all checks.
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
/// let mut page = [0; 4096];
/// let used = write(&mut page, &streams, ["ls", "-l"]).unwrap();
/// assert_eq!(used, 132);
///
/// let start = StartPage::read(&page[..used]).unwrap();
/// assert_eq!(start.streams(), streams);
/// assert!(start.words().eq(["ls", "-l"]));
/// ```
#[derive(Clone, Copy, Debug)]
pub struct StartPage<'a> {
    /// The three streams.
    streams: Streams,
    /// All words, with their lengths. They have been checked.
    words: &'a [u8],
}

impl<'a> StartPage<'a> {
    /// Returns how many bytes of the page are used, from its first [`HEADER_SIZE`] bytes.
    /// Returns `None` if this is no start page of this version. Then nothing more must be read,
    /// because nobody knows whether it exists.
    #[must_use]
    pub fn used_size(header: &[u8; HEADER_SIZE]) -> Option<usize> {
        let (magic, rest) = header.split_first_chunk()?;
        let (version, rest) = rest.split_first_chunk()?;
        let (used, _) = rest.split_first_chunk()?;
        let used = usize::try_from(u32::from_le_bytes(*used)).ok()?;
        let is_right = *magic == MAGIC
            && u32::from_le_bytes(*version) == VERSION
            && (HEADER_SIZE..=MAX_SIZE).contains(&used);
        is_right.then_some(used)
    }

    /// Reads a page. `bytes` are those that are used, and no others.
    ///
    /// Returns `None` if anything in it is wrong.
    #[must_use]
    pub fn read(bytes: &'a [u8]) -> Option<Self> {
        let (header, words) = bytes.split_first_chunk::<HEADER_SIZE>()?;
        if Self::used_size(header)? != bytes.len() {
            return None;
        }
        let (count, zeros) = header.get(16..STREAMS_AT)?.split_first_chunk()?;
        if zeros != [0; 4] {
            return None;
        }
        let (streams, _) = header.get(STREAMS_AT..)?.as_chunks::<STREAM_SIZE>();
        let mut streams = streams.iter();
        let mut next = || Stream::from_bytes(streams.next()?);
        let streams = Streams {
            stdin: next()?,
            stdout: next()?,
            stderr: next()?,
        };
        let mut rest = words;
        // Every word takes at least 4 bytes, so a wrong count ends this soon.
        for _ in 0..u32::from_le_bytes(*count) {
            (_, rest) = read_word(rest)?;
        }
        rest.is_empty().then_some(Self { streams, words })
    }

    /// Returns the three streams.
    #[must_use]
    pub const fn streams(&self) -> Streams {
        self.streams
    }

    /// Returns the words. For a tool, the first one is its name.
    #[must_use]
    pub const fn words(&self) -> Words<'a> {
        Words { rest: self.words }
    }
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
    let (length, rest) = bytes.split_first_chunk()?;
    let length = usize::try_from(u32::from_le_bytes(*length)).ok()?;
    let (word, rest) = rest.split_at_checked(length)?;
    Some((str::from_utf8(word).ok()?, rest))
}

/// Writes a start page, and zeros behind it up to the end of `page`. Returns how many bytes
/// are used.
///
/// Returns `None` if `page` has too few bytes, or if more than [`MAX_SIZE`] would be used. The
/// contents make no sense then.
pub fn write<'a>(
    page: &mut [u8],
    streams: &Streams,
    words: impl IntoIterator<Item = &'a str>,
) -> Option<usize> {
    let size = page.len();
    let (header, mut rest) = page.split_first_chunk_mut::<HEADER_SIZE>()?;
    let mut count = 0_u32;
    for word in words {
        let (length, after) = rest.split_first_chunk_mut()?;
        *length = u32::try_from(word.len()).ok()?.to_le_bytes();
        let (place, after) = after.split_at_mut_checked(word.len())?;
        place.copy_from_slice(word.as_bytes());
        rest = after;
        count = count.checked_add(1)?;
    }
    rest.fill(0);
    let used = size.checked_sub(rest.len())?;
    if used > MAX_SIZE {
        return None;
    }
    let (start, places) = header.split_at_mut_checked(STREAMS_AT)?;
    let numbers = [VERSION, u32::try_from(used).ok()?, count, 0];
    let (magic, others) = start.split_first_chunk_mut()?;
    *magic = MAGIC;
    for (place, number) in others.as_chunks_mut().0.iter_mut().zip(numbers) {
        *place = number.to_le_bytes();
    }
    let streams = [streams.stdin, streams.stdout, streams.stderr];
    for (place, stream) in places.as_chunks_mut().0.iter_mut().zip(streams) {
        *place = Stream::to_bytes(stream);
    }
    Some(used)
}
