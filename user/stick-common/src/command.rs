//! Every command that a stick can get. **Only here can one be built.** They come from the
//! standards SPC-4 and SBC-3 for SCSI. Numbers in a command have their highest byte first.

/// The most bytes that one command moves, because one order moves no more.
pub const MOST_BYTES: u32 = 65_536;

/// Sectors in a row on the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// The number of the first sector.
    pub first: u64,
    /// How many sectors there are.
    pub count: u32,
}

/// The sectors of a stick that belong to a program. **It never writes to any other.**
///
/// A command that writes cannot be built without them. So each program has exactly one type with
/// this trait, and only the search on the stick can make a value of it. The check itself is
/// here, and the same for all.
pub trait OwnSectors {
    /// Returns the first sector on the stick.
    fn first(&self) -> u64;

    /// Returns how many sectors there are.
    fn count(&self) -> u64;

    /// Returns how many bytes each of them has.
    fn sector_size(&self) -> u32;
}

/// Returns whether there is at least one sector, and all of them belong to the program.
fn contains(own: &impl OwnSectors, span: Span) -> bool {
    let end = span.first.checked_add(span.count.into());
    let own_end = own.first().checked_add(own.count());
    span.count > 0
        && span.first >= own.first()
        && end.zip(own_end).is_some_and(|(end, own)| end <= own)
}

/// What moves between the command and its status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moves {
    /// Nothing.
    Nothing,
    /// So many bytes from the device.
    In(u32),
    /// So many bytes to the device.
    Out(u32),
}

/// One command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    /// The command as it goes to the device. What `length` leaves out is 0.
    bytes: [u8; 10],
    /// How many bytes of it count: 6 or 10.
    length: u8,
    /// What moves.
    moves: Moves,
}

impl Command {
    /// Asks what the device is.
    pub const INQUIRY: Self = Self::short([0x12, 0, 0, 0, 36, 0], Moves::In(36));

    /// Asks whether the device is ready.
    pub const TEST_UNIT_READY: Self = Self::short([0; 6], Moves::Nothing);

    /// Asks why the last command has failed.
    pub const REQUEST_SENSE: Self = Self::short([0x03, 0, 0, 0, 18, 0], Moves::In(18));

    /// Asks for the number of the last sector, and for the size of a sector.
    pub const READ_CAPACITY: Self = Self {
        bytes: [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        length: 10,
        moves: Moves::In(8),
    };

    /// Asks for all settings. Only the bit against writing matters.
    pub const MODE_SENSE: Self = Self::short([0x1a, 0, 0x3f, 0, 192, 0], Moves::In(192));

    /// Tells the device to store its cache, for all sectors.
    pub const SYNCHRONIZE_CACHE: Self = Self {
        bytes: [0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        length: 10,
        moves: Moves::Nothing,
    };

    /// Builds a command of 6 bytes.
    const fn short(bytes: [u8; 6], moves: Moves) -> Self {
        let [a, b, c, d, e, f] = bytes;
        Self {
            bytes: [a, b, c, d, e, f, 0, 0, 0, 0],
            length: 6,
            moves,
        }
    }

    /// Reads sectors of so many bytes. `None` if there are none, too many for one command, or
    /// their numbers do not fit.
    #[must_use]
    pub fn read(span: Span, sector_size: u32) -> Option<Self> {
        let bytes = Self::size(span, sector_size)?;
        Self::with_span(0x28, span, Moves::In(bytes))
    }

    /// Writes sectors. This is the only command that changes something, and **the only way to it
    /// leads through the sectors of the program:** `None` if one of these is not among them, and
    /// otherwise for the same reasons as for [`read`](Self::read).
    pub fn write(own: &impl OwnSectors, span: Span) -> Option<Self> {
        if !contains(own, span) {
            return None;
        }
        let bytes = Self::size(span, own.sector_size())?;
        Self::with_span(0x2a, span, Moves::Out(bytes))
    }

    /// Returns how many bytes these sectors have, if one command can move them.
    fn size(span: Span, sector_size: u32) -> Option<u32> {
        let bytes = span.count.checked_mul(sector_size)?;
        (1..=MOST_BYTES).contains(&bytes).then_some(bytes)
    }

    /// Builds a command with the place of the sectors in it.
    fn with_span(operation: u8, span: Span, moves: Moves) -> Option<Self> {
        let first = u32::try_from(span.first).ok()?;
        // The last one must have a number too.
        first.checked_add(span.count.checked_sub(1)?)?;
        let [a, b, c, d] = first.to_be_bytes();
        let [high, low] = u16::try_from(span.count).ok()?.to_be_bytes();
        Some(Self {
            bytes: [operation, 0, a, b, c, d, 0, high, low, 0],
            length: 10,
            moves,
        })
    }

    /// Returns what moves.
    #[must_use]
    pub const fn moves(&self) -> Moves {
        self.moves
    }

    /// Returns the 31 bytes with which "Bulk-Only Transport" wraps a command (section 5.1).
    /// `number` comes back with the status.
    #[must_use]
    pub fn wrap(&self, number: u32) -> [u8; 31] {
        let (flags, bytes) = match self.moves {
            Moves::Nothing => (0, 0),
            Moves::In(bytes) => (0x80, bytes),
            Moves::Out(bytes) => (0, bytes),
        };
        let mut wrapped = [0; 31];
        // The unit in byte 13 stays 0.
        let parts = b"USBC"
            .iter()
            .copied()
            .chain(number.to_le_bytes())
            .chain(bytes.to_le_bytes())
            .chain([flags, 0, self.length])
            .chain(self.bytes);
        for (place, byte) in wrapped.iter_mut().zip(parts) {
            *place = byte;
        }
        wrapped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first sector, how many there are, and how many bytes each has.
    struct Own(u64, u64, u32);

    impl OwnSectors for Own {
        fn first(&self) -> u64 {
            self.0
        }

        fn count(&self) -> u64 {
            self.1
        }

        fn sector_size(&self) -> u32 {
            self.2
        }
    }

    /// 100 sectors from sector 1,000 on.
    const fn own() -> Own {
        Own(1_000, 100, 512)
    }

    #[test]
    fn a_write_never_leaves_the_own_sectors() {
        for (first, count) in [(1_000, 1), (1_000, 100), (1_099, 1), (1_036, 64)] {
            assert!(Command::write(&own(), Span { first, count }).is_some());
        }
        for (first, count) in [
            (999, 1),
            (999, 2),
            (999, 102),
            (1_000, 101),
            (1_099, 2),
            (1_100, 1),
            (0, 1),
            (1_050, 0),
            (u64::MAX, 1),
            (u64::MAX, 2),
            (1 << 32 | 1_050, 1),
        ] {
            assert_eq!(Command::write(&own(), Span { first, count }), None);
        }
    }

    #[test]
    fn no_command_moves_more_than_an_order() {
        let read = |count, size| Command::read(Span { first: 5, count }, size);
        assert!(read(128, 512).is_some() && read(16, 4_096).is_some());
        assert!(read(129, 512).is_none() && read(17, 4_096).is_none() && read(0, 512).is_none());
        let large = Own(0, 1 << 32, 4_096);
        let write = |count| Command::write(&large, Span { first: 5, count });
        assert!(write(16).is_some() && write(17).is_none());
    }

    #[test]
    fn the_last_sector_has_the_highest_number() {
        let read = |first, count| Command::read(Span { first, count }, 512);
        let last = u64::from(u32::MAX);
        assert!(read(last, 1).is_some());
        assert!(read(last, 2).is_none() && read(last + 1, 1).is_none());
    }

    #[test]
    fn the_wrapper_is_the_one_of_the_standard() {
        let span = Span {
            first: 0x0102_0304,
            count: 0x20,
        };
        let command = Command::read(span, 512).unwrap_or(Command::INQUIRY);
        let mut expected = [0; 31];
        expected[..4].copy_from_slice(&[0x55, 0x53, 0x42, 0x43]);
        expected[4..8].copy_from_slice(&[0x0d, 0x0c, 0x0b, 0x0a]);
        expected[8..12].copy_from_slice(&[0, 0x40, 0, 0]);
        expected[12] = 0x80;
        expected[14] = 10;
        expected[15..25].copy_from_slice(&[0x28, 0, 1, 2, 3, 4, 0, 0, 0x20, 0]);
        assert_eq!(command.wrap(0x0a0b_0c0d), expected);
        // A command without data has no direction.
        let ready = Command::TEST_UNIT_READY.wrap(1);
        assert_eq!((ready[8], ready[12], ready[14]), (0, 0, 6));
    }
}
