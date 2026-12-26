//! A pair of queues: one for commands, and one for the answers to them (section 4 of NVMe 1.4).
//!
//! The driver writes a command into the next free entry, and tells the disk with a register, the
//! doorbell, how far it has written. The disk answers in any order, in the other queue. A bit in
//! each answer, the phase, says whether it is new: it changes with every round through the queue.
//!
//! **The disk can write anything into the answers at any time.** So everything that the driver
//! must know is here and not in the RAM of the queues, and each number in an answer is compared
//! with it.
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        reason = "numbers here come from the disk, which can lie"
    )
)]

use block_server::{TAGS, Tag};
use runtime::buffer::OutsideBuffer;
use runtime::root::DevicePages;

use crate::command::{Command, Line};
use crate::hardware::Page;
use crate::registers::Registers;
use crate::trouble::Trouble;

/// How many bytes a command has.
const COMMAND: u64 = 64;
/// How many bytes an answer has.
const ANSWER: u64 = 16;

/// Where a pair of queues lies, and how long it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    /// Which commands it takes.
    pub(crate) line: Line,
    /// How many entries each queue has: 2 to 64.
    pub(crate) size: u16,
    /// Where the commands start in the RAM.
    pub(crate) commands: u64,
    /// Where the answers start there.
    pub(crate) answers: u64,
    /// The address of the doorbell for commands.
    pub(crate) command_bell: u64,
    /// The address of the doorbell for answers.
    pub(crate) answer_bell: u64,
}

/// A command that the disk has.
#[derive(Clone, Copy, Debug)]
struct Sent {
    /// The number that comes back with the answer.
    id: u16,
    /// How many commands have gone before it.
    position: u64,
}

/// An answer that belongs to a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    /// Which command it was.
    pub(crate) tag: Tag,
    /// Whether it has worked.
    ///
    /// # Errors
    /// [`Trouble::Error`].
    pub(crate) result: Result<(), Trouble>,
}

/// A pair of queues.
#[derive(Debug)]
pub(crate) struct Queue {
    /// Where it is.
    place: Place,
    /// The commands that have no answer yet, by their tags.
    sent: [Option<Sent>; TAGS],
    /// How many commands the disk has ever got through this queue.
    written: u64,
    /// How many of them it has certainly taken out. Only then is their entry free.
    taken: u64,
    /// How many answers the driver has read.
    answered: u64,
    /// Makes the numbers of the commands different from each other.
    count: u16,
}

impl Queue {
    /// Clears the RAM of the answers, so that no old one looks new. The disk does not know the
    /// queue yet.
    ///
    /// # Errors
    /// [`OutsideBuffer`] if the RAM is too small.
    pub(crate) fn new(ram: &DevicePages, place: Place) -> Result<Self, OutsideBuffer> {
        let zeros = [0; 16];
        for number in 0..u64::from(place.size) {
            ram.write(entry(place.answers, number, ANSWER), &zeros)?;
        }
        ram.keep_order();
        Ok(Self {
            place,
            sent: [None; TAGS],
            written: 0,
            taken: 0,
            answered: 0,
            count: 0,
        })
    }

    /// Returns whether another command fits. One entry always stays free, because a full queue
    /// would look like an empty one (section 4.1). The answers need as much room as the commands.
    pub(crate) fn has_room(&self) -> bool {
        let most = u64::from(self.place.size).saturating_sub(1);
        let not_taken = self.written.saturating_sub(self.taken);
        let not_answered = self
            .sent
            .iter()
            .flatten()
            .fold(0, |count: u64, _| count.saturating_add(1));
        not_taken < most && not_answered < most
    }

    /// Gives a command to the disk. No other one with this tag is in progress, and there is room.
    ///
    /// # Errors
    /// [`Trouble::Crossed`] if the command belongs to the other queue, or there is no room. The
    /// driver is wrong then, and the disk gets nothing.
    pub(crate) fn send<P: Page>(
        &mut self,
        ram: &DevicePages,
        registers: &Registers<P>,
        tag: Tag,
        command: &Command,
    ) -> Result<(), Trouble> {
        if command.line() != self.place.line || !self.has_room() {
            return Err(Trouble::Crossed);
        }
        let id = self.next_id(tag).ok_or(Trouble::Crossed)?;
        let place = entry(self.place.commands, self.index(self.written), COMMAND);
        let slot = self.sent.get_mut(tag).ok_or(Trouble::Crossed)?;
        if slot.is_some() {
            return Err(Trouble::Crossed);
        }
        let mut bytes = [0; 64];
        let (chunks, _) = bytes.as_chunks_mut();
        for (chunk, word) in chunks.iter_mut().zip(command.words(id)) {
            *chunk = word.to_le_bytes();
        }
        ram.write(place, &bytes).map_err(|_| Trouble::Crossed)?;
        *slot = Some(Sent {
            id,
            position: self.written,
        });
        self.written = self.written.saturating_add(1);
        // The disk must see the command and its blocks before the doorbell.
        ram.keep_order();
        let tail = self.index(self.written);
        registers.write(self.place.command_bell, low(tail));
        Ok(())
    }

    /// Returns a number for a command: the tag in the lowest 4 bits, and a count above. So a late
    /// answer to an old command fits no new one. It is never `0xffff`, which must not be used
    /// (figure 105), because no tag is 15.
    fn next_id(&mut self, tag: Tag) -> Option<u16> {
        let tag = u16::try_from(tag).ok().filter(|tag| *tag < 0xf)?;
        self.count = self.count.wrapping_add(1);
        Some(self.count.wrapping_shl(4) | tag)
    }

    /// Returns the entry for something with this position.
    fn index(&self, position: u64) -> u64 {
        // The size is never 0.
        position
            .checked_rem(self.place.size.into())
            .unwrap_or_default()
    }

    /// Reads the next answer if there is a new one, and tells the disk that its entry is free.
    ///
    /// # Errors
    /// [`Trouble::Nonsense`] if it belongs to no command, or if a number in it is impossible.
    pub(crate) fn next<P: Page>(
        &mut self,
        ram: &DevicePages,
        registers: &Registers<P>,
    ) -> Result<Option<Answer>, Trouble> {
        let place = entry(self.place.answers, self.index(self.answered), ANSWER);
        let word = |number: u64| {
            let place = place.saturating_add(number.saturating_mul(4));
            ram.read_word::<u32>(place).map_err(|_| Trouble::Nonsense)
        };
        // Figure 125: the number of the command, the phase in bit 16, and the status above.
        let last = word(3)?;
        let rounds = self.answered.checked_div(self.place.size.into());
        let is_first_phase = rounds.is_none_or(|rounds| rounds.is_multiple_of(2));
        if (last & 1 << 16 != 0) != is_first_phase {
            return Ok(None);
        }
        // Whatever is read from here on is not older than the phase.
        ram.keep_order();
        // Figure 124: how far the disk has taken commands out, and the number of their queue.
        let [head_low, head_high, queue_low, queue_high] = word(2)?.to_le_bytes();
        let head = u16::from_le_bytes([head_low, head_high]);
        let queue = u16::from_le_bytes([queue_low, queue_high]);
        let expected = match self.place.line {
            Line::Admin => 0,
            Line::Blocks => 1,
        };
        if queue != expected || head >= self.place.size {
            return Err(Trouble::Nonsense);
        }
        let [id_low, id_high, ..] = last.to_le_bytes();
        let id = u16::from_le_bytes([id_low, id_high]);
        let tag = usize::from(id & 0xf);
        let slot = self.sent.get_mut(tag).ok_or(Trouble::Nonsense)?;
        let sent = slot.filter(|sent| sent.id == id).ok_or(Trouble::Nonsense)?;
        *slot = None;
        self.take(head, sent.position)?;

        self.answered = self.answered.saturating_add(1);
        let next = self.index(self.answered);
        registers.write(self.place.answer_bell, low(next));
        // Figure 126: the code in 8 bits, then the type in 3 bits. The rest of the status says
        // whether another attempt makes sense, which nobody asks here.
        let [code, kind, ..] = last.wrapping_shr(17).to_le_bytes();
        let kind = kind & 0b111;
        let result = if (kind, code) == (0, 0) {
            Ok(())
        } else {
            Err(Trouble::Error { kind, code })
        };
        Ok(Some(Answer { tag, result }))
    }

    /// Notes how many commands the disk has taken out. `head` is the entry that it takes next, and
    /// the answered command had this position.
    ///
    /// Several answers can be on their way at once, so an older number is no mistake. But it is
    /// behind the command itself.
    ///
    /// # Errors
    /// [`Trouble::Nonsense`] if the disk cannot have got this far, or must have got further.
    fn take(&mut self, head: u16, position: u64) -> Result<(), Trouble> {
        let size = u64::from(self.place.size);
        // How far the entry is before the next one that the driver writes.
        let next = self.index(self.written);
        let behind = next.saturating_add(size).saturating_sub(head.into());
        let behind = behind.checked_rem(size).unwrap_or_default();
        let taken = self.written.checked_sub(behind).ok_or(Trouble::Nonsense)?;
        if taken <= position {
            return Err(Trouble::Nonsense);
        }
        self.taken = self.taken.max(taken);
        Ok(())
    }
}

/// Returns where an entry starts.
const fn entry(start: u64, number: u64, size: u64) -> u64 {
    start.saturating_add(number.saturating_mul(size))
}

/// Returns the number of an entry as a doorbell takes it.
fn low(number: u64) -> u32 {
    // It is below 64.
    u32::try_from(number).unwrap_or_default()
}
