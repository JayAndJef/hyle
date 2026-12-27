//! A screen that nobody looks at. The terminal on paper needs one.

use protocol::terminal::Size;

/// Knows only its size.
pub struct Screen(Size);

impl Screen {
    pub const fn new(columns: u64, rows: u64) -> Self {
        Self(Size { columns, rows })
    }

    pub const fn size(&self) -> Size {
        self.0
    }

    /// Forgets the text. The terminal keeps all of it for the tests.
    pub const fn print(&self, _: &str) {}
}
