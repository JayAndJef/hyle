//! Drawing cells.

use alloc::vec::Vec;

use protocol::Error;
use protocol::screen::Cell;
use protocol::terminal::Size;
use runtime::root::DeviceMapping;

use crate::colours::{Colours, Pixels256};
use crate::font::Font;
use crate::layout::Layout;

/// The memory of the screen. The binary has the real one, and tests have one that they can look
/// at. It cannot be read, because reading from a real screen is very slow.
pub trait Pixels {
    /// Copies `bytes` to the bytes from `place` on. The start of
    /// [`Layout::range`] is place 0.
    fn write(&mut self, place: u64, bytes: &[u8]);

    /// Makes sure that everything is on the screen.
    fn finish(&mut self);
}

impl Pixels for DeviceMapping {
    fn write(&mut self, place: u64, bytes: &[u8]) {
        // `Layout` has made sure that every pixel lies in the memory.
        let _ = Self::write(self, place, bytes);
    }

    fn finish(&mut self) {
        Self::finish(self);
    }
}

/// The most bytes that a row of pixels in one cell has: 16 pixels of 4 bytes.
const MAX_ROW: usize = 64;

/// How many colours have a brighter one 8 numbers higher.
const DARK_COLOURS: u8 = 8;

/// Draws cells, and knows which ones are on the screen.
#[derive(Debug)]
pub(crate) struct Painter<P> {
    /// Where the pixels go.
    pixels: P,
    /// Where the cells are.
    layout: Layout,
    /// The shapes of the characters.
    font: Font,
    /// The colours.
    colours: Pixels256,
    /// What is on the screen, row by row.
    shown: Vec<Cell>,
}

impl<P: Pixels> Painter<P> {
    /// Makes the whole screen black, and then draws empty cells, unless they are black too. So
    /// what is left at the right and at the bottom is always black.
    ///
    /// # Errors
    /// [`Error::OutOfMemory`] if there is no memory for the cells.
    pub(crate) fn new(
        mut pixels: P,
        layout: Layout,
        font: Font,
        colours: Colours,
    ) -> Result<Self, Error> {
        let shown = empty_cells(&layout)?;
        let zeros = [0; 4096];
        let row_size = u64::from(layout.screen().width) * u64::from(layout.pixel_size());
        for row in 0..u64::from(layout.screen().height) {
            let mut place = layout.row_start(row);
            let mut left = usize::try_from(row_size).unwrap_or(0);
            // The last piece can be shorter.
            while let Some(piece) = zeros.get(..left.min(zeros.len()))
                && !piece.is_empty()
            {
                pixels.write(place, piece);
                left -= piece.len();
                place += 4096;
            }
        }
        let mut painter = Self {
            pixels,
            colours: Pixels256::new(layout.screen(), colours),
            layout,
            font,
            shown,
        };
        let empty = Cell::default();
        if painter.colours.pixel(empty.behind) != 0 {
            for index in 0..painter.shown.len() {
                painter.draw(index, empty);
            }
        }
        painter.finish();
        Ok(painter)
    }

    /// Returns how many cells fit on the screen.
    pub(crate) fn size(&self) -> Size {
        self.layout.size()
    }

    /// Draws a cell, unless it is on the screen already.
    pub(crate) fn show(&mut self, index: usize, cell: Cell) {
        if let Some(shown) = self.shown.get_mut(index)
            && *shown != cell
        {
            *shown = cell;
            self.draw(index, cell);
        }
    }

    /// Makes sure that everything is on the screen.
    pub(crate) fn finish(&mut self) {
        self.pixels.finish();
    }

    /// Writes all pixels of a cell, one row of them after the other.
    fn draw(&mut self, index: usize, cell: Cell) {
        let size = self.layout.font();
        let pixel_size = usize::try_from(self.layout.pixel_size()).unwrap_or(0);
        let columns = self.layout.size().columns;
        let index = u64::try_from(index).unwrap_or(0);
        // There is always at least one column.
        let (row, column) = (index / columns.max(1), index % columns.max(1));
        let left = column * u64::from(size.width() * self.layout.pixel_size());

        let colour = if cell.bold && cell.colour < DARK_COLOURS {
            cell.colour + DARK_COLOURS
        } else {
            cell.colour
        };
        let [mut colour, mut behind] = [colour, cell.behind].map(|it| self.colours.pixel(it));
        if cell.exchanged {
            core::mem::swap(&mut colour, &mut behind);
        }
        let shape = self.font.shape(cell.character);
        // One or two pixels high, with as much room below.
        let line = size.height() / 16;
        let underline = size.height() - 2 * line..size.height() - line;

        for y in 0..size.height() {
            let is_line = cell.underlined && underline.contains(&y);
            let bits = if is_line { u16::MAX } else { shape.row(y) };
            let mut bytes = [0; MAX_ROW];
            let mut length = 0;
            for (x, place) in (0..size.width()).zip(bytes.chunks_mut(pixel_size)) {
                let is_set = bits & (1 << 15 >> x) != 0;
                let pixel = if is_set { colour } else { behind };
                for (byte, value) in place.iter_mut().zip(pixel.to_le_bytes()) {
                    *byte = value;
                }
                length += pixel_size;
            }
            let start = self
                .layout
                .row_start(row * u64::from(size.height()) + u64::from(y));
            if let Some(bytes) = bytes.get(..length) {
                self.pixels.write(start + left, bytes);
            }
        }
    }
}

/// Returns as many empty cells as fit on the screen.
///
/// # Errors
/// [`Error::OutOfMemory`] if there is no memory for them.
pub(crate) fn empty_cells(layout: &Layout) -> Result<Vec<Cell>, Error> {
    let size = layout.size();
    let count = usize::try_from(size.columns * size.rows).map_err(|_| Error::OutOfMemory)?;
    let mut cells = Vec::new();
    cells
        .try_reserve_exact(count)
        .map_err(|_| Error::OutOfMemory)?;
    cells.resize(count, Cell::default());
    Ok(cells)
}
