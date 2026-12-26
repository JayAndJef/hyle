//! Telling the keyboard server which keys are pressed ("While the keyboard server is missing" in
//! `docs/spec/usb.md`), and pressing a key again that is held down.

use protocol::{Error, Failure};

use crate::hardware::Hardware;
use crate::keys::{Change, modifier_bit, modifiers};
use crate::path::Path;
use crate::timer::Timer;

/// After which time a key comes again for the first time, in thousandths of a second.
const FIRST_TIME: u32 = 500;
/// After which time it comes again after that.
const NEXT_TIMES: u32 = 40;

/// The key that comes again and again.
#[derive(Clone, Copy, Debug)]
struct Repeated {
    /// The keyboard.
    path: Path,
    /// The key.
    usage: u8,
    /// When it comes again.
    timer: Timer,
}

/// The connection to the keyboard server, and the key that was pressed last.
#[derive(Debug)]
pub(crate) struct Typing {
    /// Whether the driver is connected, as far as it knows.
    is_connected: bool,
    /// The key that comes again.
    repeated: Option<Repeated>,
}

impl Typing {
    /// Is not connected yet.
    pub(crate) const fn new() -> Self {
        Self {
            is_connected: false,
            repeated: None,
        }
    }

    /// Tells the server about a key of the keyboard at `path`. The time until it comes again begins
    /// at `start`. `held` has the bits of those modifiers that are held down on any keyboard.
    pub(crate) fn tell(
        &mut self,
        hardware: &mut impl Hardware,
        path: Path,
        change: Change,
        start: u64,
        held: u8,
    ) {
        let Change { usage, is_down } = change;
        if is_down {
            self.repeated = (modifier_bit(usage) == 0).then(|| Repeated {
                path,
                usage,
                timer: Timer::new(start, FIRST_TIME),
            });
        } else if self.is_repeated(path, usage) {
            self.repeated = None;
        }
        self.send(hardware, change, held);
    }

    /// Lets no key come again. Pressing any other key does that, also one that does not repeat.
    pub(crate) const fn end_repetition(&mut self) {
        self.repeated = None;
    }

    /// Returns whether this key is the one that comes again.
    fn is_repeated(&self, path: Path, usage: u8) -> bool {
        self.repeated
            .is_some_and(|key| key.path == path && key.usage == usage)
    }

    /// Calls the server, and connects to it if necessary. If there is none, the key is lost.
    fn send(&mut self, hardware: &mut impl Hardware, change: Change, held: u8) {
        // The server can have ended since the last key. The second attempt is for its successor.
        for _ in 0..2 {
            if !self.is_connected && !self.connect(hardware, held & !modifier_bit(change.usage)) {
                return;
            }
            // Other errors are about this key alone, and another attempt would not help.
            if hardware.key(change.usage, change.is_down) != Err(Failure::Error(Error::Gone)) {
                return;
            }
            self.is_connected = false;
        }
    }

    /// Connects to the server, and tells it which modifiers are held down. Returns whether that
    /// has worked.
    fn connect(&mut self, hardware: &mut impl Hardware, held: u8) -> bool {
        if hardware.connect_keyboard().is_err() {
            return false;
        }
        self.is_connected = modifiers(held)
            .all(|usage| hardware.key(usage, true) != Err(Failure::Error(Error::Gone)));
        self.is_connected
    }

    /// Presses the key again if it is time. If the driver was late, the time until the next one
    /// begins at `start`.
    pub(crate) fn repeat(&mut self, hardware: &mut impl Hardware, now: u64, start: u64, held: u8) {
        let Some(key) = &mut self.repeated else {
            return;
        };
        if !key.timer.is_over(now) {
            return;
        }
        // Each one comes 40 ms after the last one should have come. If that is over too, the
        // driver was late, and does not make up for it.
        let next = Timer::new(key.timer.end(), NEXT_TIMES);
        key.timer = if next.is_over(now) {
            Timer::new(start, NEXT_TIMES)
        } else {
            next
        };
        let change = Change {
            usage: key.usage,
            is_down: true,
        };
        self.send(hardware, change, held);
    }

    /// Returns the time of the next repetition.
    pub(crate) fn timer(&mut self) -> Option<&mut Timer> {
        self.repeated.as_mut().map(|key| &mut key.timer)
    }
}
