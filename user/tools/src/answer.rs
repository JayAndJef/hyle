//! Reading the answer of a web server, by the rules of HTTP/1.1 (RFC 9112).
//!
//! **Everything here can come from somebody who means harm.** So each number is checked, and
//! everything that has to be kept has a limit. Only the page itself can be of any length, because
//! nobody keeps it here.
//!
//! ```text
//!   HTTP/1.1 200 OK            the status
//!   Content-Length: 5          fields, up to an empty line
//!
//!   hello                      the page
//! ```

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use protocol::Failure;
use runtime::root::RootCalls;
use runtime::streams::Stream;

use crate::input::PIECE;

/// The most bytes before the page, and the most behind its last piece.
const MAX_HEADER: usize = 1 << 16;

/// The most bytes in the line with the size of a piece.
const MAX_SIZE_LINE: usize = 1 << 12;

/// Why an answer cannot be read any further.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// A request to `net` has failed.
    Failed(Failure),
    /// The other computer has ended the connection too early.
    Ended,
    /// It has sent something that is no answer in HTTP, or that is too long.
    Wrong(&'static str),
}

/// The bytes that arrive.
#[derive(Debug)]
struct Incoming<'a, C> {
    /// The connection.
    stream: Stream<'a, C>,
    /// Those that arrived last.
    piece: Vec<u8>,
    /// Which of these nobody has taken yet: from here on.
    start: usize,
    /// Up to here.
    end: usize,
}

impl<C: RootCalls> Incoming<'_, C> {
    /// Returns those that are there and that nobody has taken.
    fn rest(&self) -> &[u8] {
        self.piece.get(self.start..self.end).unwrap_or_default()
    }

    /// Waits until there is a byte. Returns `false` at the end of the connection.
    fn fill(&mut self) -> Result<bool, Fault> {
        if self.start >= self.end {
            self.start = 0;
            self.end = 0;
            self.end = self.stream.read(&mut self.piece).map_err(Fault::Failed)?;
        }
        Ok(self.end > 0)
    }

    /// Takes at least one byte, and at most so many. `most` is not 0.
    fn take(&mut self, most: u64) -> Result<&[u8], Fault> {
        if !self.fill()? {
            return Err(Fault::Ended);
        }
        let count = usize::try_from(most).unwrap_or(usize::MAX);
        let start = self.start;
        self.start = start.saturating_add(count).min(self.end);
        Ok(self.piece.get(start..self.start).unwrap_or_default())
    }

    /// Takes a line, and returns it without its end. It takes all its bytes away from `room`.
    fn line(&mut self, room: &mut usize) -> Result<Vec<u8>, Fault> {
        let mut line = Vec::new();
        loop {
            if !self.fill()? {
                return Err(Fault::Ended);
            }
            let rest = self.rest();
            let end = rest.iter().position(|byte| *byte == b'\n');
            let count = end.map_or(rest.len(), |end| end.saturating_add(1));
            *room = room
                .checked_sub(count)
                .ok_or(Fault::Wrong("too much comes before or after the page"))?;
            line.extend_from_slice(rest.get(..count).unwrap_or_default());
            self.start = self.start.saturating_add(count);
            if end.is_some() {
                line.pop();
                line.pop_if(|last| *last == b'\r');
                return Ok(line);
            }
        }
    }
}

/// How the end of a page is found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Left {
    /// So many bytes are missing.
    Bytes(u64),
    /// Everything up to the end of the connection belongs to it.
    UntilEnd,
    /// The size of the next piece comes next.
    Size,
    /// So many bytes of this piece are missing, and then the end of a line.
    Piece(u64),
    /// Nothing is missing.
    Nothing,
}

/// What comes before the page.
#[derive(Debug)]
pub struct Header {
    /// The status, such as 404.
    pub status: u16,
    /// The words behind it, such as `Not Found`. They can contain anything but the end of a
    /// line.
    pub words: String,
    /// The other address that it names.
    pub link: Option<Vec<u8>>,
    /// How long the page is.
    length: Result<Left, Fault>,
}

/// An answer whose header has been read.
#[derive(Debug)]
pub struct Answer<'a, C> {
    /// What comes before the page.
    pub header: Header,
    /// The bytes of the page.
    incoming: Incoming<'a, C>,
    /// How many of them are missing.
    left: Left,
}

impl<'a, C: RootCalls> Answer<'a, C> {
    /// Reads everything before the page. Answers that only say that another one follows are
    /// left out.
    pub fn read(stream: Stream<'a, C>) -> Result<Self, Fault> {
        let mut incoming = Incoming {
            stream,
            piece: vec![0; PIECE],
            start: 0,
            end: 0,
        };
        // For all of them together. Otherwise this could go on for ever.
        let mut room = MAX_HEADER;
        loop {
            let header = Header::read(&mut incoming, &mut room)?;
            // Nobody has asked for another protocol, so nothing follows 101.
            if !(100..200).contains(&header.status) || header.status == 101 {
                return Ok(Self {
                    left: header.length.unwrap_or(Left::Nothing),
                    header,
                    incoming,
                });
            }
        }
    }

    /// Checks whether the header says clearly how long the page is. Nobody needs to know that
    /// for a page that is not printed.
    pub fn check_length(&self) -> Result<(), Fault> {
        self.header.length.map(drop)
    }

    /// Returns whether [`next`](Self::next) may have to wait for the other computer.
    pub fn waits(&self) -> bool {
        self.incoming.rest().is_empty()
    }

    /// Returns the next bytes of the page, or `None` at its end. What comes behind it is never
    /// looked at.
    pub fn next(&mut self) -> Result<Option<&[u8]>, Fault> {
        if self.left == Left::Piece(0) {
            let line = self.incoming.line(&mut { MAX_SIZE_LINE })?;
            if !line.is_empty() {
                return Err(Fault::Wrong("a piece of the page is longer than its size"));
            }
            self.left = Left::Size;
        }
        if self.left == Left::Size {
            self.left = self.read_size()?;
        }
        let missing = match self.left {
            Left::Bytes(0) | Left::Nothing | Left::Size => return Ok(None),
            Left::UntilEnd => {
                if !self.incoming.fill()? {
                    return Ok(None);
                }
                u64::MAX
            }
            Left::Bytes(missing) | Left::Piece(missing) => missing,
        };
        let bytes = self.incoming.take(missing)?;
        let count = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let missing = missing.saturating_sub(count);
        self.left = match self.left {
            Left::Bytes(_) => Left::Bytes(missing),
            Left::Piece(_) => Left::Piece(missing),
            left => left,
        };
        Ok(Some(bytes))
    }

    /// Reads the line with the size of a piece. After the last one, it reads the rest of the
    /// answer.
    fn read_size(&mut self) -> Result<Left, Fault> {
        let line = self.incoming.line(&mut { MAX_SIZE_LINE })?;
        // Behind a `;`, there can be more that nobody has to understand.
        let digits = line.split(|byte| *byte == b';').next().unwrap_or_default();
        let digits = digits.trim_ascii_end();
        let has_only_digits = digits.iter().all(u8::is_ascii_hexdigit);
        let size = str::from_utf8(digits).ok().filter(|_| has_only_digits);
        let size = size.and_then(|digits| u64::from_str_radix(digits, 16).ok());
        match size.ok_or(Fault::Wrong("the size of a piece is wrong"))? {
            0 => {
                let mut room = MAX_HEADER;
                while !self.incoming.line(&mut room)?.is_empty() {}
                Ok(Left::Nothing)
            }
            size => Ok(Left::Piece(size)),
        }
    }
}

impl Header {
    /// Reads one, up to the empty line.
    fn read<C: RootCalls>(incoming: &mut Incoming<'_, C>, room: &mut usize) -> Result<Self, Fault> {
        const NO_HTTP: Fault = Fault::Wrong("this is no web server");
        // Somebody who speaks another protocol may never end the line.
        let line = incoming.line(room)?;
        let (status, words) = read_status(&line).ok_or(NO_HTTP)?;
        let mut link = None;
        let mut lengths = Lengths::default();
        loop {
            let line = incoming.line(room)?;
            if line.is_empty() {
                break;
            }
            let (name, value) = read_field(&line).ok_or(Fault::Wrong("a field is wrong"))?;
            if name.eq_ignore_ascii_case(b"location") {
                link.get_or_insert_with(|| value.to_vec());
            }
            lengths.note(name, value);
        }
        Ok(Self {
            status,
            words: String::from_utf8_lossy(words).into(),
            link,
            length: lengths.decide(),
        })
    }
}

/// Reads a line such as `HTTP/1.1 404 Not Found`.
fn read_status(line: &[u8]) -> Option<(u16, &[u8])> {
    let (version, rest) = line.strip_prefix(b"HTTP/1.")?.split_first()?;
    let (digits, words) = rest.strip_prefix(b" ")?.split_at_checked(3)?;
    let is_right = version.is_ascii_digit()
        && digits.iter().all(u8::is_ascii_digit)
        && (words.is_empty() || words.starts_with(b" "));
    let status = str::from_utf8(digits).ok()?.parse().ok()?;
    (is_right && status >= 100).then(|| (status, words.trim_ascii()))
}

/// Reads a line such as `Content-Length: 5`. A line that begins with a space goes on with the one
/// before, which the rules do not allow any more.
fn read_field(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let colon = line.iter().position(|byte| *byte == b':')?;
    let (name, value) = line.split_at_checked(colon)?;
    let is_right = !name.is_empty() && name.iter().all(u8::is_ascii_graphic);
    let value = value.strip_prefix(b":")?.trim_ascii();
    is_right.then_some((name, value))
}

/// What the fields of a header say about the length.
#[derive(Debug, Default)]
struct Lengths {
    /// The number of bytes, if a field has said one.
    bytes: Option<u64>,
    /// How the page is packed, if a field has said it: whether that is only in pieces.
    in_pieces: Option<bool>,
    /// Whether something makes no sense.
    is_wrong: bool,
}

impl Lengths {
    /// Looks at one field.
    fn note(&mut self, name: &[u8], value: &[u8]) {
        if name.eq_ignore_ascii_case(b"content-length") {
            // The same number can stand there several times.
            for number in value.split(|byte| *byte == b',') {
                let number = read_number(number.trim_ascii());
                self.is_wrong |=
                    number.is_none() || self.bytes.is_some_and(|old| number != Some(old));
                self.bytes = self.bytes.or(number);
            }
        } else if name.eq_ignore_ascii_case(b"transfer-encoding") {
            // Twice is no packing that this could undo.
            let is_first = self.in_pieces.is_none();
            self.in_pieces = Some(is_first && value.eq_ignore_ascii_case(b"chunked"));
        }
    }

    /// Returns how the end of the page is found. Pieces count more than a number.
    fn decide(&self) -> Result<Left, Fault> {
        match (self.in_pieces, self.bytes) {
            (Some(true), _) => Ok(Left::Size),
            (Some(false), _) => Err(Fault::Wrong("the page is packed in an unknown way")),
            _ if self.is_wrong => Err(Fault::Wrong("the length of the page is wrong")),
            (None, Some(bytes)) => Ok(Left::Bytes(bytes)),
            (None, None) => Ok(Left::UntilEnd),
        }
    }
}

/// Reads a number that has only digits and fits into 64 bits.
fn read_number(digits: &[u8]) -> Option<u64> {
    let has_only_digits = digits.iter().all(u8::is_ascii_digit);
    let digits = str::from_utf8(digits).ok().filter(|_| has_only_digits)?;
    digits.parse().ok()
}
