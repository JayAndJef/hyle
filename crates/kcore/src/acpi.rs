//! Finding the interrupt controllers for devices (I/O APICs) and the settings of PCI devices
//! in the tables of the firmware (ACPI).
//!
//! The firmware leaves a first table, the RSDP. It says where a list of other
//! tables is. One of those, the MADT, lists the interrupt controllers, and says how
//! the numbers 0 to 15 of the original PC are wired. The kernel goes this way:
//!
//! 1. [`Root::new`] reads the RSDP.
//! 2. [`table_length`] says how long the list is, and [`Root::check_list`] checks
//!    it.
//! 3. [`list_entry`] returns the address of each table, and [`is_madt`] recognises
//!    the one that is needed.
//! 4. [`table_length`] says how long that one is, and [`Controllers::new`] reads it.
//!
//! Another table, the MCFG, says where the settings of the PCI devices are. [`PciArea::new`]
//! reads it. The kernel only passes that on, so it starts without this table too.
//!
//! How to switch the computer off is spread over several tables. [`Fadt`] reads the ports from
//! the FADT, which also says where the DSDT is. [`OffKinds`] searches the DSDT and every SSDT
//! for the numbers that go there. [`Fadt::power_off`] puts both together.
//!
//! These functions only look at bytes. Whatever the bytes contain, nothing here
//! panics, reads outside them, or takes more steps than there are bytes. But the
//! addresses in them can be anything. The kernel must check that one lies in the
//! firmware's memory before it follows it.

use crate::addr::{PhysAddr, SizeBits};
use crate::boot::BootError;
use crate::bytes::{bytes_at, u16_at, u32_at, u64_at};
use crate::device::{Interrupt, Source};
use abi::PowerOff;

/// The size of the header with which every table but the RSDP starts.
const HEADER: usize = 36;

/// The size of the RSDP in the first version of ACPI. Later ones have more fields.
const OLD_ROOT: usize = 20;

/// The size of the RSDP since the second version.
const NEW_ROOT: usize = 36;

/// Where the entries of the MADT and of the MCFG start.
const FIRST_ENTRY: usize = 44;

/// The size of an entry of the MCFG.
const PCI_ENTRY: usize = 16;

/// How many bytes the settings of one bus take: 32 devices with 8 functions of 4,096 bytes.
const BUS_SIZE: u64 = 1 << 20;

/// Where the addresses end that the first program can use.
const HIGHEST_ADDRESS: u64 = 1 << 47;

/// The longest table that is accepted: 16 MiB. Real ones are far shorter. With a
/// damaged length of up to 4 GiB, checking the sum would take seconds.
const LONGEST: usize = 16 << 20;

/// The first number that the original PC did not use for a device.
const FIRST_OTHER: u32 = 16;

/// Fails unless the bytes add up to 0, as those of every table do.
fn check_sum(table: &[u8]) -> Result<(), BootError> {
    let mut sum: u8 = 0;
    for byte in table {
        sum = sum.wrapping_add(*byte);
    }
    if sum == 0 {
        Ok(())
    } else {
        Err(BootError::WrongChecksum)
    }
}

/// Returns `value`, or `TableCutShort` if the table ended before it.
fn or_cut_short<T>(value: Option<T>) -> Result<T, BootError> {
    value.ok_or(BootError::TableCutShort)
}

/// The RSDP: where the list of tables is, and how wide its entries are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Root {
    /// The physical address of the list.
    pub list: PhysAddr,
    /// Whether the entries of the list have 8 bytes instead of 4.
    pub is_wide: bool,
}

impl Root {
    /// Reads the RSDP. It has 20 bytes in the first version of ACPI and 36 in later
    /// ones. More bytes than it has do no harm.
    ///
    /// # Errors
    /// - `WrongSignature` if this is not an RSDP.
    /// - `TableCutShort` if there are fewer bytes than it has.
    /// - `WrongChecksum` if it is damaged.
    /// - `NoTableList` if it does not say where the list is.
    pub fn new(bytes: &[u8]) -> Result<Self, BootError> {
        if bytes_at(bytes, 0) != Some(*b"RSD PTR ") {
            return Err(BootError::WrongSignature);
        }
        let old = or_cut_short(bytes.get(..OLD_ROOT))?;
        check_sum(old)?;
        let [version] = or_cut_short(bytes_at(old, 15))?;
        let wide = if version >= 2 {
            let length = usize::try_from(or_cut_short(u32_at(bytes, 20))?).unwrap_or(usize::MAX);
            if length < NEW_ROOT {
                return Err(BootError::TableCutShort);
            }
            let all = or_cut_short(bytes.get(..length))?;
            check_sum(all)?;
            or_cut_short(u64_at(all, 24))?
        } else {
            0
        };
        if wide != 0 {
            return Ok(Self {
                list: PhysAddr::new(wide),
                is_wide: true,
            });
        }
        match or_cut_short(u32_at(old, 16))? {
            0 => Err(BootError::NoTableList),
            narrow => Ok(Self {
                list: PhysAddr::new(u64::from(narrow)),
                is_wide: false,
            }),
        }
    }

    /// Checks the list of tables, whose first bytes are at `list`.
    ///
    /// # Errors
    /// - `WrongSignature` if this is not the kind of list that the RSDP promised.
    /// - `TableCutShort` and `TableTooLong` as [`table_length`], or if there are
    ///   fewer bytes than the header says.
    /// - `WrongChecksum` if it is damaged.
    pub fn check_list(&self, list: &[u8]) -> Result<(), BootError> {
        let signature = if self.is_wide { *b"XSDT" } else { *b"RSDT" };
        whole_table(list, signature).map(drop)
    }
}

/// Returns the length of a table with its header, from the first 36 bytes. Does not
/// work for the RSDP.
///
/// # Errors
/// - `TableCutShort` if there are fewer than 36 bytes, or if the table claims to
///   have fewer.
/// - `TableTooLong` if it claims to have more than 16 MiB.
pub fn table_length(header: &[u8]) -> Result<usize, BootError> {
    let header = or_cut_short(header.get(..HEADER))?;
    let length = or_cut_short(u32_at(header, 4))?;
    let length = usize::try_from(length).unwrap_or(usize::MAX);
    if length < HEADER {
        Err(BootError::TableCutShort)
    } else if length > LONGEST {
        Err(BootError::TableTooLong)
    } else {
        Ok(length)
    }
}

/// Reports whether a table is the MADT, from its first bytes.
#[must_use]
pub fn is_madt(header: &[u8]) -> bool {
    bytes_at(header, 0) == Some(*b"APIC")
}

/// Reports whether a table is the MCFG, from its first bytes.
#[must_use]
pub fn is_mcfg(header: &[u8]) -> bool {
    bytes_at(header, 0) == Some(*b"MCFG")
}

/// Where the settings of all PCI devices are: 1 MiB for each bus, one after the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciArea {
    /// The physical address of the settings of the first bus.
    pub address: PhysAddr,
    /// The number of the first bus.
    pub first_bus: u8,
    /// How many buses there are, 1 to 256.
    pub bus_count: u16,
}

impl PciArea {
    /// Reports whether an MCFG names a group of buses other than number 0. A table that is
    /// damaged names none.
    #[must_use]
    pub fn has_other_groups(table: &[u8]) -> bool {
        let table = whole_table(table, *b"MCFG").unwrap_or(&[]);
        let mut at = FIRST_ENTRY;
        while let Some(group) = u16_at(table, at.saturating_add(8)) {
            if group != 0 {
                return true;
            }
            at = at.saturating_add(PCI_ENTRY);
        }
        false
    }

    /// Reads the MCFG. Only the first group of buses counts, which has the number 0.
    /// Returns `None` if the table is damaged, has no such group, or names a place that
    /// cannot be right.
    ///
    /// # Examples
    /// ```
    /// use kcore::acpi::PciArea;
    /// use kcore::addr::PhysAddr;
    ///
    /// let mut table = [0_u8; 60];
    /// table[..4].copy_from_slice(b"MCFG");
    /// table[4] = 60;
    /// // The address, group 0, and the buses 0 to 255.
    /// table[44..52].copy_from_slice(&0xe000_0000_u64.to_le_bytes());
    /// table[55] = 255;
    /// let sum = table.iter().fold(0_u8, |sum, byte| sum.wrapping_add(*byte));
    /// table[9] = 0_u8.wrapping_sub(sum);
    ///
    /// let area = PciArea::new(&table).unwrap();
    /// assert_eq!(area.address, PhysAddr::new(0xe000_0000));
    /// assert_eq!((area.first_bus, area.bus_count), (0, 256));
    /// ```
    #[must_use]
    pub fn new(table: &[u8]) -> Option<Self> {
        let table = whole_table(table, *b"MCFG").ok()?;
        let mut at = FIRST_ENTRY;
        while let Some(address) = u64_at(table, at) {
            let group = u16_at(table, at.checked_add(8)?)?;
            let [first, last] = bytes_at(table, at.checked_add(10)?)?;
            if group == 0 {
                return Self::checked(address, first, last);
            }
            at = at.checked_add(PCI_ENTRY)?;
        }
        None
    }

    /// Checks what an entry says. Its address is that of bus 0, also if this bus is not in
    /// the area.
    fn checked(bus_0: u64, first: u8, last: u8) -> Option<Self> {
        let bus_count = u16::from(last.checked_sub(first)?).checked_add(1)?;
        let address = bus_0.checked_add(u64::from(first).checked_mul(BUS_SIZE)?)?;
        let size = u64::from(bus_count).checked_mul(BUS_SIZE)?;
        let is_possible = bus_0 != 0
            && address.is_multiple_of(BUS_SIZE)
            && address.checked_add(size)? <= HIGHEST_ADDRESS;
        is_possible.then_some(Self {
            address: PhysAddr::new(address),
            first_bus: first,
            bus_count,
        })
    }
}

/// Reports whether a table is the FADT, from its first bytes.
#[must_use]
pub fn is_fadt(table: &[u8]) -> bool {
    bytes_at(table, 0) == Some(FADT)
}

/// Reports whether a table is the DSDT, from its first bytes.
#[must_use]
pub fn is_dsdt(table: &[u8]) -> bool {
    bytes_at(table, 0) == Some(DSDT)
}

/// Reports whether a table is an SSDT, from its first bytes.
#[must_use]
pub fn is_ssdt(table: &[u8]) -> bool {
    bytes_at(table, 0) == Some(SSDT)
}

/// The signature of the FADT. It is not its name.
const FADT: [u8; 4] = *b"FACP";
/// The signature of the DSDT.
const DSDT: [u8; 4] = *b"DSDT";
/// The signature of every SSDT.
const SSDT: [u8; 4] = *b"SSDT";

/// What the FADT says about switching off: the ports, and where the DSDT is.
///
/// # Examples
/// ```
/// use kcore::acpi::{Fadt, OffKinds};
///
/// /// Makes the bytes of a table add up to 0.
/// fn seal(table: &mut [u8]) {
///     let sum = table.iter().fold(0_u8, |sum, byte| sum.wrapping_add(*byte));
///     table[9] = table[9].wrapping_sub(sum);
/// }
///
/// let mut fadt = [0_u8; 116];
/// fadt[..5].copy_from_slice(b"FACP\x74");
/// fadt[48..54].copy_from_slice(&[0xb2, 0, 0, 0, 2, 3]);
/// fadt[64..66].copy_from_slice(&[0x04, 0x06]);
/// seal(&mut fadt);
///
/// let mut dsdt = [0_u8; 47];
/// dsdt[..5].copy_from_slice(b"DSDT\x2f");
/// // A list of 5 bytes with two entries, 5 and 0.
/// dsdt[36..47].copy_from_slice(b"\x08_S5_\x12\x05\x02\x0a\x05\x00");
/// seal(&mut dsdt);
///
/// let mut kinds = OffKinds::new();
/// kinds.read(&dsdt);
/// let off = Fadt::new(&fadt).unwrap().power_off(&kinds).unwrap();
/// assert_eq!((off.control_a, off.kind_a), (0x604, 5));
/// assert_eq!((off.control_b, off.kind_b), (0, 0));
/// assert_eq!((off.command, off.enable), (0xb2, 2));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fadt {
    /// The physical address of the DSDT. It can still be 0 or wrong.
    dsdt: PhysAddr,
    /// The first port, never 0.
    control_a: u16,
    /// The second port, or 0.
    control_b: u16,
    /// The port that hands the others over, or 0.
    command: u16,
    /// What to write there, or 0.
    enable: u8,
}

impl Fadt {
    /// The bit of the flags which says that the computer has no such ports.
    const REDUCED: u32 = 1 << 20;

    /// The highest port at which two bytes can be written.
    const LAST_CONTROL: u64 = 65_534;

    /// Reads the FADT. Returns `None` if it is damaged, or if the computer has no ports
    /// that the kernel could name.
    #[must_use]
    pub fn new(table: &[u8]) -> Option<Self> {
        let table = whole_table(table, FADT).ok()?;
        if u32_at(table, 112)? & Self::REDUCED != 0 {
            return None;
        }
        let control_a = Self::control(table, 64, 172)?;
        if control_a == 0 {
            return None;
        }
        let command = u32_at(table, 48)?;
        let [enable, disable] = bytes_at(table, 52)?;
        let (command, enable) = if command == 0 || (enable == 0 && disable == 0) {
            (0, 0)
        } else {
            (u16::try_from(command).ok()?, enable)
        };
        let dsdt = match u64_at(table, 140) {
            Some(address) if address != 0 => address,
            _ => u64::from(u32_at(table, 40)?),
        };
        Some(Self {
            dsdt: PhysAddr::new(dsdt),
            control_a,
            control_b: Self::control(table, 68, 184)?,
            command,
            enable,
        })
    }

    /// Returns a control port from its old or its extended place, or 0 if the table names
    /// none. Returns `None` if it is no port that the kernel could name.
    fn control(table: &[u8], old: usize, extended: usize) -> Option<u16> {
        let address = match u64_at(table, extended.checked_add(4)?) {
            Some(address) if address != 0 => {
                let [kind] = bytes_at(table, extended)?;
                if kind != 1 {
                    return None;
                }
                address
            }
            _ => u64::from(u32_at(table, old)?),
        };
        if address > Self::LAST_CONTROL {
            return None;
        }
        u16::try_from(address).ok()
    }

    /// Returns the physical address of the DSDT. It can be 0 or wrong.
    #[must_use]
    pub const fn dsdt(&self) -> PhysAddr {
        self.dsdt
    }

    /// Returns how to switch the computer off, or `None` if the tables do not say it
    /// clearly. `kinds` must have read the DSDT and every SSDT.
    #[must_use]
    pub fn power_off(&self, kinds: &OffKinds) -> Option<PowerOff> {
        if !kinds.has_dsdt {
            return None;
        }
        let kind_a = kinds.a.number()?;
        // Without a second port, it does not matter what the tables say about it.
        let kind_b = if self.control_b == 0 {
            0
        } else {
            kinds.b.number()?
        };
        Some(PowerOff {
            control_a: u64::from(self.control_a),
            kind_a: u64::from(kind_a),
            control_b: u64::from(self.control_b),
            kind_b: u64::from(kind_b),
            command: u64::from(self.command),
            enable: u64::from(self.enable),
        })
    }
}

/// What the definitions of `_S5_` say about one of the two ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OffKind {
    /// There is no definition yet.
    Unknown,
    /// All definitions say this number, 0 to 7.
    Is(u8),
    /// A definition has no usable number, or two of them differ.
    Unusable,
}

impl OffKind {
    /// Adds what another definition says. `None` stands for something unusable.
    fn add(&mut self, number: Option<u8>) {
        *self = match (*self, number) {
            (Self::Unknown, Some(number)) => Self::Is(number),
            (Self::Is(old), Some(number)) if old == number => Self::Is(old),
            _ => Self::Unusable,
        };
    }

    /// Returns the number, if there is exactly one.
    const fn number(self) -> Option<u8> {
        match self {
            Self::Is(number) => Some(number),
            Self::Unknown | Self::Unusable => None,
        }
    }
}

/// The numbers that mean "off", from the definitions of the name `_S5_` in the DSDT and in
/// every SSDT.
///
/// These tables are programs of the firmware. This only searches them for the bytes of such
/// a definition, and runs nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OffKinds {
    /// Whether a DSDT was read that is not damaged.
    has_dsdt: bool,
    /// The number for the first port.
    a: OffKind,
    /// The number for the second port.
    b: OffKind,
}

impl Default for OffKinds {
    fn default() -> Self {
        Self::new()
    }
}

impl OffKinds {
    /// The highest number that fits into the three bits for it.
    const LAST: u64 = 7;

    /// Starts without any definition.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            has_dsdt: false,
            a: OffKind::Unknown,
            b: OffKind::Unknown,
        }
    }

    /// Searches the DSDT or an SSDT for definitions. Ignores a table that is damaged or of
    /// another kind. Looks at each byte a fixed number of times at most.
    pub fn read(&mut self, table: &[u8]) {
        let signature = if is_dsdt(table) { DSDT } else { SSDT };
        let Ok(table) = whole_table(table, signature) else {
            return;
        };
        self.has_dsdt |= is_dsdt(table);
        let mut rest = table.get(HEADER..).unwrap_or(&[]);
        while let Some((_, next)) = rest.split_first() {
            if let Some(list) = definition(rest) {
                self.add(list);
            }
            rest = next;
        }
    }

    /// Adds a definition. `list` starts with the length of its list.
    fn add(&mut self, list: &[u8]) {
        let (a, b) = Self::kinds(list).unwrap_or((None, None));
        self.a.add(a);
        self.b.add(b);
    }

    /// Returns the numbers for both ports. The inner `None` stands for something other than
    /// a number from 0 to 7, and the outer one for a list that ends too early or is empty.
    fn kinds(list: &[u8]) -> Option<(Option<u8>, Option<u8>)> {
        let (count, entries) = inside_list(list)?.split_first()?;
        if *count == 0 {
            return None;
        }
        let (first, others) = plain_number(entries)?;
        if *count == 1 {
            let [a, b, ..] = first.to_le_bytes();
            return Some((Self::checked(u64::from(a)), Self::checked(u64::from(b))));
        }
        let second = match plain_number(others) {
            Some((number, _)) => Self::checked(number),
            None => None,
        };
        Some((Self::checked(first), second))
    }

    /// Returns a number if it is from 0 to 7.
    fn checked(number: u64) -> Option<u8> {
        if number > Self::LAST {
            return None;
        }
        u8::try_from(number).ok()
    }
}

/// Returns what follows if a definition of `_S5_` as a list starts here: the length of the
/// list, and all behind it.
fn definition(bytes: &[u8]) -> Option<&[u8]> {
    let rest = bytes.strip_prefix(&[0x08])?;
    // This character says that the name belongs to the top of the tree of names.
    let rest = rest.strip_prefix(&[0x5c]).unwrap_or(rest);
    rest.strip_prefix(b"_S5_\x12")
}

/// Returns what is in a list: how many entries it has, and the entries. `list` starts with
/// the length of the list, and can go on behind its end. If the table ends within the list,
/// the rest is missing. Returns `None` if the length makes no sense.
fn inside_list(list: &[u8]) -> Option<&[u8]> {
    let [first] = bytes_at(list, 0)?;
    // The two highest bits say how many bytes of the length follow. Then the first byte has
    // its 4 lowest bits. Otherwise, it has all 6. The length counts its own bytes too.
    let [b, c, d] = match first >> 6 {
        0 => [0, 0, 0],
        1 => [list.get(1).copied()?, 0, 0],
        2 => [list.get(1).copied()?, list.get(2).copied()?, 0],
        _ => bytes_at(list, 1)?,
    };
    let length = if first >> 6 == 0 {
        u32::from(first)
    } else {
        u32::from_le_bytes([b, c, d, 0]) << 4 | u32::from(first & 0xf)
    };
    let end = usize::try_from(length).ok()?.min(list.len());
    list.get(usize::from(first >> 6).checked_add(1)?..end)
}

/// Reads an entry of a list. Returns its number and what follows it, or `None` if it is
/// something else or ends too early.
fn plain_number(entry: &[u8]) -> Option<(u64, &[u8])> {
    let (kind, rest) = entry.split_first()?;
    let (number, size) = match kind {
        0x00 => (0, 0),
        0x01 => (1, 0),
        0x0a => (u64::from(*rest.first()?), 1),
        0x0b => (u64::from(u16_at(rest, 0)?), 2),
        0x0c => (u64::from(u32_at(rest, 0)?), 4),
        0x0e => (u64_at(rest, 0)?, 8),
        _ => return None,
    };
    Some((number, rest.get(size..)?))
}

/// Returns the address in entry `index` of the list, or `None` after the last one.
/// [`Root::check_list`] has checked the list. An address can still be 0 or wrong.
#[must_use]
pub fn list_entry(list: &[u8], is_wide: bool, index: usize) -> Option<PhysAddr> {
    let length = table_length(list).ok()?;
    let list = list.get(..length)?;
    let width = if is_wide { 8 } else { 4 };
    let at = HEADER.checked_add(index.checked_mul(width)?)?;
    let address = if is_wide {
        u64_at(list, at)?
    } else {
        u64::from(u32_at(list, at)?)
    };
    Some(PhysAddr::new(address))
}

/// Checks a table, and cuts off the bytes after its end.
pub(crate) fn whole_table(bytes: &[u8], signature: [u8; 4]) -> Result<&[u8], BootError> {
    if bytes_at(bytes, 0) != Some(signature) {
        return Err(BootError::WrongSignature);
    }
    let table = or_cut_short(bytes.get(..table_length(bytes)?))?;
    check_sum(table)?;
    Ok(table)
}

/// Returns the entry of the MADT that starts at `at`, or `None` at the end of the
/// table. Every entry has at least 2 bytes, so there are at most half as many as
/// bytes.
fn entry_at(table: &[u8], at: usize) -> Result<Option<&[u8]>, BootError> {
    if at >= table.len() {
        return Ok(None);
    }
    // The first byte is the kind, and the second one the length.
    let [_, length] = or_cut_short(bytes_at(table, at))?;
    if length < 2 {
        return Err(BootError::TableCutShort);
    }
    let end = at.saturating_add(usize::from(length));
    or_cut_short(table.get(at..end)).map(Some)
}

/// Where a line is and how it must be set up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    /// The number of the controller, as for [`Controllers::address`].
    pub controller: usize,
    /// The number of the line at this controller.
    pub pin: u8,
    /// Whether the line stays active until the device is served. Otherwise it
    /// reports a change.
    pub stays_active: bool,
    /// Whether a low voltage means active.
    pub active_low: bool,
}

/// An I/O APIC.
#[derive(Clone, Copy, Debug)]
struct Controller {
    /// The number by which other tables of the firmware name it.
    number: u8,
    /// Where its registers are.
    address: PhysAddr,
    /// The number of its first line, counted over all controllers.
    first: u32,
    /// How many lines it has. 0 until the kernel has read that from it.
    count: u8,
}

/// How a number is wired.
#[derive(Clone, Copy, Debug)]
struct Wire {
    /// The number of the line, counted over all controllers.
    line: u32,
    /// As in [`Line`].
    stays_active: bool,
    /// As in [`Line`].
    active_low: bool,
}

/// Up to 8 I/O APICs, and how the numbers 0 to 15 are wired.
///
/// # Examples
/// ```no_run
/// use kcore::acpi::Controllers;
///
/// # let table: &[u8] = &[];
/// let mut controllers = Controllers::new(table).unwrap();
/// let mut index = 0;
/// while let Some(address) = controllers.address(index) {
///     // Read from the controller at `address` how many lines it has.
///     controllers.set_lines(index, 24);
///     index += 1;
/// }
/// let sources = controllers.sources();
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Controllers {
    /// The controllers in the order of the table, followed by unused places.
    items: [Option<Controller>; Self::MAX],
    /// For each number from 0 to 15, what the table says about it.
    overrides: [Option<Wire>; 16],
    /// The lines below 128 that are for non-maskable interrupts, one bit for each.
    reserved: u128,
    /// The numbers from 0 to 15 whose override leads to such a line.
    lost: u16,
}

impl Controllers {
    /// The most controllers that the kernel can use.
    pub const MAX: usize = 8;

    /// Reads the MADT.
    ///
    /// # Errors
    /// - `WrongSignature` if this is not a MADT.
    /// - `TableCutShort` if the table, or an entry that matters, ends too early.
    /// - `TableTooLong` as [`table_length`], and `WrongChecksum` if it is damaged.
    /// - `WrongController` if the registers of a controller are at address 0 or not
    ///   at a multiple of 1 KiB, or if two controllers have the same registers or
    ///   the same first line.
    /// - `TooManyControllers` if there are more than 8, and `NoController` if there
    ///   is none.
    /// - `WrongWiring` if an entry about the numbers 0 to 15 describes a kind of line
    ///   that does not exist.
    pub fn new(table: &[u8]) -> Result<Self, BootError> {
        Self::read(whole_table(table, *b"APIC")?)
    }

    /// Reads the entries of a MADT whose header is right.
    fn read(table: &[u8]) -> Result<Self, BootError> {
        if table.len() < FIRST_ENTRY {
            return Err(BootError::TableCutShort);
        }
        let mut controllers = Self {
            items: [None; Self::MAX],
            overrides: [None; 16],
            reserved: 0,
            lost: 0,
        };
        let mut at = FIRST_ENTRY;
        while let Some(entry) = entry_at(table, at)? {
            controllers.add(entry)?;
            at = at.saturating_add(entry.len());
        }
        // These need all overrides, which can come later in the table.
        let mut at = FIRST_ENTRY;
        while let Some(entry) = entry_at(table, at)? {
            controllers.add_reserved(entry)?;
            at = at.saturating_add(entry.len());
        }
        if controllers.address(0).is_none() {
            return Err(BootError::NoController);
        }
        Ok(controllers)
    }

    /// Returns the address of the registers of controller `index`, or `None` after
    /// the last one. It is a multiple of 1 KiB, but not always of a whole Page.
    #[must_use]
    pub fn address(&self, index: usize) -> Option<PhysAddr> {
        Some(self.controller(index)?.address)
    }

    /// Returns the number that the firmware has given to controller `index`, or `None`
    /// after the last one. The IVRS names it by this number.
    ///
    /// Two controllers can have the same number, because nothing else in the kernel
    /// depends on it.
    #[must_use]
    pub fn number(&self, index: usize) -> Option<u8> {
        Some(self.controller(index)?.number)
    }

    /// Says how many lines a controller has. Until then it has none. Does nothing if
    /// there is no such controller.
    ///
    /// If two controllers then have a line with the same number, the one that comes
    /// first in the table gets it.
    pub fn set_lines(&mut self, index: usize, count: u8) {
        if let Some(Some(controller)) = self.items.get_mut(index) {
            controller.count = count;
        }
    }

    /// Returns where the line of an interrupt is, or `None` if it has none: it is a
    /// message or the timer, no controller has this line, the line is reserved, or it has
    /// another number.
    #[must_use]
    pub fn line(&self, interrupt: Interrupt) -> Option<Line> {
        if interrupt.is_message() || interrupt == Interrupt::TIMER {
            return None;
        }
        let wire = self.wire(u32::try_from(interrupt.get()).ok()?)?;
        let (controller, pin) = self.locate(wire.line)?;
        Some(Line {
            controller,
            pin,
            stays_active: wire.stays_active,
            active_low: wire.active_low,
        })
    }

    /// Returns the kind of source of every interrupt.
    #[must_use]
    pub fn sources(&self) -> [Source; Interrupt::COUNT] {
        let mut sources = [Source::Missing; Interrupt::COUNT];
        for (number, source) in (0..).zip(&mut sources) {
            if let Ok(interrupt) = Interrupt::new(number) {
                *source = self.source(interrupt);
            }
        }
        sources
    }

    /// Returns the kind of source of one interrupt.
    fn source(&self, interrupt: Interrupt) -> Source {
        if interrupt == Interrupt::TIMER {
            return Source::Timer;
        }
        if interrupt.is_message() {
            return Source::Message;
        }
        match self.line(interrupt) {
            None => Source::Missing,
            Some(line) if line.stays_active => Source::StaysActive,
            Some(_) => Source::Changes,
        }
    }

    /// Returns controller `index`, or `None` after the last one.
    fn controller(&self, index: usize) -> Option<Controller> {
        self.items.get(index).copied().flatten()
    }

    /// Returns the first controller that has a line, and the number of the line there.
    fn locate(&self, line: u32) -> Option<(usize, u8)> {
        let mut index = 0;
        while let Some(controller) = self.controller(index) {
            if let Some(pin) = line.checked_sub(controller.first)
                && pin < u32::from(controller.count)
            {
                return Some((index, u8::try_from(pin).ok()?));
            }
            index = index.saturating_add(1);
        }
        None
    }

    /// Returns how a number below 128 is wired, or `None` if it does not exist.
    ///
    /// An override wins. A line that an override names has no other number, not even
    /// its own.
    fn wire(&self, number: u32) -> Option<Wire> {
        let position = usize::try_from(number).ok()?;
        if let Some(Some(wire)) = self.overrides.get(position) {
            let is_lost = self.lost & bit_16(number) != 0;
            return if is_lost { None } else { Some(*wire) };
        }
        if self.is_named(number) || self.reserved & bit_128(number) != 0 {
            return None;
        }
        // The devices of the original PC report changes, and PCI devices do not.
        let is_pci = number >= FIRST_OTHER;
        Some(Wire {
            line: number,
            stays_active: is_pci,
            active_low: is_pci,
        })
    }

    /// Reports whether an override names this line.
    fn is_named(&self, line: u32) -> bool {
        let mut is_named = false;
        for wire in &self.overrides {
            is_named |= matches!(wire, Some(wire) if wire.line == line);
        }
        is_named
    }

    /// Adds what an entry says about a controller or one of the numbers 0 to 15.
    /// Ignores entries of other kinds, such as those about processors.
    fn add(&mut self, entry: &[u8]) -> Result<(), BootError> {
        match entry.first() {
            Some(1) => self.add_controller(entry),
            Some(2) => self.add_override(entry),
            _ => Ok(()),
        }
    }

    /// Notes the line of an entry about a non-maskable interrupt, so that it gets no
    /// number. Ignores entries of other kinds.
    fn add_reserved(&mut self, entry: &[u8]) -> Result<(), BootError> {
        if entry.first() != Some(&3) {
            return Ok(());
        }
        let line = or_cut_short(u32_at(entry, 4))?;
        self.reserved |= bit_128(line);
        for (number, wire) in (0..).zip(&self.overrides) {
            if wire.is_some_and(|wire| wire.line == line) {
                self.lost |= bit_16(number);
            }
        }
        Ok(())
    }

    /// Adds the I/O APIC that an entry describes.
    fn add_controller(&mut self, entry: &[u8]) -> Result<(), BootError> {
        let [number] = or_cut_short(bytes_at(entry, 2))?;
        let address = or_cut_short(u32_at(entry, 4))?;
        let first = or_cut_short(u32_at(entry, 8))?;
        let address = PhysAddr::new(u64::from(address));
        if address.raw() == 0 || !address.is_aligned(SizeBits::CONTROLLER) {
            return Err(BootError::WrongController);
        }
        for item in &mut self.items {
            match item {
                Some(other) if other.address == address || other.first == first => {
                    return Err(BootError::WrongController);
                }
                Some(_) => {}
                None => {
                    *item = Some(Controller {
                        number,
                        address,
                        first,
                        count: 0,
                    });
                    return Ok(());
                }
            }
        }
        Err(BootError::TooManyControllers)
    }

    /// Adds what an entry says about one of the numbers 0 to 15. If an earlier entry
    /// has the same number or names the same line, only that one counts. An entry
    /// about another number or another bus means nothing to the kernel, so it is no
    /// reason not to start.
    fn add_override(&mut self, entry: &[u8]) -> Result<(), BootError> {
        let [bus, number] = or_cut_short(bytes_at(entry, 2))?;
        let line = or_cut_short(u32_at(entry, 4))?;
        let flags = or_cut_short(u16_at(entry, 8))?;
        // Bus 0 is the one of the original PC. There are no others.
        if bus != 0 || usize::from(number) >= self.overrides.len() {
            return Ok(());
        }
        // 0 means "as usual on this bus", which is the same as 1 here.
        let active_low = match flags & 3 {
            0 | 1 => false,
            3 => true,
            _ => return Err(BootError::WrongWiring),
        };
        let stays_active = match (flags >> 2) & 3 {
            0 | 1 => false,
            3 => true,
            _ => return Err(BootError::WrongWiring),
        };
        let is_named = self.is_named(line);
        let Some(place) = self.overrides.get_mut(usize::from(number)) else {
            return Ok(());
        };
        if place.is_none() && !is_named {
            *place = Some(Wire {
                line,
                stays_active,
                active_low,
            });
        }
        Ok(())
    }
}

/// Returns the bit for a line, or 0 if it is above 127. Such a line can only have a
/// number through an override.
fn bit_128(line: u32) -> u128 {
    1_u128.checked_shl(line).unwrap_or(0)
}

/// Returns the bit for a number from 0 to 15.
fn bit_16(number: u32) -> u16 {
    1_u16.checked_shl(number).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    /// Changes byte `at` so that the first `len` bytes add up to 0.
    fn fix_sum(bytes: &mut [u8], at: usize, len: usize) {
        let sum = bytes[..len]
            .iter()
            .fold(0_u8, |sum, byte| sum.wrapping_add(*byte));
        bytes[at] = bytes[at].wrapping_sub(sum);
    }

    /// Builds a table with a header, whose bytes after it are `content`.
    fn table(signature: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let length = u32::try_from(HEADER + content.len()).unwrap();
        let mut table = std::vec![0x11; HEADER];
        table[..4].copy_from_slice(signature);
        table[4..8].copy_from_slice(&length.to_le_bytes());
        table.extend_from_slice(content);
        let len = table.len();
        fix_sum(&mut table, 9, len);
        table
    }

    /// Builds a MADT with these entries.
    fn madt(entries: &[&[u8]]) -> Vec<u8> {
        let mut content = std::vec![0, 0, 0xe0, 0xfe, 1, 0, 0, 0];
        for entry in entries {
            content.extend_from_slice(entry);
        }
        table(b"APIC", &content)
    }

    fn controller(address: u32, first: u32) -> [u8; 12] {
        let mut entry = [1, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        entry[4..8].copy_from_slice(&address.to_le_bytes());
        entry[8..].copy_from_slice(&first.to_le_bytes());
        entry
    }

    fn wiring(number: u8, line: u8, flags: u8) -> [u8; 10] {
        [2, 10, 0, number, line, 0, 0, 0, flags, 0]
    }

    fn reserved(line: u8) -> [u8; 8] {
        [3, 8, 0, 0, line, 0, 0, 0]
    }

    /// Reads a MADT whose controllers have 24 lines each.
    fn read(entries: &[&[u8]]) -> Controllers {
        let mut controllers = Controllers::new(&madt(entries)).unwrap();
        for index in 0..Controllers::MAX {
            controllers.set_lines(index, 24);
        }
        controllers
    }

    fn error(entries: &[&[u8]]) -> BootError {
        Controllers::new(&madt(entries)).unwrap_err()
    }

    /// Returns the controller and the pin of a number, and whether it stays active
    /// and is active low.
    fn line(controllers: &Controllers, number: u64) -> Option<(usize, u8, bool, bool)> {
        let line = controllers.line(Interrupt::new(number).unwrap())?;
        Some((
            line.controller,
            line.pin,
            line.stays_active,
            line.active_low,
        ))
    }

    /// What QEMU describes: a processor, a controller, and five numbers.
    fn qemu() -> Vec<u8> {
        madt(&[
            &[0, 8, 0, 0, 1, 0, 0, 0],
            &controller(0xfec0_0000, 0),
            &wiring(0, 2, 0),
            &wiring(5, 5, 0xd),
            &wiring(9, 9, 0xd),
            &wiring(10, 10, 0xd),
            &wiring(11, 11, 0xd),
            &[4, 6, 0xff, 0, 0, 1],
        ])
    }

    #[test]
    fn the_table_of_qemu() {
        let mut controllers = Controllers::new(&qemu()).unwrap();
        assert_eq!(controllers.address(0), Some(PhysAddr::new(0xfec0_0000)));
        assert_eq!(controllers.address(1), None);
        assert_eq!(line(&controllers, 1), None, "nobody has read the lines yet");
        controllers.set_lines(0, 24);
        controllers.set_lines(1, 24);
        controllers.set_lines(99, 24);
        assert_eq!(line(&controllers, 0), Some((0, 2, false, false)));
        assert_eq!(line(&controllers, 1), Some((0, 1, false, false)));
        assert_eq!(line(&controllers, 2), None);
        assert_eq!(line(&controllers, 9), Some((0, 9, true, false)));
        assert_eq!(line(&controllers, 15), Some((0, 15, false, false)));
        assert_eq!(line(&controllers, 16), Some((0, 16, true, true)));
        assert_eq!(line(&controllers, 23), Some((0, 23, true, true)));
        for number in [24, 127, 128, 175, 176] {
            assert_eq!(line(&controllers, number), None);
        }
        let sources = controllers.sources();
        for (number, source) in sources.into_iter().enumerate() {
            let expected = match number {
                2 | 24..128 => Source::Missing,
                5 | 9 | 10 | 11 | 16..24 => Source::StaysActive,
                0..16 => Source::Changes,
                128..176 => Source::Message,
                _ => Source::Timer,
            };
            assert_eq!(source, expected, "interrupt {number}");
        }
    }

    #[test]
    fn controllers_keep_the_numbers_of_the_firmware() {
        let (mut first, mut second) = (controller(0x1000, 0), controller(0x2000, 24));
        (first[2], second[2]) = (33, 34);
        let controllers = read(&[&first, &second]);
        assert_eq!(
            [0, 1, 2].map(|index| controllers.number(index)),
            [Some(33), Some(34), None]
        );
    }

    #[test]
    fn a_number_can_arrive_at_any_controller() {
        // The second one comes first in the numbers, and there is a hole.
        let controllers = read(&[
            &controller(0xfec0_1000, 40),
            &controller(0xfec0_0400, 0),
            &wiring(3, 45, 0xf),
        ]);
        assert_eq!(line(&controllers, 3), Some((0, 5, true, true)));
        assert_eq!(line(&controllers, 45), None);
        assert_eq!(line(&controllers, 23), Some((1, 23, true, true)));
        assert_eq!(line(&controllers, 39), None);
        assert_eq!(line(&controllers, 40), Some((0, 0, true, true)));
        assert_eq!(line(&controllers, 63), Some((0, 23, true, true)));
        assert_eq!(line(&controllers, 64), None);
    }

    #[test]
    fn a_line_that_two_controllers_claim_goes_to_the_first_one() {
        let controllers = read(&[&controller(0x1000, 10), &controller(0x2000, 0)]);
        assert_eq!(line(&controllers, 9), Some((1, 9, false, false)));
        assert_eq!(line(&controllers, 10), Some((0, 0, false, false)));
    }

    #[test]
    fn only_the_first_of_two_overrides_counts() {
        let controllers = read(&[
            &wiring(5, 9, 0xd),
            &wiring(7, 9, 0),
            &wiring(5, 6, 0),
            &controller(0x1000, 0),
        ]);
        assert_eq!(line(&controllers, 5), Some((0, 9, true, false)));
        assert_eq!(line(&controllers, 9), None);
        // As if the other two were not there.
        assert_eq!(line(&controllers, 7), Some((0, 7, false, false)));
        assert_eq!(line(&controllers, 6), Some((0, 6, false, false)));
    }

    #[test]
    fn two_numbers_can_change_places() {
        let controllers = read(&[&controller(0x1000, 0), &wiring(3, 4, 0), &wiring(4, 3, 0)]);
        assert_eq!(line(&controllers, 3), Some((0, 4, false, false)));
        assert_eq!(line(&controllers, 4), Some((0, 3, false, false)));
    }

    #[test]
    fn no_line_ever_has_two_numbers() {
        let mut numbers = crate::testing::Numbers(0x0dd0_1234_5678_9abd);
        for _ in 0..if cfg!(miri) { 2 } else { 200 } {
            let mut entries = std::vec![controller(0x1000, 0).to_vec()];
            for _ in 0..numbers.below(12) {
                let [number, line] = [16, 40].map(|end| u8::try_from(numbers.below(end)).unwrap());
                entries.push(if numbers.below(4) == 0 {
                    reserved(line).to_vec()
                } else {
                    wiring(number, line, 0).to_vec()
                });
            }
            let entries: Vec<&[u8]> = entries.iter().map(Vec::as_slice).collect();
            let controllers = read(&entries);
            let mut pins = [false; 24];
            for number in 0..177 {
                if let Some((_, pin, _, _)) = line(&controllers, number) {
                    let is_used = &mut pins[usize::from(pin)];
                    assert!(!*is_used, "two numbers for {pin} in {entries:?}");
                    *is_used = true;
                }
            }
        }
    }

    #[test]
    fn a_reserved_line_has_no_number() {
        let controllers = read(&[
            &reserved(20),
            &reserved(9),
            &reserved(200),
            &controller(0x1000, 0),
            &controller(0x2000, 190),
            &wiring(3, 9, 0),
            &wiring(4, 200, 0),
            &wiring(5, 201, 0),
        ]);
        for number in [20, 9, 3, 4] {
            assert_eq!(line(&controllers, number), None);
        }
        assert_eq!(line(&controllers, 5), Some((1, 11, false, false)));
        assert_eq!(line(&controllers, 21), Some((0, 21, true, true)));
    }

    #[test]
    fn controllers_that_make_no_sense_are_refused() {
        assert_eq!(error(&[]), BootError::NoController);
        assert_eq!(error(&[&wiring(0, 2, 0)]), BootError::NoController);
        let good = controller(0x1000, 0);
        for wrong in [
            controller(0, 24),
            controller(0x1200, 24),
            controller(0x1000, 24),
            controller(0x2000, 0),
        ] {
            assert_eq!(error(&[&good, &wrong]), BootError::WrongController);
        }
        let many: Vec<_> = (0..9).map(|n| controller(0x1000 + n * 0x400, n)).collect();
        let all: Vec<&[u8]> = many.iter().map(|entry| &entry[..]).collect();
        assert_eq!(read(&all[..8]).address(7), Some(PhysAddr::new(0x2c00)));
        assert_eq!(read(&all[..8]).address(8), None);
        assert_eq!(error(&all), BootError::TooManyControllers);
    }

    #[test]
    fn wiring_that_makes_no_sense_is_refused() {
        let good = controller(0x1000, 0);
        let mut other_bus = wiring(3, 3, 0);
        other_bus[2] = 1;
        for wrong in [wiring(3, 3, 2), wiring(3, 3, 8)] {
            assert_eq!(error(&[&good, &wrong]), BootError::WrongWiring);
        }
        // These are about something else, so number 3 keeps its own line.
        for other in [wiring(16, 5, 0xf), wiring(255, 5, 0xf), other_bus] {
            let mut controllers = Controllers::new(&madt(&[&good, &other])).unwrap();
            controllers.set_lines(0, 24);
            let line = controllers.line(Interrupt::new(3).unwrap()).unwrap();
            assert_eq!(
                (line.pin, line.stays_active, line.active_low),
                (3, false, false)
            );
        }
        // The four ways that exist, and bits that mean nothing.
        for (flags, stays_active, active_low) in [
            (0x05, false, false),
            (0x07, false, true),
            (0x0d, true, false),
            (0x0f, true, true),
            (0xf0, false, false),
        ] {
            let controllers = read(&[&good, &wiring(3, 3, flags)]);
            let expected = Some((0, 3, stays_active, active_low));
            assert_eq!(line(&controllers, 3), expected);
        }
    }

    #[test]
    fn entries_that_end_too_early_are_refused() {
        let good = controller(0x1000, 0);
        let entries: [&[u8]; 7] = [
            // A length of 0 or 1 would never lead to the next entry.
            &[9, 0],
            &[9, 1],
            // One byte is left, and an entry that is longer than the table.
            &[9],
            &[9, 4, 0],
            // Too short for their kinds.
            &[1, 11, 0, 0, 0, 0x20, 0, 0, 1, 0, 0],
            &[2, 9, 0, 3, 3, 0, 0, 0, 0],
            &[3, 7, 0, 0, 3, 0, 0],
        ];
        for entry in entries {
            assert_eq!(error(&[&good, entry]), BootError::TableCutShort);
        }
        // An unknown kind can have any length from 2 on.
        let _ = read(&[&[9, 2], &[200, 3, 1], &good]);
        assert_eq!(
            Controllers::new(&table(b"APIC", &[0; 7])).unwrap_err(),
            BootError::TableCutShort
        );
    }

    #[test]
    fn headers_are_checked() {
        let good = qemu();
        assert!(is_madt(&good) && !is_madt(&good[..3]) && !is_madt(b"XSDT"));
        assert_eq!(table_length(&good[..36]), Ok(good.len()));
        assert_eq!(table_length(&good[..35]), Err(BootError::TableCutShort));
        let with_length = |length: u32| {
            let mut table = good.clone();
            table[4..8].copy_from_slice(&length.to_le_bytes());
            table
        };
        for (length, error) in [
            (0, BootError::TableCutShort),
            (35, BootError::TableCutShort),
            ((16 << 20) + 1, BootError::TableTooLong),
            (u32::MAX, BootError::TableTooLong),
        ] {
            assert_eq!(table_length(&with_length(length)), Err(error));
            let read = Controllers::new(&with_length(length));
            assert_eq!(read.unwrap_err(), error);
        }
        assert_eq!(table_length(&with_length(16 << 20)), Ok(16 << 20));
        // More than there is, and one less, which changes the sum.
        let length = u32::try_from(good.len()).unwrap();
        let read = Controllers::new(&with_length(length + 1));
        assert_eq!(read.unwrap_err(), BootError::TableCutShort);
        let read = Controllers::new(&with_length(length - 1));
        assert_eq!(read.unwrap_err(), BootError::WrongChecksum);
        let read = Controllers::new(&table(b"XSDT", &good[36..]));
        assert_eq!(read.unwrap_err(), BootError::WrongSignature);
        // Bytes after the end do not matter.
        let mut longer = good;
        longer.extend_from_slice(&[9, 9, 9]);
        assert!(Controllers::new(&longer).is_ok());
    }

    #[test]
    fn damaged_tables_never_stop_the_kernel() {
        let good = qemu();
        for len in 0..good.len() {
            assert!(Controllers::new(&good[..len]).is_err());
        }
        let step = if cfg!(miri) { 29 } else { 1 };
        for at in (0..good.len()).step_by(step) {
            for value in (0..=255).step_by(step) {
                let mut bad = good.clone();
                bad[at] = value;
                let is_same = bad == good;
                assert_eq!(Controllers::new(&bad).is_ok(), is_same);
                // The same damage with a sum that is right.
                let len = bad.len();
                fix_sum(&mut bad, 9, len);
                if let Ok(mut controllers) = Controllers::new(&bad) {
                    controllers.set_lines(0, 255);
                    let _ = controllers.sources();
                }
            }
        }
    }

    /// Builds an RSDP with these addresses. Version 0 has no wide one.
    /// Builds an MCFG with these entries: address, group, first and last bus.
    fn mcfg(entries: &[(u64, u16, u8, u8)]) -> Vec<u8> {
        let mut content = std::vec![0; 8];
        for (address, group, first, last) in entries {
            content.extend_from_slice(&address.to_le_bytes());
            content.extend_from_slice(&group.to_le_bytes());
            content.extend_from_slice(&[*first, *last, 0, 0, 0, 0]);
        }
        table(b"MCFG", &content)
    }

    fn area(entries: &[(u64, u16, u8, u8)]) -> Option<(u64, u8, u16)> {
        let area = PciArea::new(&mcfg(entries))?;
        Some((area.address.raw(), area.first_bus, area.bus_count))
    }

    #[test]
    fn the_first_group_of_buses_counts() {
        // What QEMU describes.
        let qemu = (0xb000_0000, 0, 0, 255);
        assert_eq!(area(&[qemu]), Some((0xb000_0000, 0, 256)));
        let other = (0xc000_0000, 1, 0, 255);
        assert_eq!(area(&[other, qemu]), Some((0xb000_0000, 0, 256)));
        assert_eq!(area(&[other]), None);
        assert_eq!(area(&[]), None);
        // The address is that of bus 0, also if the first one is another.
        assert_eq!(
            area(&[(0xb000_0000, 0, 16, 31)]),
            Some((0xb100_0000, 16, 16))
        );
        assert_eq!(area(&[(0xb000_0000, 0, 7, 7)]), Some((0xb070_0000, 7, 1)));
    }

    #[test]
    fn other_groups_of_buses_are_noticed() {
        let first = (0xb000_0000, 0, 0, 255);
        let second = (0xc000_0000, 0x100, 0, 255);
        for (entries, expected) in [
            (&[][..], false),
            (&[first], false),
            (&[first, first], false),
            (&[first, second], true),
            (&[second], true),
        ] {
            assert_eq!(PciArea::has_other_groups(&mcfg(entries)), expected);
        }
        let mut damaged = mcfg(&[first, second]);
        damaged[45] ^= 1;
        assert!(!PciArea::has_other_groups(&damaged));
        assert!(!PciArea::has_other_groups(&qemu()));
    }

    #[test]
    fn an_impossible_area_counts_as_none() {
        for entry in [
            (0, 0, 0, 255),
            (0, 0, 1, 255),
            (0xb000_1000, 0, 0, 255),
            (0xb000_0000, 0, 9, 8),
            ((1 << 47) - (255 << 20), 0, 0, 255),
            (1 << 47, 0, 0, 0),
            (u64::MAX - 0xf_ffff, 0, 0, 255),
        ] {
            assert_eq!(area(&[entry]), None, "{entry:x?}");
        }
        let highest = ((1 << 47) - (256 << 20), 0, 0, 255);
        assert_eq!(area(&[highest]), Some((highest.0, 0, 256)));
    }

    #[test]
    fn a_damaged_mcfg_counts_as_none() {
        let good = mcfg(&[(0xb000_0000, 0, 0, 255)]);
        assert!(is_mcfg(&good) && !is_madt(&good));
        assert_eq!(PciArea::new(&qemu()), None);
        for length in 0..good.len() {
            assert_eq!(PciArea::new(&good[..length]), None);
        }
        let mut wrong = good;
        wrong[45] ^= 1;
        assert_eq!(PciArea::new(&wrong), None);
        // An entry that ends too early.
        let mut content = std::vec![0; 8];
        content.extend_from_slice(&0xb000_0000_u64.to_le_bytes());
        content.extend_from_slice(&[0, 0, 0]);
        assert_eq!(PciArea::new(&table(b"MCFG", &content)), None);
    }

    fn root(version: u8, narrow: u32, wide: u64) -> [u8; 36] {
        let mut root = [0x22; 36];
        root[..8].copy_from_slice(b"RSD PTR ");
        root[15] = version;
        root[16..20].copy_from_slice(&narrow.to_le_bytes());
        fix_sum(&mut root, 8, 20);
        if version >= 2 {
            root[20..24].copy_from_slice(&36_u32.to_le_bytes());
            root[24..32].copy_from_slice(&wide.to_le_bytes());
            fix_sum(&mut root, 32, 36);
        }
        root
    }

    #[test]
    fn the_root_says_where_the_list_is() {
        let list = |list, is_wide| {
            Ok(Root {
                list: PhysAddr::new(list),
                is_wide,
            })
        };
        assert_eq!(Root::new(&root(0, 0x5000, 0)), list(0x5000, false));
        assert_eq!(Root::new(&root(0, 0x5000, 0)[..20]), list(0x5000, false));
        let new = root(2, 0x5000, 1 << 40);
        assert_eq!(Root::new(&new), list(1 << 40, true));
        assert_eq!(Root::new(&root(2, 0x5000, 0)), list(0x5000, false));
        for version in [0, 2] {
            let nowhere = Root::new(&root(version, 0, 0));
            assert_eq!(nowhere, Err(BootError::NoTableList));
        }
        assert_eq!(Root::new(&new[..35]), Err(BootError::TableCutShort));
        assert_eq!(Root::new(&new[..19]), Err(BootError::TableCutShort));
        assert_eq!(Root::new(&new[..7]), Err(BootError::WrongSignature));
        for length in [35, 37] {
            let mut wrong = new;
            wrong[20] = length;
            assert_eq!(Root::new(&wrong), Err(BootError::TableCutShort));
        }
        // Each of the two sums is checked.
        for at in [9, 33] {
            let mut wrong = new;
            wrong[at] ^= 1;
            assert_eq!(Root::new(&wrong), Err(BootError::WrongChecksum));
        }
    }

    #[test]
    fn a_list_ends_with_its_table() {
        let content = [0, 0x10, 0, 0, 1, 0, 0, 0, 0, 0x20, 0, 0, 0, 0, 0, 0, 7, 7];
        for (signature, is_wide, expected) in [
            (b"XSDT", true, &[0x1_0000_1000, 0x2000][..]),
            (b"RSDT", false, &[0x1000, 1, 0x2000, 0][..]),
        ] {
            let mut list = table(signature, &content);
            let root = Root {
                list: PhysAddr::new(0),
                is_wide,
            };
            let other = Root {
                is_wide: !is_wide,
                ..root
            };
            assert_eq!(root.check_list(&list), Ok(()));
            assert_eq!(other.check_list(&list), Err(BootError::WrongSignature));
            // What comes after the table is not part of it.
            list.extend_from_slice(&[7; 16]);
            for (index, address) in expected.iter().enumerate() {
                let entry = list_entry(&list, is_wide, index);
                assert_eq!(entry, Some(PhysAddr::new(*address)));
            }
            for index in [expected.len(), usize::MAX / 8, usize::MAX] {
                assert_eq!(list_entry(&list, is_wide, index), None);
            }
            assert_eq!(list_entry(&list[..40], is_wide, 0), None);
            list[40] ^= 1;
            assert_eq!(root.check_list(&list), Err(BootError::WrongChecksum));
        }
    }

    /// Builds a FADT of `len` bytes with these numbers of 4 bytes at these places.
    fn fadt(len: usize, fields: &[(usize, u32)]) -> Vec<u8> {
        let mut content = std::vec![0; len - HEADER];
        for (place, value) in fields {
            content[place - HEADER..][..4].copy_from_slice(&value.to_le_bytes());
        }
        table(b"FACP", &content)
    }

    /// Reads tables with these contents, the first as DSDT.
    fn kinds(contents: &[&[u8]]) -> OffKinds {
        let mut kinds = OffKinds::new();
        for (index, content) in contents.iter().enumerate() {
            let signature = if index == 0 { b"DSDT" } else { b"SSDT" };
            kinds.read(&table(signature, content));
        }
        kinds
    }

    /// Returns both numbers if a computer with this many ports can be switched off.
    fn off(ports: u32, contents: &[&[u8]]) -> Option<(u64, u64)> {
        let second = if ports == 2 { 0x704 } else { 0 };
        let fadt = Fadt::new(&fadt(116, &[(64, 0x604), (68, second)])).unwrap();
        let off = fadt.power_off(&kinds(contents))?;
        Some((off.kind_a, off.kind_b))
    }

    #[test]
    fn extended_places_count_if_they_are_there_and_not_0() {
        let old = [(40, 0x1000), (64, 0x604), (68, 0x704)];
        let read = Fadt::new(&fadt(244, &old)).unwrap();
        assert_eq!((read.control_a, read.control_b), (0x604, 0x704));
        assert_eq!(read.dsdt(), PhysAddr::new(0x1000));

        let extended = [
            (140, 0x2000),
            (172, 1),
            (176, 0x804),
            (184, 1),
            (188, 0x904),
        ];
        let both = [&old[..], &extended].concat();
        let read = Fadt::new(&fadt(244, &both)).unwrap();
        assert_eq!((read.control_a, read.control_b), (0x804, 0x904));
        assert_eq!(read.dsdt(), PhysAddr::new(0x2000));

        // Kind 0 is memory, and not ports.
        for (place, address) in [(172, 0x604), (184, 0x704)] {
            let memory = [&old[..], &[(place, 0), (place + 4, address)]].concat();
            assert_eq!(Fadt::new(&fadt(244, &memory)), None);
        }
    }

    #[test]
    fn a_fadt_without_usable_ports_is_refused() {
        let ports = |a, b, command, flags| {
            let fields = [(64, a), (68, b), (48, command), (52, 2), (112, flags)];
            Fadt::new(&fadt(116, &fields)).is_some()
        };
        assert!(ports(0xfffe, 0xfffe, 0xffff, !(1 << 20)));
        assert!(!ports(0, 0x704, 0, 0));
        assert!(!ports(0xffff, 0, 0, 0));
        assert!(!ports(0x604, 0xffff, 0, 0));
        assert!(!ports(0x604, 0, 0x1_0000, 0));
        assert!(!ports(0x604, 0, 0, 1 << 20));
        assert_eq!(Fadt::new(&fadt(115, &[(64, 0x604)])), None);
        let mut damaged = fadt(116, &[(64, 0x604)]);
        damaged[70] ^= 1;
        assert_eq!(Fadt::new(&damaged), None);
    }

    #[test]
    fn definitions_are_found_and_compared() {
        let good = b"\x08_S5_\x12\x06\x04\x0a\x05\x0a\x03\x00\x00";
        assert_eq!(off(1, &[good]), Some((5, 0)));
        assert_eq!(off(2, &[good]), Some((5, 3)));
        assert_eq!(off(2, &[good, good, b"other"]), Some((5, 3)));
        // With the character for the top, a length of 2 bytes, and wide numbers.
        let wide = b"..\x08\\_S5_\x12\x40\x01\x02\x0b\x05\x00\x0e\x03\0\0\0\0\0\0\0";
        assert_eq!(off(2, &[wide, good]), Some((5, 3)));
        // One number holds both.
        let one = b"\x08_S5_\x12\x07\x01\x0c\x05\x03\x09\x09";
        assert_eq!(off(2, &[one]), Some((5, 3)));

        assert_eq!(off(1, &[]), None);
        assert_eq!(off(1, &[b"_S5_\x12\x06\x02\x01\x01"]), None);
        assert_eq!(off(1, &[good, b"\x08_S5_\x12\x04\x02\x01\x01"]), None);
        // Without a second port, only the first number counts.
        let other = b"\x08_S5_\x12\x06\x02\x0a\x05\x0a\x04";
        assert_eq!(off(1, &[good, other]), Some((5, 0)));
        assert_eq!(off(2, &[good, other]), None);
        assert_eq!(off(1, &[b"\x08_S5_\x12\x04\x02\x0a\x08\x00"]), None);
        assert_eq!(off(1, &[b"\x08_S5_\x12\x02\x00\x00\x00"]), None);
        // The second entry counts only with a second port.
        for end in [&b"\xff"[..], b"\x0a\x08", b"\x0b\x01", b""] {
            let list = [&b"\x08_S5_\x12\x09\x02\x01"[..], end].concat();
            assert_eq!(off(1, &[&list]), Some((1, 0)));
            assert_eq!(off(2, &[&list]), None);
        }
    }

    #[test]
    fn entries_must_lie_in_the_list_by_its_own_length() {
        // Two entries need 6 bytes with a length of one byte, and the first alone needs 4.
        for (length, one_port, two_ports) in [
            (0, None, None),
            (1, None, None),
            (3, None, None),
            (4, Some((5, 0)), None),
            (5, Some((5, 0)), None),
            (6, Some((5, 0)), Some((5, 3))),
            (63, Some((5, 0)), Some((5, 3))),
        ] {
            let list = [&b"\x08_S5_\x12"[..], &[length], b"\x02\x0a\x05\x0a\x03"].concat();
            assert_eq!(off(1, &[&list]), one_port, "length {length}");
            assert_eq!(off(2, &[&list]), two_ports, "length {length}");
        }
        // The same with longer lengths, whose first byte holds the lowest 4 bits.
        for (length, usable) in [
            (&[0x47, 0][..], true),
            (&[0x46, 0], false),
            (&[0x40, 1], true),
            (&[0x88, 0, 0], true),
            (&[0x87, 0, 0], false),
            (&[0xc9, 0, 0, 0], true),
            (&[0xc8, 0, 0, 0], false),
            (&[0xc0, 0, 0, 1], true),
        ] {
            let list = [b"\x08_S5_\x12", length, b"\x02\x0a\x05\x0a\x03"].concat();
            assert_eq!(off(2, &[&list]).is_some(), usable, "length {length:x?}");
        }
    }

    #[test]
    fn the_dsdt_must_be_there_and_a_damaged_ssdt_is_left_out() {
        let fadt = Fadt::new(&fadt(116, &[(64, 0x604)])).unwrap();
        let list = b"\x08_S5_\x12\x04\x02\x01\x01";
        let mut kinds = OffKinds::new();
        kinds.read(&table(b"SSDT", list));
        assert_eq!(fadt.power_off(&kinds), None);
        let mut damaged = table(b"SSDT", b"\x08_S5_\x12\x03\x02\x00\x00");
        damaged[20] ^= 1;
        kinds.read(&damaged);
        kinds.read(&table(b"DSDT", b""));
        assert_eq!(fadt.power_off(&kinds).unwrap().kind_a, 1);
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Returns some of the bytes, from the first one on.
    fn any_part(bytes: &[u8]) -> &[u8] {
        bytes.get(..kani::any()).unwrap_or(bytes)
    }

    /// Returns any wire that an entry can describe.
    fn any_wire() -> Option<Wire> {
        kani::any::<bool>().then(|| Wire {
            line: kani::any(),
            stays_active: kani::any(),
            active_low: kani::any(),
        })
    }

    /// Returns any controller.
    fn any_controller() -> Option<Controller> {
        kani::any::<bool>().then(|| Controller {
            number: kani::any(),
            address: PhysAddr::new(kani::any()),
            first: kani::any(),
            count: kani::any(),
        })
    }

    /// Returns controllers in any state, also in many that no table leads to. Two of
    /// the places for overrides can be in use.
    fn any_controllers() -> Controllers {
        let mut overrides = [None; 16];
        overrides[3] = any_wire();
        overrides[15] = any_wire();
        Controllers {
            items: core::array::from_fn(|_| any_controller()),
            overrides,
            reserved: kani::any(),
            lost: kani::any(),
        }
    }

    /// Reading a MADT repeats two steps: finding the next entry, and adding what it
    /// says. This is the first one. It cannot panic, wherever in the table that is. The
    /// next entry starts further on, but not after the end.
    ///
    /// The next two proofs are about the second step. So reading a table never panics
    /// and always ends, however many entries it has.
    #[kani::proof]
    fn any_step_through_a_madt_makes_progress() {
        let table: [u8; 16] = kani::any();
        let (table, at) = (any_part(&table), kani::any());
        if let Ok(Some(entry)) = entry_at(table, at) {
            assert!(entry.len() >= 2);
            assert!(at < table.len() && entry.len() <= table.len() - at);
        }
    }

    /// Adding an entry never panics, whatever it says and whatever was read before.
    #[kani::proof]
    #[kani::unwind(17)]
    fn any_entry_of_a_madt_can_be_added() {
        let entry: [u8; 16] = kani::any();
        drop(any_controllers().add(any_part(&entry)));
    }

    /// The same for the second time through the table, which looks for reserved lines.
    #[kani::proof]
    #[kani::unwind(17)]
    fn any_reserved_line_can_be_added() {
        let entry: [u8; 16] = kani::any();
        drop(any_controllers().add_reserved(any_part(&entry)));
    }

    /// Whatever the table said, no two numbers have the same line. This needs two
    /// overrides to name different lines, which `add_override` ensures.
    #[kani::proof]
    #[kani::unwind(17)]
    fn a_line_has_one_number() {
        let controllers = any_controllers();
        if let (Some(a), Some(b)) = (controllers.overrides[3], controllers.overrides[15]) {
            // TRUST: `add_override` leaves out a line that has an override already.
            kani::assume(a.line != b.line);
        }
        let (one, other): (u32, u32) = (kani::any(), kani::any());
        if one != other
            && let (Some(a), Some(b)) = (controllers.wire(one), controllers.wire(other))
        {
            assert!(a.line != b.line);
        }
    }

    /// A line is at a controller that exists, below the number of its lines. Two
    /// lines never share a place.
    #[kani::proof]
    #[kani::unwind(10)]
    fn a_line_has_its_own_place() {
        let controllers = any_controllers();
        let (one, other): (u32, u32) = (kani::any(), kani::any());
        if let Some((index, pin)) = controllers.locate(one) {
            let controller = controllers.controller(index);
            assert!(controller.is_some_and(|controller| pin < controller.count));
            assert!(one == other || controllers.locate(other) != Some((index, pin)));
        }
    }

    /// Checking the header and the sum of any small table never panics, and the
    /// result is not longer than the table.
    #[kani::proof]
    #[kani::unwind(42)]
    fn any_small_table_can_be_checked() {
        let table: [u8; 40] = kani::any();
        let table = any_part(&table);
        if let Ok(whole) = whole_table(table, kani::any()) {
            assert!(whole.len() >= HEADER && whole.len() <= table.len());
        }
    }

    /// Whatever an entry of the MCFG says, an area that is accepted lies in the addresses
    /// that a program can use, and starts with a whole bus.
    #[kani::proof]
    fn any_pci_area_is_possible() {
        let (first, last) = (kani::any(), kani::any());
        if let Some(area) = PciArea::checked(kani::any(), first, last) {
            assert!(area.first_bus == first && area.bus_count >= 1 && area.bus_count <= 256);
            assert!(area.address.raw().is_multiple_of(BUS_SIZE));
            let size = u64::from(area.bus_count) * BUS_SIZE;
            assert!(area.address.raw() + size <= HIGHEST_ADDRESS);
        }
    }

    /// Reading any RSDP never panics, and never leads to address 0.
    #[kani::proof]
    #[kani::unwind(42)]
    fn any_root_can_be_read() {
        let bytes: [u8; 40] = kani::any();
        if let Ok(root) = Root::new(any_part(&bytes)) {
            assert!(root.list.raw() != 0);
        }
    }

    /// Asking a small list for any entry never panics.
    #[kani::proof]
    fn any_entry_of_a_list_can_be_read() {
        let list: [u8; HEADER + 20] = kani::any();
        let list = any_part(&list);
        let index: usize = kani::any();
        if list_entry(list, kani::any(), index).is_some() {
            assert!(index < 5);
        }
    }
}
