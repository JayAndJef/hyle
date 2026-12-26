//! What the kernel says: on the serial port, and on the screen.
//!
//! [`report!`] writes a line, and [`stop!`] ends everything with one. Both send the text to
//! the serial port first. `kcore::text` decides what the screen shows. This module only
//! draws it, in two situations: while the computer starts, and when it has stopped. In
//! between, the screen belongs to a program.
//!
//! The kernel only writes to the memory of the screen. Reading from there is slow.

use core::fmt::{self, Write as _};
use core::sync::atomic::{Ordering, compiler_fence};

use abi::BootInfo;
use kcore::text::{Grid, Record, Target, glyph};

use crate::arch::x86_64::cpu;
use crate::arch::x86_64::debug_exit::{self, exit};
use crate::arch::x86_64::paging::LARGE_PAGE;
use crate::arch::x86_64::serial::Serial;
use crate::cell::KernelCell;

/// Where the kernel's own page tables map the screen, at most 256 MiB. The distance of the
/// first pixel from here is that from the last multiple of 2 MiB, so that large pages fit.
pub const SCREEN: u64 = 0xffff_ffff_d000_0000;

/// Returns where the kernel's own page tables map the first pixel of a screen.
pub fn address_of(grid: &Grid) -> u64 {
    let (start, _) = grid.range();
    SCREEN + start % LARGE_PAGE
}

const _: () = assert!(Grid::MOST_BYTES + LARGE_PAGE <= u64::MAX - SCREEN);

/// Whether the kernel writes a line or draws at the moment. A fault then stops it at once.
static IS_BUSY: KernelCell<bool> = KernelCell::new(false);

/// All that is written, and where it goes. Only [`with_console`] uses it.
static CONSOLE: KernelCell<Console> = KernelCell::new(Console {
    record: Record::new(),
    screen: None,
    is_starting: true,
    is_black: false,
});

/// What this module remembers.
struct Console {
    /// The text.
    record: Record,
    /// The screen, if there is one that is mapped.
    screen: Option<Pixels>,
    /// Whether the screen belongs to the kernel, because no program has run yet.
    is_starting: bool,
    /// Whether the kernel has cleared the screen.
    is_black: bool,
}

/// The memory of a screen that is mapped.
struct Pixels {
    /// Which places it has.
    grid: Grid,
    /// Where the first pixel is.
    first: *mut u8,
}

impl Pixels {
    /// Changes `count` pixels in a row, from the one that is `offset` bytes behind the first.
    fn fill(&self, offset: usize, count: usize, colour: impl Fn(usize) -> u32) {
        let start = self.first.wrapping_add(offset).cast::<u32>();
        for index in 0..count {
            let pixel = start.wrapping_add(index);
            // SAFETY: `offset` comes from `grid`, so all of these pixels lie on the screen, at
            // multiples of 4. `show` was promised that it is mapped. No Rust variable is there.
            unsafe { pixel.write_volatile(colour(index)) };
        }
    }

    /// Makes the whole screen black.
    fn clear(&self) {
        let mut row = 0;
        while let Some((offset, count)) = self.grid.pixel_row(row) {
            self.fill(offset, count, |_| 0);
            row += 1;
        }
    }
}

impl Target for Pixels {
    fn put(&mut self, column: usize, row: usize, character: u8) {
        let white = self.grid.white();
        for (line, bits) in glyph(character).iter().enumerate() {
            if let Some(offset) = self.grid.glyph_offset(column, row, line) {
                // The highest bit is the pixel at the left.
                let colour = |index| if bits << index & 0x80 == 0 { 0 } else { white };
                self.fill(offset, 8, colour);
            }
        }
    }
}

/// Sends text to the serial port, and then remembers it.
struct Writer<'a>(&'a mut Record);

impl fmt::Write for Writer<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        Serial.write_str(text)?;
        self.0.write(text);
        Ok(())
    }
}

impl Console {
    /// Writes text, and ends its last line. Returns how many lines it has.
    fn write(&mut self, text: fmt::Arguments<'_>) -> usize {
        // Only a value that is written could return an error. What came before it counts.
        let _ = Writer(&mut self.record).write_fmt(text);
        Serial::send(b'\n');
        self.record.end()
    }

    /// Draws what is new, if the screen still belongs to the kernel.
    fn draw_start(&mut self) {
        if let Some(screen) = &mut self.screen
            && self.is_starting
        {
            if !self.is_black {
                screen.clear();
                self.is_black = true;
            }
            let (columns, rows) = (screen.grid.columns(), screen.grid.rows());
            self.record.draw_start(columns, rows, screen);
            cpu::finish_writes();
        }
    }

    /// Draws the picture of a computer that has stopped. Its reason has this many lines.
    fn draw_stopped(&mut self, reason_lines: usize) {
        if let Some(screen) = &mut self.screen {
            // This also clears what is left at the right and at the bottom.
            screen.clear();
            let (columns, rows) = (screen.grid.columns(), screen.grid.rows());
            self.record
                .draw_stopped(columns, rows, reason_lines, screen);
            cpu::finish_writes();
        }
    }
}

/// Changes [`IS_BUSY`], and returns what it was.
fn set_busy(is_busy: bool) -> bool {
    // A fault can come at any instruction in between, and must find the right value.
    compiler_fence(Ordering::SeqCst);
    // SAFETY: nobody keeps a reference to it.
    let was_busy = unsafe { IS_BUSY.get().read_volatile() };
    // SAFETY: as above.
    unsafe { IS_BUSY.get().write_volatile(is_busy) };
    compiler_fence(Ordering::SeqCst);
    was_busy
}

/// Does something with the console. If somebody does that already, there was a fault or a
/// panic in the middle of it, or an interrupt that nothing can hold back. Trying again could
/// go on for ever, so this stops the computer at once.
fn with_console<T>(work: impl FnOnce(&mut Console) -> T) -> T {
    if set_busy(true) {
        // This sends bytes without the formatting code that may be broken.
        for byte in *b"\nERROR fault or panic while reporting\n" {
            Serial::send(byte);
        }
        exit(debug_exit::Outcome::Failure);
    }
    // SAFETY: `IS_BUSY` was false, so no other call of this function is at work, and nothing
    // else uses the variable. The reference ends with `work`.
    let result = work(unsafe { &mut *CONSOLE.get() });
    set_busy(false);
    result
}

/// Writes a line. While the computer starts, it is on the screen too.
pub fn write_line(text: fmt::Arguments<'_>) {
    with_console(|console| {
        console.write(text);
        console.draw_start();
    });
}

/// Writes why the computer stops, draws a picture that says it, and stops.
///
/// This is the only way in which the kernel gives up. In a kernel for tests, QEMU ends.
pub fn stop_because(reason: fmt::Arguments<'_>) -> ! {
    with_console(|console| {
        let reason_lines = console.write(reason);
        console.draw_stopped(reason_lines);
        // Still busy: nothing that comes now may change the picture.
        exit(debug_exit::Outcome::Failure)
    })
}

/// Uses a screen from now on, and draws the lines on it that it does not show yet.
///
/// # Safety
/// The bytes of the [`range`](Grid::range) must be mapped for writing from `first` on, until
/// [`hide`] or the next call of this function. They must belong to nothing but the screen.
pub unsafe fn show(grid: Grid, first: *mut u8) {
    with_console(|console| {
        console.screen = Some(Pixels { grid, first });
        console.draw_start();
    });
}

/// Does not use the screen any more, because its mapping is about to go.
pub fn hide() {
    with_console(|console| console.screen = None);
}

/// Leaves the screen to the first program. The kernel draws only once more, if it stops.
pub fn leave_screen() {
    with_console(|console| console.is_starting = false);
}

/// Copies the last lines into the boot information.
pub fn copy_to(info: &mut BootInfo) {
    with_console(|console| {
        let (older, newer) = console.record.lines().bytes();
        for (place, byte) in info.text.iter_mut().zip(older.iter().chain(newer)) {
            *place = *byte;
        }
        info.text_size = (older.len() + newer.len()) as u64;
    });
}

/// Writes a line, as `println!` does on Linux.
macro_rules! report {
    ($($text:tt)*) => {
        $crate::text::write_line(format_args!($($text)*))
    };
}
pub(crate) use report;

/// Writes the reason, which starts with `ERROR`, and stops the computer.
macro_rules! stop {
    ($($text:tt)*) => {
        $crate::text::stop_because(format_args!($($text)*))
    };
}
pub(crate) use stop;
