//! All commands that this driver can send, and the only place that builds them.
//!
//! Sections without another name are those of the NVM Express Base Specification 1.4. In
//! version 2.1, most of them have moved, but mean the same for the fields that are used here.
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        reason = "a wrong number here can destroy what belongs to other systems"
    )
)]

use crate::borders::{Borders, Span};

/// How many bytes a block has. The disk gets memory in pieces of this size too.
pub(crate) const BLOCK: u64 = 4_096;

/// How many numbers of 32 bits a command has (figure 106).
pub(crate) const WORDS: usize = 16;

/// The longest command in sectors, because the number of sectors has 16 bits and 0 means 1.
const MOST_SECTORS: u64 = 1 << 16;

/// **Everything that this driver can ever ask a disk to do.** There is nothing here that formats
/// or erases a disk, or changes its namespaces or its firmware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opcode {
    /// Makes the queue for commands with blocks (section 5.4).
    CreateSubmissionQueue,
    /// Makes the queue for their answers (section 5.3).
    CreateCompletionQueue,
    /// Asks what the controller or a namespace is like (section 5.15).
    Identify,
    /// Says how many queues the driver wants (section 5.21). It has no other use here.
    SetFeatures,
    /// Stores what is in the cache of the disk (section 6.8).
    Flush,
    /// Writes sectors (section 6.15).
    Write,
    /// Reads sectors (section 6.9).
    Read,
}

/// Which queue takes a command. The same number means something else in the other one: 1 creates
/// a queue here, and writes there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Line {
    /// The queue with the number 0, for everything around the disk.
    Admin,
    /// The queue with the number 1, for blocks.
    Blocks,
}

impl Opcode {
    /// Returns its number: figures 141 and 350.
    const fn number(self) -> u32 {
        match self {
            Self::CreateSubmissionQueue | Self::Write => 0x01,
            Self::CreateCompletionQueue => 0x05,
            Self::Identify => 0x06,
            Self::SetFeatures => 0x09,
            Self::Flush => 0x00,
            Self::Read => 0x02,
        }
    }

    /// Returns the queue that it belongs to.
    pub(crate) const fn line(self) -> Line {
        match self {
            Self::CreateSubmissionQueue
            | Self::CreateCompletionQueue
            | Self::Identify
            | Self::SetFeatures => Line::Admin,
            Self::Flush | Self::Write | Self::Read => Line::Blocks,
        }
    }
}

/// What `Identify` returns (figure 248).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum About {
    /// The controller.
    Controller,
    /// The numbers of the active namespaces, beginning with the lowest.
    Namespaces,
    /// The namespace with this number.
    Namespace(u32),
}

/// The memory of a command: two addresses (section 4.3).
///
/// - Up to 4,096 bytes need one.
/// - Up to twice as many need both.
/// - For more, the second one is the address of a list with all addresses but the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pointers {
    /// The address of the first 4,096 bytes.
    pub(crate) first: u64,
    /// See above. It must be 0 if nobody needs it.
    pub(crate) second: u64,
}

impl Pointers {
    /// The memory is a single Page.
    pub(crate) const fn page(address: u64) -> Self {
        Self {
            first: address,
            second: 0,
        }
    }
}

/// A command that the disk may get.
///
/// The fields are private, so only the functions here can make one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Command {
    /// What to do.
    opcode: Opcode,
    /// The number of the namespace, or 0 if the command is not about one.
    namespace: u32,
    /// Where data goes or comes from.
    memory: Pointers,
    /// The last six numbers. Their meaning depends on the opcode.
    rest: [u32; 6],
}

impl Command {
    /// Asks for a description, which has 4,096 bytes and goes to `address`.
    pub(crate) const fn identify(about: About, address: u64) -> Self {
        let (kind, namespace) = match about {
            About::Namespace(number) => (0x00, number),
            About::Controller => (0x01, 0),
            // The list begins behind the number that the command names.
            About::Namespaces => (0x02, 0),
        };
        Self {
            opcode: Opcode::Identify,
            namespace,
            memory: Pointers::page(address),
            rest: [kind, 0, 0, 0, 0, 0],
        }
    }

    /// Says that the driver wants one queue for commands, and one for their answers (section
    /// 5.21.1.7). Both numbers are one less than what they mean.
    pub(crate) const fn want_one_queue() -> Self {
        const NUMBER_OF_QUEUES: u32 = 0x07;
        Self {
            opcode: Opcode::SetFeatures,
            namespace: 0,
            memory: Pointers::page(0),
            rest: [NUMBER_OF_QUEUES, 0, 0, 0, 0, 0],
        }
    }

    /// Makes the queue for answers with the number 1. It interrupts with the first message.
    pub(crate) fn create_completion_queue(address: u64, size: u16) -> Self {
        /// The memory is in one piece.
        const IS_CONTIGUOUS: u32 = 1;
        /// It interrupts.
        const INTERRUPTS: u32 = 1 << 1;
        Self {
            opcode: Opcode::CreateCompletionQueue,
            namespace: 0,
            memory: Pointers::page(address),
            rest: [
                size_and_number(size),
                IS_CONTIGUOUS | INTERRUPTS,
                0,
                0,
                0,
                0,
            ],
        }
    }

    /// Makes the queue for commands with the number 1. The answers go to the other one.
    pub(crate) fn create_submission_queue(address: u64, size: u16) -> Self {
        /// The memory is in one piece.
        const IS_CONTIGUOUS: u32 = 1;
        /// The number of the queue for the answers.
        const ANSWERS: u32 = 1 << 16;
        Self {
            opcode: Opcode::CreateSubmissionQueue,
            namespace: 0,
            memory: Pointers::page(address),
            rest: [size_and_number(size), ANSWERS | IS_CONTIGUOUS, 0, 0, 0, 0],
        }
    }

    /// Reads sectors of the table of the partitions, before anybody knows a partition. They can
    /// lie anywhere on the disk, which has `sectors` sectors. They fit in one Page.
    ///
    /// Returns `None` if a sector does not exist.
    pub(crate) fn read_table(
        namespace: u32,
        sectors: u64,
        span: Span,
        address: u64,
    ) -> Option<Self> {
        let last = span.first.checked_add(span.count.checked_sub(1)?)?;
        if last >= sectors {
            return None;
        }
        Self::with_sectors(Opcode::Read, namespace, span, Pointers::page(address))
    }

    /// Reads sectors of the partition. Returns `None` if one lies outside.
    pub(crate) fn read(
        borders: &Borders,
        namespace: u32,
        span: Span,
        memory: Pointers,
    ) -> Option<Self> {
        if !borders.contains(span) {
            return None;
        }
        Self::with_sectors(Opcode::Read, namespace, span, memory)
    }

    /// Writes sectors. **No other function builds a command that writes.**
    ///
    /// Whatever the caller has computed, this checks the first and the last sector. Returns `None`
    /// if one of them lies outside of the partition, or if Hyle may not write there.
    pub(crate) fn write(
        borders: &Borders,
        namespace: u32,
        span: Span,
        memory: Pointers,
    ) -> Option<Self> {
        if !borders.is_writable() || !borders.contains(span) {
            return None;
        }
        Self::with_sectors(Opcode::Write, namespace, span, memory)
    }

    /// Stores what is in the cache. That concerns the whole namespace, and changes nothing else
    /// there. Only a driver that knows its partition has a reason to call it.
    pub(crate) const fn flush(_borders: &Borders, namespace: u32) -> Self {
        Self {
            opcode: Opcode::Flush,
            namespace,
            memory: Pointers::page(0),
            rest: [0; 6],
        }
    }

    /// Fills in the sectors (figures 375, 376, 405 and 406): 64 bits for the first one, and 16 bits for
    /// one less than their number.
    ///
    /// It is private, because it checks no borders.
    fn with_sectors(opcode: Opcode, namespace: u32, span: Span, memory: Pointers) -> Option<Self> {
        if span.count > MOST_SECTORS {
            return None;
        }
        let more = u32::try_from(span.count.checked_sub(1)?).ok()?;
        let [low, high] = halves(span.first);
        Some(Self {
            opcode,
            namespace,
            memory,
            rest: [low, high, more, 0, 0, 0],
        })
    }

    /// Returns the queue that it belongs to.
    pub(crate) const fn line(&self) -> Line {
        self.opcode.line()
    }

    /// Returns what the disk reads (section 4.2). `id` comes back with the answer.
    pub(crate) fn words(&self, id: u16) -> [u32; WORDS] {
        let [first_low, first_high] = halves(self.memory.first);
        let [second_low, second_high] = halves(self.memory.second);
        let [a, b, c, d, e, f] = self.rest;
        [
            self.opcode.number() | u32::from(id) << 16,
            self.namespace,
            0,
            0,
            // No additional bytes for each sector.
            0,
            0,
            first_low,
            first_high,
            second_low,
            second_high,
            a,
            b,
            c,
            d,
            e,
            f,
        ]
    }
}

/// Returns how both commands that make a queue name its size and its number, which is 1.
fn size_and_number(size: u16) -> u32 {
    u32::from(size.saturating_sub(1)) << 16 | 1
}

/// Splits 64 bits, the lower half first.
fn halves(value: u64) -> [u32; 2] {
    let [a, b, c, d, e, f, g, h] = value.to_le_bytes();
    [
        u32::from_le_bytes([a, b, c, d]),
        u32::from_le_bytes([e, f, g, h]),
    ]
}

#[cfg(test)]
mod tests {
    use partitions::{Id, Partition};
    use proptest::prelude::*;

    use super::{Command, Line, Opcode, Pointers};
    use crate::borders::{Borders, Span};

    const MEMORY: Pointers = Pointers {
        first: 0x1_2345_6000,
        second: 0x7000,
    };

    fn borders(first_sector: u64, last_sector: u64, sectors: u64, is_writable: bool) -> Borders {
        let partition = Partition {
            disk: Id::from_bytes([1; 16]),
            id: Id::from_bytes([2; 16]),
            first_sector,
            last_sector,
        };
        Borders::of(partition, sectors, is_writable)
    }

    /// Whoever adds a command to the driver must change this list too.
    #[test]
    fn these_are_all_commands() {
        let all = [
            (Opcode::CreateSubmissionQueue, Line::Admin, 0x01),
            (Opcode::CreateCompletionQueue, Line::Admin, 0x05),
            (Opcode::Identify, Line::Admin, 0x06),
            (Opcode::SetFeatures, Line::Admin, 0x09),
            (Opcode::Flush, Line::Blocks, 0x00),
            (Opcode::Write, Line::Blocks, 0x01),
            (Opcode::Read, Line::Blocks, 0x02),
        ];
        for (opcode, line, number) in all {
            assert_eq!((opcode.line(), opcode.number()), (line, number));
        }
    }

    #[test]
    fn a_write_looks_like_this() {
        let borders = borders(900_000_768, 908_389_375, 8, true);
        let span = borders.span(10, 2).unwrap();
        let command = Command::write(&borders, 3, span, MEMORY).unwrap();
        let expected = [
            0x4567_0001,
            3,
            0,
            0,
            0,
            0,
            0x2345_6000,
            1,
            0x7000,
            0,
            900_000_848,
            0,
            15,
            0,
            0,
            0,
        ];
        assert_eq!(command.words(0x4567), expected);
    }

    #[test]
    fn a_write_keeps_to_the_borders() {
        let all = borders(40, 47, 8, true);
        let write = |first, count| Command::write(&all, 1, Span { first, count }, MEMORY);
        for (first, count) in [(40, 8), (40, 1), (47, 1), (41, 7)] {
            assert!(write(first, count).is_some());
        }
        for (first, count) in [
            (40, 0),
            (39, 1),
            (39, 9),
            (40, 9),
            (47, 2),
            (48, 1),
            (0, 1),
            (0, u64::MAX),
            (40, u64::MAX),
            (u64::MAX, 1),
            (u64::MAX, 41),
            (u64::MAX - 7, 56),
        ] {
            assert_eq!(write(first, count), None);
        }
        let protected = borders(40, 47, 8, false);
        let span = Span {
            first: 40,
            count: 8,
        };
        assert_eq!(Command::write(&protected, 1, span, MEMORY), None);
        assert!(Command::read(&protected, 1, span, MEMORY).is_some());
        // More sectors than fit in 16 bits must not become fewer.
        let large = borders(0, u64::MAX, 1, true);
        for (count, fits) in [(1 << 16, true), ((1 << 16) + 1, false), (1 << 32, false)] {
            let span = Span { first: 0, count };
            assert_eq!(Command::write(&large, 1, span, MEMORY).is_some(), fits);
        }
    }

    /// Any number, but mostly one that is close to a border.
    fn number() -> impl Strategy<Value = u64> {
        let close = |to: u64| (0..20_u64).prop_map(move |more| to.wrapping_add(more));
        prop_oneof![close(0), close(1_000), close(u64::MAX - 10), any::<u64>()]
    }

    proptest! {
        #[test]
        fn a_command_never_leaves_the_partition(
            [start, end, first, count] in [number(), number(), number(), number()],
            sectors in prop::sample::select(&[1_u64, 8][..]),
            is_block in any::<bool>(),
        ) {
            let borders = borders(start, end, sectors, true);
            let span = if is_block {
                borders.span(first, count)
            } else {
                Some(Span { first, count })
            };
            let Some(span) = span else { return Ok(()) };
            let last = u128::from(span.first) + u128::from(span.count);
            let is_inside = span.count > 0 && span.first >= start && last <= u128::from(end) + 1;
            for build in [Command::write, Command::read] {
                let command = build(&borders, 1, span, MEMORY);
                prop_assert_eq!(command.is_some(), is_inside && span.count <= 65_536);
                let Some(command) = command else { continue };
                // What the disk makes of it.
                let words = command.words(0);
                let from = u128::from(words[10]) | u128::from(words[11]) << 32;
                let to = from + u128::from(words[12]);
                prop_assert!(from >= start.into() && to <= end.into());
            }
        }
    }
}
