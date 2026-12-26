//! Tables of the firmware, built byte by byte from the ACPI specification.

use abi::PowerOff;
use kcore::acpi::{Fadt, OffKinds};

/// The size of the header that every table here starts with.
pub const HEADER: usize = 36;

/// Changes byte 9, the checksum, so that the sum of all bytes is 0.
pub fn seal(bytes: &mut [u8]) {
    bytes[9] = 0;
    let sum = bytes.iter().fold(0_u8, |sum, byte| sum.wrapping_add(*byte));
    bytes[9] = sum.wrapping_neg();
}

/// A table with its header: signature, length, revision, checksum, and who made it.
pub fn table(signature: [u8; 4], contents: &[u8]) -> Vec<u8> {
    let mut bytes = signature.to_vec();
    let length = u32::try_from(HEADER + contents.len()).unwrap();
    bytes.extend(length.to_le_bytes());
    bytes.extend([1, 0]);
    bytes.extend(b"BOCHS BXPC    \x01\0\0\0BXPC\x01\0\0\0");
    assert_eq!(bytes.len(), HEADER);
    bytes.extend(contents);
    seal(&mut bytes);
    bytes
}

pub fn dsdt(contents: &[u8]) -> Vec<u8> {
    table(*b"DSDT", contents)
}

pub fn ssdt(contents: &[u8]) -> Vec<u8> {
    table(*b"SSDT", contents)
}

/// Does what the kernel does with the tables that it finds, the DSDT first.
///
/// `None` is what the page calls "all six are 0". Whether [`Fadt::new`] or
/// [`Fadt::power_off`] says so is not a question for the page.
pub fn switch(fadt: &[u8], programs: &[Vec<u8>]) -> Option<PowerOff> {
    let fadt = Fadt::new(fadt)?;
    let mut kinds = OffKinds::new();
    for program in programs {
        kinds.read(program);
    }
    fadt.power_off(&kinds)
}

/// An address in the extended format: its kind, and the address itself.
#[derive(Clone, Copy, Debug)]
pub struct Extended {
    pub kind: u8,
    pub address: u64,
}

impl Extended {
    /// Nothing.
    pub const NONE: Self = Self::port(0);

    /// A port has the kind 1.
    pub const fn port(address: u64) -> Self {
        Self { kind: 1, address }
    }

    /// The kind, then how many bits it has, at which one it starts, how it is accessed, and
    /// the address.
    fn bytes(self) -> Vec<u8> {
        let mut bytes = vec![self.kind, 16, 0, 2];
        bytes.extend(self.address.to_le_bytes());
        bytes
    }
}

/// The fields of the FADT that the page names, and its length.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub length: usize,
    pub old_dsdt: u32,
    pub new_dsdt: u64,
    pub command: u32,
    pub enable: u8,
    pub disable: u8,
    pub old_a: u32,
    pub new_a: Extended,
    pub old_b: u32,
    pub new_b: Extended,
    pub flags: u32,
}

/// A computer with both ports, in the old places and in the extended ones.
///
/// All numbers are different, so a test notices if one comes from a wrong place.
pub const BOTH: Plan = Plan {
    length: 244,
    old_dsdt: 0x7ffe_1100,
    new_dsdt: 0x1_7ffe_2200,
    command: 0xb2,
    enable: 0xa0,
    disable: 0xa1,
    old_a: 0x1804,
    new_a: Extended::port(0x2804),
    old_b: 0x1904,
    new_b: Extended::port(0x2904),
    flags: 0x0000_84a5,
};

/// The first version of the FADT, with only the old places.
pub const OLD: Plan = Plan {
    length: 116,
    ..BOTH
};

impl Plan {
    /// The places of the fields that the page names, each with its length.
    pub const FIELDS: [(usize, usize); 13] = [
        (40, 4),
        (48, 4),
        (52, 1),
        (53, 1),
        (64, 4),
        (68, 4),
        (112, 4),
        (140, 8),
        // Of the extended places, bytes 1 to 3 mean nothing to the page.
        (172, 1),
        (176, 8),
        (184, 1),
        (188, 8),
        // The header says what the table is, and how long.
        (0, HEADER),
    ];

    /// The bytes of the table. Those that the page does not name are never 0, so that a
    /// test notices if somebody reads them.
    pub fn bytes(&self) -> Vec<u8> {
        let mut all: Vec<u8> = (0..300_u32)
            .map(|at| u8::try_from(at * 7 % 251 + 1).unwrap())
            .collect();
        let mut put = |at: usize, bytes: &[u8]| all[at..at + bytes.len()].copy_from_slice(bytes);
        put(40, &self.old_dsdt.to_le_bytes());
        put(48, &self.command.to_le_bytes());
        put(52, &[self.enable, self.disable]);
        put(64, &self.old_a.to_le_bytes());
        put(68, &self.old_b.to_le_bytes());
        put(112, &self.flags.to_le_bytes());
        put(140, &self.new_dsdt.to_le_bytes());
        put(172, &self.new_a.bytes());
        put(184, &self.new_b.bytes());
        table(*b"FACP", &all[HEADER..self.length])
    }

    /// What the kernel finds with this table and a DSDT whose numbers are 5 and 6.
    pub fn found(&self) -> Option<PowerOff> {
        switch(&self.bytes(), &[five_and_six()])
    }
}

/// An entry of a list.
#[derive(Clone, Debug)]
pub enum Entry {
    /// `0x00` or `0x01`, which are the numbers 0 and 1.
    Short(bool),
    /// `0x0a` and 1 byte.
    One(u8),
    /// `0x0b` and 2 bytes.
    Two(u16),
    /// `0x0c` and 4 bytes.
    Four(u32),
    /// `0x0e` and 8 bytes.
    Eight(u64),
    /// Something else.
    Other(Vec<u8>),
}

impl Entry {
    pub fn bytes(&self) -> Vec<u8> {
        let (first, rest) = match self {
            Self::Short(value) => (u8::from(*value), vec![]),
            Self::One(value) => (0x0a, vec![*value]),
            Self::Two(value) => (0x0b, value.to_le_bytes().to_vec()),
            Self::Four(value) => (0x0c, value.to_le_bytes().to_vec()),
            Self::Eight(value) => (0x0e, value.to_le_bytes().to_vec()),
            Self::Other(bytes) => return bytes.clone(),
        };
        [vec![first], rest].concat()
    }

    /// Every form that a number below 256 has.
    pub fn forms(value: u8) -> Vec<Self> {
        let mut forms = vec![
            Self::One(value),
            Self::Two(value.into()),
            Self::Four(value.into()),
            Self::Eight(value.into()),
        ];
        if value < 2 {
            forms.push(Self::Short(value == 1));
        }
        forms
    }
}

/// A definition of `_S5_`.
#[derive(Clone, Debug)]
pub struct Definition {
    /// Whether `0x5c` comes before the name.
    pub is_absolute: bool,
    /// How many bytes the length of the list takes, 1 to 4.
    pub width: u8,
    pub entries: Vec<Entry>,
}

impl Definition {
    pub fn new(entries: &[Entry]) -> Self {
        Self {
            is_absolute: false,
            width: 1,
            entries: entries.to_vec(),
        }
    }

    /// The usual form: four numbers of 1 byte, of which the last two mean nothing.
    pub fn usual(first: u8, second: u8) -> Self {
        Self::new(&[first, second, 0, 0].map(Entry::One))
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = vec![0x08];
        if self.is_absolute {
            bytes.push(0x5c);
        }
        bytes.extend(b"_S5_\x12");
        let entries: Vec<u8> = self.entries.iter().flat_map(Entry::bytes).collect();
        // The length counts itself, the number of entries, and the entries.
        let length = usize::from(self.width) + 1 + entries.len();
        bytes.extend(list_length(length, self.width));
        bytes.push(u8::try_from(self.entries.len()).unwrap());
        bytes.extend(entries);
        bytes
    }
}

/// The length of a list in `width` bytes. One byte holds the numbers up to 63. Otherwise the
/// first one has the lowest 4 bits, and says in its two highest bits how many bytes follow.
pub fn list_length(length: usize, width: u8) -> Vec<u8> {
    let length = u32::try_from(length).unwrap();
    if width == 1 {
        assert!(length < 1 << 6);
        return vec![u8::try_from(length).unwrap()];
    }
    assert!(length < 1 << (8 * u32::from(width) - 4));
    let mut bytes = vec![((width - 1) << 6) | u8::try_from(length & 15).unwrap()];
    let rest = (length >> 4).to_le_bytes();
    bytes.extend(&rest[..usize::from(width) - 1]);
    bytes
}

/// A DSDT whose numbers for "off" are 5 for the first port and 6 for the second.
pub fn five_and_six() -> Vec<u8> {
    dsdt(&Definition::usual(5, 6).bytes())
}
