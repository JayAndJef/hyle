//! Messages, signals and faults: who waits where, and how a wait ends.
//!
//! `docs/spec/messages.md` specifies them, and `docs/design/messages.md` explains
//! what is kept where. A message stays in the saved registers of its sender. Only
//! what the registers do not hold has fields of its own:
//!
//! | Bytes of a Thread | Hold |
//! |---|---|
//! | 272, 280 | The next and the previous Thread, also in the queues here |
//! | 488 | The Endpoint or Notification where it waits |
//! | 496 | The Reply whose answer it awaits, or with which it waits to receive |
//! | 504 | The badge of its message |
//! | 512 to 543 | The four words of the message about its fault |
//!
//! | Bytes | Of an Endpoint | Of a Notification | Of a Reply |
//! |---|---|---|---|
//! | 0 to 47 | Zero while it lives | Zero while it lives | Zero |
//! | 48 | The first waiting Thread | The first waiting Thread | Its Thread |
//! | 56 | Zero while it lives | The bits while it lives | Zero |
//!
//! Addresses are stored plus 1, and 0 means none. The rules 16 to 18 of the
//! invariants say how all of this fits together.

use crate::addr::{PhysAddr, SizeBits};
use crate::mem::Window;
use crate::slot::{decode_address, encode_address};
use crate::thread::{State, load_state, store_state};

/// Where in a Thread the object is at which it waits.
const PLACE: u64 = 488;
/// Where its Reply is.
const REPLY: u64 = 496;
/// Where the badge of its message is.
const BADGE: u64 = 504;
/// Where the words about its fault are.
const WORD_OFFSETS: [u64; 4] = [512, 520, 528, 536];

/// Where an Endpoint or Notification remembers its first waiting Thread, and a
/// Reply its Thread. The header of a dying object has its `position` there, so a
/// Thread can leave a dying object in the same way as a live one.
const WAITING: u64 = 48;
/// Where a Notification has its bits.
const BITS: u64 = 56;

/// What a Thread waits for, and what the kernel keeps for it until then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Wait {
    /// What the Thread does. [`State::Stopped`] if it does not wait.
    pub state: State,
    /// The Endpoint or Notification in whose queue it is.
    pub place: Option<PhysAddr>,
    /// The Reply whose answer it awaits, or with which it waits to receive.
    pub reply: Option<PhysAddr>,
    /// The badge that the receiver of its message gets.
    pub badge: u64,
    /// The words of the message about its fault.
    pub words: [u64; 4],
}

impl Wait {
    /// It waits for nothing.
    pub(crate) const NONE: Self = Self {
        state: State::Stopped,
        place: None,
        reply: None,
        badge: 0,
        words: [0; 4],
    };
}

/// Reads what a Thread waits for.
pub(crate) fn load_wait(mem: &Window, thread: PhysAddr) -> Wait {
    let raw = load_raw_wait(mem, thread);
    Wait {
        state: load_state(mem, thread),
        place: decode_address(raw.place, SizeBits::SMALL_OBJECT),
        reply: decode_address(raw.reply, SizeBits::SMALL_OBJECT),
        badge: raw.badge,
        words: raw.words,
    }
}

/// Changes the state of a Thread and what it waits for, but no link.
fn store_wait(mem: &mut Window, thread: PhysAddr, wait: Wait) {
    store_state(mem, thread, wait.state);
    mem.write_word(thread.plus(PLACE), encode_address(wait.place));
    store_reply(mem, thread, wait.reply);
    mem.write_word(thread.plus(BADGE), wait.badge);
    for (offset, word) in WORD_OFFSETS.into_iter().zip(wait.words) {
        mem.write_word(thread.plus(offset), word);
    }
}

/// Changes which Reply a Thread names, and nothing else.
fn store_reply(mem: &mut Window, thread: PhysAddr, reply: Option<PhysAddr>) {
    mem.write_word(thread.plus(REPLY), encode_address(reply));
}

/// The fields about waiting, as they are stored. For `check_all`, which must not
/// stop at a wrong value.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RawWait {
    /// The address of the object where the Thread waits plus 1, or 0 for none.
    pub place: u64,
    /// The address of its Reply plus 1, or 0 for none.
    pub reply: u64,
    /// The badge of its message.
    pub badge: u64,
    /// The words of the message about its fault.
    pub words: [u64; 4],
}

/// Reads the fields about waiting.
pub(crate) fn load_raw_wait(mem: &Window, thread: PhysAddr) -> RawWait {
    let mut words = [0; 4];
    for (offset, word) in WORD_OFFSETS.into_iter().zip(&mut words) {
        *word = mem.read_word(thread.plus(offset));
    }
    RawWait {
        place: mem.read_word(thread.plus(PLACE)),
        reply: mem.read_word(thread.plus(REPLY)),
        badge: mem.read_word(thread.plus(BADGE)),
        words,
    }
}

/// Reads the first Thread that waits at an Endpoint or Notification, or the Thread
/// of a Reply, as it is stored.
pub(crate) fn load_raw_waiting(mem: &Window, object: PhysAddr) -> u64 {
    mem.read_word(object.plus(WAITING))
}

/// Returns the first Thread that waits at an Endpoint or Notification, or the
/// Thread of a Reply.
pub(crate) fn load_waiting(mem: &Window, object: PhysAddr) -> Option<PhysAddr> {
    decode_address(load_raw_waiting(mem, object), SizeBits::THREAD)
}

/// Changes what [`load_waiting`] returns, and nothing else.
fn store_waiting(mem: &mut Window, object: PhysAddr, thread: Option<PhysAddr>) {
    mem.write_word(object.plus(WAITING), encode_address(thread));
}

/// Reads the bits of a live Notification.
pub(crate) fn load_bits(mem: &Window, notification: PhysAddr) -> u64 {
    mem.read_word(notification.plus(BITS))
}

/// Changes the bits of a live Notification.
pub(crate) fn store_bits(mem: &mut Window, notification: PhysAddr, bits: u64) {
    mem.write_word(notification.plus(BITS), bits);
}
