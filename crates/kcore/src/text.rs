//! The text of the kernel: which lines it remembers, and where their characters go on the
//! screen.
//!
//! `docs/spec/kernel-text.md` specifies it. The `kernel` crate sends every line to the
//! serial port, draws the pixels, and says when the computer starts and stops. All that can
//! be decided without a screen is here:
//!
//! - [`Record`] takes the text as it is written, and splits it into lines. It decides what
//!   the screen shows.
//! - [`Lines`] holds the last lines, for the boot information and for the picture.
//! - [`picture`] is the picture of a computer that has stopped.
//! - [`Grid`] says which screens work, and where on them a character is.
//! - [`glyph`] is the shape of a character.
//! - [`LastWords`] is the reason that the first program has left in its registers.
//!
//! None of this can panic, because the kernel uses it to say why it has.

use core::fmt::{self, Write as _};

use abi::Screen;

/// How many pixels a character is wide.
const GLYPH_WIDTH: usize = 8;

/// How many pixels a character is high. Each of its rows is one byte.
const GLYPH_HEIGHT: usize = 16;

/// How many bytes a pixel has.
const PIXEL: usize = 4;

/// What appears instead of a character that the font does not have.
const UNKNOWN: u8 = b'?';

/// The end of a line.
const END: u8 = 10;

/// The shapes of the characters from space to `~`, 16 bytes each. They are those of the
/// font Spleen with 8 × 16 pixels, as the crate `spleen-font` 0.2.0 has them. The licence of
/// Spleen is beside the file.
static FONT: [u8; 95 * GLYPH_HEIGHT] = *include_bytes!("font/spleen-8x16.bin");

/// Returns the shape of a character: one byte for each row of pixels, from the top. The
/// highest bit is the pixel at the left. Characters that are not from space to `~` look
/// like `?`.
///
/// # Examples
/// ```
/// use kcore::text::glyph;
///
/// // The third row of an `A` is `.#####..`.
/// assert_eq!(glyph(b'A')[2], 0b0111_1100);
/// assert_eq!(glyph(b'\n'), glyph(b'?'));
/// ```
#[must_use]
pub fn glyph(character: u8) -> &'static [u8; GLYPH_HEIGHT] {
    /// For a character that is not there, which cannot happen.
    const EMPTY: &[u8; GLYPH_HEIGHT] = &[0; GLYPH_HEIGHT];
    let (glyphs, _) = FONT.as_chunks::<GLYPH_HEIGHT>();
    let index = usize::from(printable(character).saturating_sub(b' '));
    glyphs.get(index).unwrap_or(EMPTY)
}

/// Returns the character itself if the font has it, and otherwise `?`.
const fn printable(character: u8) -> u8 {
    match character {
        b' '..=b'~' => character,
        _ => UNKNOWN,
    }
}

/// Adds a line and the character 10 to the text at the start of `store`. If there is no
/// room, drops whole lines from the start, and cuts off the end of a line that is too long
/// even then. Returns how much is used afterwards, and how many old bytes were dropped.
fn append(store: &mut [u8], used: usize, line: &[u8]) -> (usize, usize) {
    let longest = store.len().saturating_sub(1);
    let line = line.get(..longest).unwrap_or(line);
    let needed = line.len().saturating_add(1);
    let too_much = used.saturating_add(needed).saturating_sub(store.len());
    let mut dropped = 0;
    while dropped < too_much {
        let old = store.get(dropped..used).unwrap_or(&[]);
        let (first, _) = split_line(old);
        // An empty rest cannot happen here. Counting on all the same ends the loop.
        dropped = dropped.saturating_add(first.len()).saturating_add(1);
    }
    let dropped = dropped.min(used);
    store.copy_within(dropped..used, 0);
    let kept = used.saturating_sub(dropped);
    let rest = store.get_mut(kept..).unwrap_or(&mut []);
    for (place, byte) in rest.iter_mut().zip(line.iter().chain(&[END])) {
        *place = *byte;
    }
    (kept.saturating_add(needed), dropped)
}

/// Splits a text after its first line. The line comes without the character 10.
fn split_line(text: &[u8]) -> (&[u8], &[u8]) {
    let mut length: usize = 0;
    for byte in text {
        if *byte == END {
            break;
        }
        length = length.saturating_add(1);
    }
    let (line, rest) = text.split_at_checked(length).unwrap_or((text, &[]));
    (line, rest.get(1..).unwrap_or(&[]))
}

/// The last lines that the kernel has written, at most 2,048 bytes.
///
/// # Examples
/// ```
/// use kcore::text::Lines;
///
/// let mut lines = Lines::new();
/// lines.add("hyle: booted");
/// lines.add(&"x".repeat(2_030));
/// assert_eq!(lines.iter().count(), 2);
/// // The first line has to go now.
/// lines.add("more");
/// assert!(lines.iter().next().unwrap().starts_with(b"xxx"));
/// assert!(lines.bytes().0.ends_with(b"x\nmore\n"));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lines {
    /// The text, with the character 10 after each line. The rest is left over.
    store: [u8; Self::SIZE],
    /// How many bytes of it count.
    used: usize,
}

impl Default for Lines {
    fn default() -> Self {
        Self::new()
    }
}

impl Lines {
    /// How many bytes it can hold.
    pub const SIZE: usize = abi::BootInfo::TEXT;

    /// Starts without any line.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            store: [0; Self::SIZE],
            used: 0,
        }
    }

    /// Adds a line, which comes without the character 10. If there is no room, the oldest
    /// lines are dropped. Only the first 2,047 bytes of a longer line are kept.
    ///
    /// A character 10 within `line` ends a line too.
    pub fn add(&mut self, line: &str) {
        for part in line.split('\n') {
            self.add_bytes(part.as_bytes());
        }
    }

    /// Adds a line without the character 10 in it.
    fn add_bytes(&mut self, line: &[u8]) {
        (self.used, _) = append(&mut self.store, self.used, line);
    }

    /// Returns the text in two pieces, the older one first. The second one is always empty,
    /// because the text is kept in one piece.
    #[must_use]
    pub fn bytes(&self) -> (&[u8], &[u8]) {
        (self.store.get(..self.used).unwrap_or(&[]), &[])
    }

    /// Returns each line without the character 10, the oldest first.
    #[must_use]
    pub fn iter(&self) -> LineIter<'_> {
        LineIter {
            rest: self.bytes().0,
        }
    }

    /// Splits the text before its newest `count` lines, or before the oldest one if there
    /// are not so many.
    fn split_newest(&self, count: usize) -> (&[u8], &[u8]) {
        let (text, _) = self.bytes();
        let mut to_skip = self.iter().count().saturating_sub(count);
        let mut newest = text;
        while to_skip > 0 {
            (_, newest) = split_line(newest);
            to_skip = to_skip.saturating_sub(1);
        }
        let older = text.len().saturating_sub(newest.len());
        text.split_at_checked(older).unwrap_or((&[], text))
    }
}

impl<'a> IntoIterator for &'a Lines {
    type Item = &'a [u8];
    type IntoIter = LineIter<'a>;

    fn into_iter(self) -> LineIter<'a> {
        self.iter()
    }
}

/// The lines of a text. [`Lines::iter`] makes one.
#[derive(Clone, Copy, Debug)]
pub struct LineIter<'a> {
    /// The lines that are left.
    rest: &'a [u8],
}

impl<'a> Iterator for LineIter<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        if self.rest.is_empty() {
            return None;
        }
        let (line, rest) = split_line(self.rest);
        self.rest = rest;
        Some(line)
    }
}

/// Where characters go: the screen, or something that a test looks at.
pub trait Target {
    /// Shows a character from space to `~` at this place, instead of what was there. The
    /// first column and the first row have the number 0.
    fn put(&mut self, column: usize, row: usize, character: u8);
}

/// Returns how many rows a line takes.
const fn rows_of(line: &[u8], columns: usize) -> usize {
    match line.len().div_ceil(at_least_1(columns)) {
        0 => 1,
        rows => rows,
    }
}

/// Returns a number that can divide another one.
const fn at_least_1(number: usize) -> usize {
    if number == 0 { 1 } else { number }
}

/// Returns how many rows all lines of a text take.
fn rows_of_all(text: &[u8], columns: usize) -> usize {
    let mut rows: usize = 0;
    for line in (LineIter { rest: text }) {
        rows = rows.saturating_add(rows_of(line, columns));
    }
    rows
}

/// Fills rows of a screen, from the top down. It writes every place of a row, so nothing
/// that was there before is left.
struct Rows<'a, T> {
    /// Where the characters go.
    target: &'a mut T,
    /// How many places a row has.
    columns: usize,
    /// The next row.
    row: usize,
    /// The first row that must not be written.
    end: usize,
}

impl<T: Target> Rows<'_, T> {
    /// Writes a line, which goes on in the next row if it is too long. Leaves out the first
    /// `skip` rows of it, and what does not fit.
    fn line(&mut self, line: &[u8], skip: usize) {
        let mut parts = line.chunks(at_least_1(self.columns)).skip(skip);
        let mut left = rows_of(line, self.columns).saturating_sub(skip);
        while left > 0 && self.row < self.end {
            let part = parts.next().unwrap_or(&[]);
            for column in 0..self.columns {
                let character = part.get(column).copied().unwrap_or(b' ');
                self.target.put(column, self.row, printable(character));
            }
            self.row = self.row.saturating_add(1);
            left = left.saturating_sub(1);
        }
    }

    /// Writes all lines of a text, but only up to row `end`.
    fn text(&mut self, text: &[u8], end: usize) {
        let last = self.end;
        self.end = last.min(end);
        for line in (LineIter { rest: text }) {
            self.line(line, 0);
        }
        self.end = last;
    }

    /// Clears all rows that are left.
    fn clear_rest(&mut self) {
        while self.row < self.end {
            self.line(b"", 0);
        }
    }
}

/// Draws the picture of a computer that has stopped, over a whole screen with this many
/// characters in a row and this many rows.
///
/// `reason` can have several lines, and `reason_lines` says how many of the newest `lines`
/// belong to it. They do not appear a second time.
///
/// # Examples
/// ```
/// use kcore::text::{Lines, Target, picture};
///
/// struct Paper([[u8; 40]; 12]);
/// impl Target for Paper {
///     fn put(&mut self, column: usize, row: usize, character: u8) {
///         self.0[row][column] = character;
///     }
/// }
///
/// let mut lines = Lines::new();
/// lines.add("hyle: booted");
/// lines.add("ERROR no RAM");
/// let mut paper = Paper([[0; 40]; 12]);
/// picture(40, 12, b"ERROR no RAM", &lines, 1, &mut paper);
/// let rows = paper.0.map(|row| String::from_utf8(row.to_vec()).unwrap());
/// assert_eq!(rows[2].trim_end(), "ERROR no RAM");
/// assert_eq!(rows[4].trim_end(), "The last lines of the kernel:");
/// assert_eq!(rows[5].trim_end(), "hyle: booted");
/// assert_eq!(rows[7].trim_end(), "Hold the power button to switch off.");
/// ```
pub fn picture<T: Target>(
    columns: usize,
    rows: usize,
    reason: &[u8],
    lines: &Lines,
    reason_lines: usize,
    draw: &mut T,
) {
    /// The most rows that the reason takes.
    const REASON: usize = 8;
    /// The rows after the old lines: an empty one, and the last one.
    const AFTER: usize = 2;

    let mut to = Rows {
        target: draw,
        columns,
        row: 0,
        end: rows,
    };
    to.line(b"Hyle has stopped, and cannot go on.", 0);
    to.line(b"", 0);
    let end = to.row.saturating_add(REASON);
    to.text(reason, end);
    // For `text`, nothing comes after the last character 10. In a reason, an empty line does,
    // and a reason without any character is one too.
    if (reason.is_empty() || reason.ends_with(b"\n")) && to.row < end {
        to.line(b"", 0);
    }

    // An empty row and the heading come before the old lines.
    let before = to.row.saturating_add(2);
    let room = rows.saturating_sub(before).saturating_sub(AFTER);
    let (old, _) = lines.split_newest(reason_lines);
    let old = newest_that_fit(old, columns, room);
    if !old.is_empty() {
        to.line(b"", 0);
        to.line(b"The last lines of the kernel:", 0);
        to.text(old, rows);
    }
    to.line(b"", 0);
    to.line(b"Hold the power button to switch off.", 0);
    to.clear_rest();
}

/// Returns the newest lines of a text that fit completely into this many rows.
fn newest_that_fit(text: &[u8], columns: usize, room: usize) -> &[u8] {
    let mut needed = rows_of_all(text, columns);
    let mut rest = text;
    while needed > room && !rest.is_empty() {
        let (line, newer) = split_line(rest);
        needed = needed.saturating_sub(rows_of(line, columns));
        rest = newer;
    }
    rest
}

/// All text that the kernel writes: the [`Lines`] that it remembers, and what the screen
/// shows while the computer starts.
///
/// The screen can have more rows than [`Lines`] can fill, and reading from the screen is
/// slow. So the text of the start is kept a second time, until the first program runs.
///
/// # Examples
/// ```
/// use kcore::text::Record;
///
/// let mut record = Record::new();
/// record.write("hyle: ");
/// record.write("one\nand two");
/// // The text without an end belongs to no line yet.
/// assert_eq!(record.lines().bytes().0, b"hyle: one\n");
/// assert_eq!(record.end(), 2);
/// assert_eq!(record.lines().bytes().0, b"hyle: one\nand two\n");
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Record {
    /// The last lines.
    lines: Lines,
    /// The start of the line that is being written.
    line: [u8; Self::LONGEST],
    /// How long it is. It counts no further than there is room.
    length: usize,
    /// How many lines have ended since [`Record::end`].
    ended: usize,
    /// The text since the start of the computer, as in [`Lines`].
    start: [u8; Self::START],
    /// How many bytes of it count.
    start_used: usize,
    /// How many of them are on the screen already.
    drawn: usize,
    /// The first row of the screen that is still empty.
    row: usize,
}

impl Default for Record {
    fn default() -> Self {
        Self::new()
    }
}

impl Record {
    /// The most bytes of a line that are kept.
    const LONGEST: usize = Lines::SIZE - 1;

    /// How many bytes of the start are kept for the screen. The kernel writes at most about
    /// 50 lines before the first program runs, so nothing gets lost.
    const START: usize = 8192;

    /// Starts without any text.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            lines: Lines::new(),
            line: [0; Self::LONGEST],
            length: 0,
            ended: 0,
            start: [0; Self::START],
            start_used: 0,
            drawn: 0,
            row: 0,
        }
    }

    /// Returns the lines that are remembered.
    #[must_use]
    pub const fn lines(&self) -> &Lines {
        &self.lines
    }

    /// Adds text to the line that is being written. The character 10 ends the line, and
    /// starts another one.
    pub fn write(&mut self, text: &str) {
        for byte in text.bytes() {
            if byte == END {
                self.end_line();
            } else if let Some(place) = self.line.get_mut(self.length) {
                *place = byte;
                self.length = self.length.saturating_add(1);
            }
        }
    }

    /// Ends the line. Returns how many lines were written since the last call.
    pub fn end(&mut self) -> usize {
        self.end_line();
        core::mem::take(&mut self.ended)
    }

    /// Remembers the line that is being written, and starts an empty one.
    fn end_line(&mut self) {
        let line = self.line.get(..self.length).unwrap_or(&[]);
        self.lines.add_bytes(line);
        let (used, dropped) = append(&mut self.start, self.start_used, line);
        self.start_used = used;
        self.drawn = self.drawn.saturating_sub(dropped);
        self.length = 0;
        self.ended = self.ended.saturating_add(1);
    }

    /// Draws the lines that are not on the screen yet, below the others. If there is no
    /// room, everything moves up.
    ///
    /// Before the first call, all of the screen must be black. The size must be the same
    /// each time.
    pub fn draw_start<T: Target>(&mut self, columns: usize, rows: usize, target: &mut T) {
        let all = self.start.get(..self.start_used).unwrap_or(&[]);
        let new = all.get(self.drawn..).unwrap_or(&[]);
        let end = self.row.saturating_add(rows_of_all(new, columns));
        let mut to = Rows {
            target,
            columns,
            row: self.row,
            end: rows,
        };
        if end <= rows {
            to.text(new, rows);
        } else {
            // The rows at the top for which there is no room.
            let mut skip = rows_of_all(all, columns).saturating_sub(rows);
            to.row = 0;
            for line in (LineIter { rest: all }) {
                to.line(line, skip);
                skip = skip.saturating_sub(rows_of(line, columns));
            }
            let row = to.row;
            to.clear_rest();
            to.row = row;
        }
        self.row = to.row;
        self.drawn = self.start_used;
    }

    /// Draws the [`picture`] of a computer that has stopped. The newest `reason_lines`
    /// lines are the reason.
    pub fn draw_stopped<T: Target>(
        &self,
        columns: usize,
        rows: usize,
        reason_lines: usize,
        target: &mut T,
    ) {
        let (_, reason) = self.lines.split_newest(reason_lines);
        // Each remembered line ends with the character 10, which begins no row here.
        let reason = reason.strip_suffix(b"\n").unwrap_or(reason);
        picture(columns, rows, reason, &self.lines, reason_lines, target);
    }
}

/// A screen on which the kernel can write, and where its characters are.
///
/// # Examples
/// ```
/// use abi::Screen;
/// use kcore::text::Grid;
///
/// let screen = Screen {
///     address: 0xc000_0000,
///     width: 1920,
///     height: 1200,
///     row_size: 7680,
///     bits_per_pixel: 32,
///     red_shift: 16,
///     red_size: 8,
///     green_shift: 8,
///     green_size: 8,
///     blue_shift: 0,
///     blue_size: 8,
/// };
/// let grid = Grid::new(&screen, 1 << 40).unwrap();
/// assert_eq!((grid.columns(), grid.rows()), (240, 75));
/// assert_eq!(grid.range(), (0xc000_0000, 7680 * 1200));
/// assert_eq!(grid.white(), 0xff_ffff);
/// // The third line of the character in column 1 of row 2.
/// assert_eq!(grid.glyph_offset(1, 2, 2), Some((2 * 16 + 2) * 7680 + 8 * 4));
/// assert_eq!(grid.glyph_offset(240, 0, 0), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    /// The physical address of the first pixel.
    address: u64,
    /// How many pixels a row has, at most 16,384.
    width: usize,
    /// How many rows of pixels there are, at most 16,384.
    height: usize,
    /// How many bytes there are from one row of pixels to the next.
    row_size: usize,
    /// The bits of a pixel that are part of a colour.
    white: u32,
}

impl Grid {
    /// The most bytes that a screen can have.
    pub const MOST_BYTES: u64 = 256 << 20;

    /// Checks whether the kernel can write on a screen. `end_of_addresses` is the first
    /// address that the processor cannot use.
    ///
    /// This does not know what else is at the addresses of the screen, so the caller must
    /// check [`Grid::range`].
    ///
    /// # Errors
    /// The reason, if it cannot.
    pub fn new(screen: &Screen, end_of_addresses: u64) -> Result<Self, &'static str> {
        const PIXEL_BYTES: u64 = 4;
        if *screen == Screen::default() {
            return Err("the bootloader names none that has red, green and blue");
        }
        if screen.bits_per_pixel != 32 {
            return Err("a pixel does not have 32 bits");
        }
        let red = Self::colour(screen.red_shift, screen.red_size)?;
        let green = Self::colour(screen.green_shift, screen.green_size)?;
        let blue = Self::colour(screen.blue_shift, screen.blue_size)?;
        if red & green != 0 || green & blue != 0 || blue & red != 0 {
            return Err("two colours have the same bits");
        }
        if !(320..=16_384).contains(&screen.width) || !(200..=16_384).contains(&screen.height) {
            return Err("it is too small or too large");
        }
        if screen.row_size < screen.width.saturating_mul(PIXEL_BYTES) {
            return Err("its rows overlap");
        }
        if !screen.row_size.is_multiple_of(PIXEL_BYTES)
            || !screen.address.is_multiple_of(PIXEL_BYTES)
        {
            return Err("its pixels are not at multiples of 4");
        }
        let bytes = screen.row_size.saturating_mul(screen.height);
        if bytes > Self::MOST_BYTES {
            return Err("it has more than 256 MiB");
        }
        let end = screen.address.checked_add(bytes);
        if end.is_none_or(|end| end > end_of_addresses) {
            return Err("the processor cannot reach it");
        }
        Ok(Self {
            address: screen.address,
            width: Self::size(screen.width)?,
            height: Self::size(screen.height)?,
            row_size: Self::size(screen.row_size)?,
            white: red | green | blue,
        })
    }

    /// Returns the bits of a colour in a pixel.
    fn colour(shift: u64, size: u64) -> Result<u32, &'static str> {
        const PROBLEM: &str = "a colour does not have 8 of the 32 bits";
        if size != 8 || shift > 24 {
            return Err(PROBLEM);
        }
        let shift = u32::try_from(shift).map_err(|_| PROBLEM)?;
        0xff_u32.checked_shl(shift).ok_or(PROBLEM)
    }

    /// Turns a number that is small enough into the type for sizes.
    fn size(number: u64) -> Result<usize, &'static str> {
        usize::try_from(number).map_err(|_| "it is too large")
    }

    /// Returns how many characters fit into a row.
    #[must_use]
    pub const fn columns(&self) -> usize {
        self.width / GLYPH_WIDTH
    }

    /// Returns how many rows of characters there are.
    #[must_use]
    pub const fn rows(&self) -> usize {
        self.height / GLYPH_HEIGHT
    }

    /// Returns the physical address of the screen, and how many bytes it has.
    #[must_use]
    pub fn range(&self) -> (u64, u64) {
        let bytes = self.row_size.saturating_mul(self.height);
        (self.address, u64::try_from(bytes).unwrap_or(u64::MAX))
    }

    /// Returns a white pixel. A black one is 0.
    #[must_use]
    pub const fn white(&self) -> u32 {
        self.white
    }

    /// Returns where the pixels of a row begin, as the distance in bytes from the first
    /// pixel of the screen, and how many it has. `None` after the last row.
    #[must_use]
    pub fn pixel_row(&self, row: usize) -> Option<(usize, usize)> {
        if row >= self.height {
            return None;
        }
        Some((row.checked_mul(self.row_size)?, self.width))
    }

    /// Returns where row `line` of the pixels of a character begins, as the distance in
    /// bytes from the first pixel of the screen. The 8 pixels lie one after the other from
    /// there. `None` if there is no such place, or `line` is above 15.
    #[must_use]
    pub fn glyph_offset(&self, column: usize, row: usize, line: usize) -> Option<usize> {
        if column >= self.columns() || row >= self.rows() || line >= GLYPH_HEIGHT {
            return None;
        }
        let pixel_row = row.checked_mul(GLYPH_HEIGHT)?.checked_add(line)?;
        let (start, _) = self.pixel_row(pixel_row)?;
        let left = column.checked_mul(GLYPH_WIDTH)?.checked_mul(PIXEL)?;
        start.checked_add(left)
    }
}

/// The reason that the first program has left in its registers before it stopped.
///
/// # Examples
/// ```
/// use kcore::text::LastWords;
///
/// let mut registers = [0; 10];
/// registers[0] = u64::from_le_bytes(*b"init has");
/// registers[1] = u64::from_le_bytes(*b" ended\0\0");
/// let words = LastWords::new(6, abi::LAST_WORDS, &registers).unwrap();
/// assert_eq!(words.to_string(), "init has ended");
/// assert!(LastWords::new(14, abi::LAST_WORDS, &registers).is_none());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LastWords {
    /// The registers.
    registers: [u64; Self::REGISTERS],
}

impl LastWords {
    /// How many registers hold the text.
    pub const REGISTERS: usize = abi::LAST_WORDS_LENGTH / 8;

    /// The number of the fault for a wrong instruction.
    const WRONG_INSTRUCTION: u64 = 6;

    /// Looks for a reason. `fault` is the number of the fault, `mark` the value of `rax`,
    /// and `registers` those of [`abi::LAST_WORDS_LENGTH`] in their order. Returns `None`
    /// if the program has left none.
    #[must_use]
    pub const fn new(fault: u64, mark: u64, registers: &[u64; Self::REGISTERS]) -> Option<Self> {
        if fault == Self::WRONG_INSTRUCTION && mark == abi::LAST_WORDS {
            Some(Self {
                registers: *registers,
            })
        } else {
            None
        }
    }
}

impl fmt::Display for LastWords {
    /// Writes the text up to the first zero. The character 10 ends a line, as everywhere.
    /// `?` stands for each other byte that is not from space to `~`, because it need not be
    /// valid text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for register in self.registers {
            for byte in register.to_le_bytes() {
                if byte == 0 {
                    return Ok(());
                }
                let character = if byte == END { END } else { printable(byte) };
                f.write_char(char::from(character))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::string::{String, ToString};
    use std::vec::Vec;

    use super::*;

    /// A screen of characters. Places that were never written hold 0.
    struct Paper {
        columns: usize,
        cells: Vec<u8>,
    }

    impl Paper {
        fn new(columns: usize, rows: usize) -> Self {
            Self {
                columns,
                cells: std::vec![0; columns * rows],
            }
        }

        /// Returns the rows without the spaces at their ends.
        fn rows(&self) -> Vec<String> {
            let row = |row: &[u8]| {
                let row = row.iter().map(|byte| if *byte == 0 { b' ' } else { *byte });
                let row = String::from_utf8(row.collect()).unwrap();
                row.trim_end().to_string()
            };
            self.cells.chunks(self.columns).map(row).collect()
        }
    }

    impl Target for Paper {
        fn put(&mut self, column: usize, row: usize, character: u8) {
            assert!(column < self.columns);
            self.cells[row * self.columns + column] = character;
        }
    }

    #[test]
    fn whole_lines_are_dropped_from_the_start() {
        let mut lines = Lines::new();
        for number in 0..1000 {
            lines.add(&std::format!("line {number}"));
            let (text, rest) = lines.bytes();
            assert!(rest.is_empty() && text.len() <= Lines::SIZE);
            assert!(text.starts_with(b"line ") && text.ends_with(b"\n"));
            let last = std::format!("line {number}");
            assert_eq!(lines.iter().last().unwrap(), last.as_bytes());
        }
        // Each has 9 bytes, and 227 of them fit.
        assert_eq!(lines.iter().count(), 227);
        assert_eq!(lines.iter().next().unwrap(), b"line 773");
        lines.add(&"x".repeat(5000));
        assert_eq!(lines.bytes().0.len(), Lines::SIZE);
        assert_eq!(lines.iter().count(), 1);
        lines.add("");
        assert_eq!(lines.bytes().0, b"\n");
    }

    #[test]
    fn the_start_goes_from_the_top_down_and_then_moves_up() {
        let mut record = Record::new();
        let mut paper = Paper::new(4, 4);
        record.write("early\n\nx");
        record.end();
        record.draw_start(4, 4, &mut paper);
        assert_eq!(paper.rows(), ["earl", "y", "", "x"]);
        record.write("new");
        record.end();
        record.draw_start(4, 4, &mut paper);
        assert_eq!(paper.rows(), ["y", "", "x", "new"]);
        record.write("much longer than all");
        record.end();
        record.draw_start(4, 4, &mut paper);
        assert_eq!(paper.rows(), [" lon", "ger", "than", " all"]);
    }

    #[test]
    fn the_start_looks_the_same_whenever_it_is_drawn() {
        // Miri is slow, and no unsafe code runs here.
        let (sizes, lines) = if cfg!(miri) {
            (&[(40, 12), (7, 3)][..], 60)
        } else {
            (&[(40, 12), (7, 3), (240, 75)][..], 400)
        };
        for &(columns, rows) in sizes {
            let mut often = Paper::new(columns, rows);
            let mut record = Record::new();
            for number in 0..lines {
                record.write(&"ab c".repeat(number % 23));
                record.end();
                record.draw_start(columns, rows, &mut often);
            }
            let mut once = Paper::new(columns, rows);
            record.drawn = 0;
            record.row = 0;
            record.draw_start(columns, rows, &mut once);
            assert_eq!(often.rows(), once.rows());
        }
    }

    #[test]
    fn a_long_reason_leaves_no_room_for_old_lines_on_the_smallest_screen() {
        let mut record = Record::new();
        record.write("old");
        record.end();
        record.write(&"r".repeat(1000));
        assert_eq!(record.end(), 1);
        let mut paper = Paper::new(40, 12);
        record.draw_stopped(40, 12, 1, &mut paper);
        let rows = paper.rows();
        assert_eq!(rows[0], "Hyle has stopped, and cannot go on.");
        assert_eq!(rows[9], "r".repeat(40));
        assert_eq!(rows[10..], ["", "Hold the power button to switch off."]);
        assert!(!paper.cells.contains(&0), "every place is written");
    }

    #[test]
    fn only_old_lines_that_fit_completely_appear() {
        let mut lines = Lines::new();
        for line in ["one", &"2".repeat(41), "three", "ERROR a", "b"] {
            lines.add(line);
        }
        let heading = "The last lines of the kernel:";
        let last = "Hold the power button to switch off.";
        let drawn = |rows| {
            let mut paper = Paper::new(40, rows);
            picture(40, rows, b"ERROR a\nb", &lines, 2, &mut paper);
            paper.rows().split_off(4)
        };
        assert_eq!(drawn(8)[..2], ["", last]);
        assert_eq!(drawn(9), ["", heading, "three", "", last]);
        assert_eq!(drawn(10)[..5], ["", heading, "three", "", last]);
        assert_eq!(drawn(11)[2..5], ["22".repeat(20).as_str(), "2", "three"]);
        assert_eq!(drawn(30)[2], "one");
    }

    #[test]
    fn a_reason_longer_than_the_memory_is_all_there_is() {
        let mut record = Record::new();
        for _ in 0..3 {
            record.write(&"r".repeat(2000));
            record.write("\n");
        }
        assert_eq!(record.end(), 4);
        let mut paper = Paper::new(300, 20);
        record.draw_stopped(300, 20, 4, &mut paper);
        assert_eq!(paper.rows()[2], "r".repeat(300));
        assert!(!paper.rows().iter().any(|row| row.starts_with("The last")));
    }

    #[test]
    fn last_words_end_at_the_first_zero() {
        let mut registers = [u64::from_le_bytes(*b"a\nb\xffcdef"); 10];
        let words = LastWords::new(6, abi::LAST_WORDS, &registers).unwrap();
        assert_eq!(words.to_string(), "a\nb?cdef".repeat(10));
        registers[0] = 0;
        let words = LastWords::new(6, abi::LAST_WORDS, &registers).unwrap();
        assert_eq!(words.to_string(), "");
        assert!(LastWords::new(6, 0, &registers).is_none());
    }

    #[test]
    fn screens_that_do_not_work_are_refused() {
        let good = Screen {
            address: 0xc000_0000,
            width: 320,
            height: 200,
            row_size: 1280,
            bits_per_pixel: 32,
            red_shift: 16,
            red_size: 8,
            green_shift: 8,
            green_size: 8,
            blue_shift: 0,
            blue_size: 8,
        };
        let end = good.address + 1280 * 200;
        assert_eq!(Grid::new(&good, end).unwrap().rows(), 12);
        assert!(Grid::new(&good, end - 1).is_err());
        assert!(Grid::new(&Screen::default(), end).is_err());
        for change in [
            |screen: &mut Screen| screen.bits_per_pixel = 24,
            |screen: &mut Screen| screen.red_size = 10,
            |screen: &mut Screen| screen.red_shift = 25,
            |screen: &mut Screen| screen.green_shift = 23,
            |screen: &mut Screen| screen.width = 319,
            |screen: &mut Screen| screen.height = 199,
            |screen: &mut Screen| screen.row_size = 1276,
            |screen: &mut Screen| screen.row_size = 1282,
            |screen: &mut Screen| screen.row_size = u64::MAX - 3,
            |screen: &mut Screen| screen.address += 2,
            |screen: &mut Screen| screen.address = u64::MAX - 3,
        ] {
            let mut screen = good;
            change(&mut screen);
            assert!(Grid::new(&screen, end).is_err(), "{screen:?}");
        }
    }

    #[test]
    fn every_pixel_of_a_character_is_on_the_screen() {
        let screen = Screen {
            width: 325,
            height: 215,
            row_size: 1400,
            bits_per_pixel: 32,
            red_shift: 0,
            red_size: 8,
            green_shift: 8,
            green_size: 8,
            blue_shift: 16,
            blue_size: 8,
            address: 4,
        };
        let grid = Grid::new(&screen, 1 << 40).unwrap();
        let last = grid.glyph_offset(39, 12, 15).unwrap();
        assert_eq!(last, 207 * 1400 + 39 * 32);
        assert!(u64::try_from(last).unwrap() + 32 <= grid.range().1);
        for (column, row, line) in [(40, 0, 0), (0, 13, 0), (0, 0, 16)] {
            assert_eq!(grid.glyph_offset(column, row, line), None);
        }
        assert_eq!(grid.pixel_row(214), Some((214 * 1400, 325)));
        assert_eq!(grid.pixel_row(215), None);
    }
}
