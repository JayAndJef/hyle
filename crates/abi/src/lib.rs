//! What the kernel and userspace programs agree on: the numbers of calls and
//! errors, slot names, and the boot information.
//!
//! `docs/spec/abi.md` specifies all of it.
//!
#![no_std]
#![forbid(unsafe_code)]

/// The numbers of the calls, as a program puts them into `rax`.
pub mod number {
    /// Turns part of an Untyped into new objects.
    pub const RETYPE: u64 = 1;
    /// Makes a second capability for the same object.
    pub const COPY: u64 = 2;
    /// Moves a capability to another slot.
    pub const MOVE: u64 = 3;
    /// Empties a slot.
    pub const DELETE: u64 = 4;
    /// Deletes everything made from a capability.
    pub const REVOKE: u64 = 5;
    /// Makes a Page visible in an address space.
    pub const MAP_PAGE: u64 = 6;
    /// Adds a PageTable to an address space.
    pub const MAP_TABLE: u64 = 7;
    /// Removes the mapping of a Page or PageTable.
    pub const UNMAP: u64 = 8;
    /// Gives a Thread its CapTable, its AddressSpace or the Endpoint for its faults.
    pub const ATTACH: u64 = 9;
    /// Prepares a Stopped Thread to run from an address.
    pub const SET_REGISTERS: u64 = 10;
    /// Changes the priority of a Thread.
    pub const SET_PRIORITY: u64 = 11;
    /// Makes a Stopped Thread Ready.
    pub const START: u64 = 12;
    /// Makes a Thread Stopped.
    pub const STOP: u64 = 13;
    /// Lets the next Thread of the same priority run.
    pub const YIELD: u64 = 14;
    /// Sends a message and waits until somebody has received it.
    pub const SEND: u64 = 15;
    /// Sends a message and waits for the answer.
    pub const CALL: u64 = 16;
    /// Waits for a message.
    pub const RECV: u64 = 17;
    /// Answers a message.
    pub const REPLY: u64 = 18;
    /// Answers a message and waits for the next one.
    pub const REPLY_RECV: u64 = 19;
    /// Sets bits in a Notification.
    pub const SIGNAL: u64 = 20;
    /// Waits until bits are set in a Notification.
    pub const WAIT: u64 = 21;
    /// Makes a capability for a part of a range of interrupts, ports, shares or places.
    pub const NARROW: u64 = 22;
    /// Connects an interrupt with a Notification.
    pub const BIND: u64 = 23;
    /// Says that a driver has served the device behind an interrupt.
    pub const ACKNOWLEDGE: u64 = 24;
    /// Lets a device send an interrupt as a message, and returns what it must write.
    pub const MESSAGE_OF: u64 = 25;
    /// Reads from an I/O port.
    pub const PORT_IN: u64 = 26;
    /// Writes to an I/O port.
    pub const PORT_OUT: u64 = 27;
    /// Asks for one signal from the timer after some time.
    pub const SET_TIMER: u64 = 28;
    /// Gives a share of the processor's time its amount.
    pub const SET_SHARE: u64 = 29;
    /// Lets a Thread use a share.
    pub const USE_SHARE: u64 = 30;
    /// Returns how much time the Threads of a share have used.
    pub const TIME_USED: u64 = 31;
    /// Lets a device use a DeviceSpace.
    pub const CONNECT_DEVICE: u64 = 32;
    /// Marks a Thread as untrusted.
    pub const DISTRUST: u64 = 33;
    /// Sends one byte to the serial port. Only in kernels with the feature `testing`.
    pub const DEBUG_WRITE: u64 = 0xd000;
    /// Ends QEMU and reports a result. Only in kernels with the feature `testing`.
    pub const DEBUG_EXIT: u64 = 0xd001;
    /// Returns how often the processor has forgotten its guesses, and how often its
    /// buffers were cleared. Only in kernels with the feature `testing`.
    pub const DEBUG_FORGOTTEN: u64 = 0xd002;
}

/// The numbers of object types, as the `type` argument of `retype`.
pub mod object {
    /// Free RAM.
    pub const UNTYPED: u64 = 0;
    /// An array of slots.
    pub const CAP_TABLE: u64 = 1;
    /// Something that runs code.
    pub const THREAD: u64 = 2;
    /// A meeting point for messages.
    pub const ENDPOINT: u64 = 3;
    /// A record of signals.
    pub const NOTIFICATION: u64 = 4;
    /// A record of who waits for an answer.
    pub const REPLY: u64 = 5;
    /// Part of the map from addresses to Pages.
    pub const PAGE_TABLE: u64 = 6;
    /// 4 KiB of RAM for a program to use.
    pub const PAGE: u64 = 7;
    /// The top of the map from addresses to Pages.
    pub const ADDRESS_SPACE: u64 = 8;
    /// The same for the addresses that a device uses.
    pub const DEVICE_SPACE: u64 = 9;
}

/// A bit of the `access` argument of `map_page`, beside the three in [`rights`]. The
/// processor may collect writes to this Page. Only for device memory.
pub const COMBINE: u64 = 8;

/// The bits of the `rights` argument of `copy` and of the `access` argument of
/// `map_page`.
pub mod rights {
    /// Receive, wait or read.
    pub const READ: u64 = 1;
    /// Send, signal or write.
    pub const WRITE: u64 = 2;
    /// Send capabilities, or execute.
    pub const EXTRA: u64 = 4;
}

/// The label of a message that the kernel sends about a fault.
pub const FAULT: u64 = 0xfa17;

/// The bits of the register that says what has arrived. The others are 0 and may get
/// a meaning later.
pub mod arrived {
    /// A capability is in the slot that the receiver has named.
    pub const CAPABILITY: u64 = 1;
    /// This is a signal, and not a message. The bits of the Notification are where
    /// the badge would be.
    pub const SIGNAL: u64 = 2;
}

/// A slot as a program names it: `table:index`.
///
/// # Examples
/// ```
/// use abi::SlotName;
///
/// let name = SlotName::new(8, 5);
/// assert_eq!(name.raw(), 0x0000_0008_0000_0005);
/// assert_eq!(SlotName::own(5).raw(), 5);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotName(u64);

impl SlotName {
    /// Names slot `index` of the table in slot `table` of the caller's own table.
    #[must_use]
    pub const fn new(table: u32, index: u32) -> Self {
        // Both fit, because each half has 32 bits.
        Self(((table as u64) << 32) | index as u64)
    }

    /// Names slot `index` of the caller's own table.
    #[must_use]
    pub const fn own(index: u32) -> Self {
        Self::new(0, index)
    }

    /// Reads a name from a register.
    #[must_use]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the number to put into a register.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }

    /// Returns the slot that holds the table, or 0 for the caller's own table.
    #[must_use]
    pub const fn table(self) -> u64 {
        self.0 >> 32
    }

    /// Returns the slot in that table.
    #[must_use]
    pub const fn index(self) -> u64 {
        self.0 & 0xffff_ffff
    }
}

/// An Untyped in the boot information, of RAM or of device memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct UntypedBlock {
    /// Its physical address.
    pub start: u64,
    /// Its size as a power of two.
    pub size: u64,
}

/// Where the pixels of the screen are, and how a pixel is made up. Everything is 0 if
/// there is no screen.
///
/// Each pixel is one number, in which every colour has some of the bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Screen {
    /// The physical address of the first pixel, at the top left. It need not be at the
    /// start of a Page.
    pub address: u64,
    /// How many pixels there are in a row.
    pub width: u64,
    /// How many rows there are.
    pub height: u64,
    /// How many bytes there are from the start of one row to the start of the next.
    pub row_size: u64,
    /// The size of a pixel.
    pub bits_per_pixel: u64,
    /// The position of the lowest bit of red.
    pub red_shift: u64,
    /// How many bits red has.
    pub red_size: u64,
    /// The position of the lowest bit of green.
    pub green_shift: u64,
    /// How many bits green has.
    pub green_size: u64,
    /// The position of the lowest bit of blue.
    pub blue_shift: u64,
    /// How many bits blue has.
    pub blue_size: u64,
}

/// Where the firmware has put the settings of all PCI devices: 1 MiB for each bus. All
/// fields are 0 if it does not say it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct PciArea {
    /// The physical address of the settings of the first bus, a multiple of 1 MiB.
    pub address: u64,
    /// The number of the first bus.
    pub first_bus: u64,
    /// How many buses there are, 1 to 256.
    pub bus_count: u64,
}

/// How to switch the computer off: which numbers go to which I/O ports. All fields are 0 if
/// the kernel does not know it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct PowerOff {
    /// The first port. It has 16 bits.
    pub control_a: u64,
    /// The number that means "off" there, 0 to 7. It goes into bits 10 to 12.
    pub kind_a: u64,
    /// A second port, or 0 if there is none.
    pub control_b: u64,
    /// The number that means "off" at the second port.
    pub kind_b: u64,
    /// The port that hands the others over from the firmware to the system, or 0 if nothing
    /// needs to be handed over. It has 8 bits.
    pub command: u64,
    /// The number to write there for that.
    pub enable: u64,
}

/// What the kernel tells the first program about its capabilities and the computer. It
/// lies at the start of two Pages, whose address is in `rdi` when the program starts.
/// The rest of them is 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct BootInfo {
    /// Always [`BootInfo::MAGIC`].
    pub magic: u64,
    /// The last valid index of the program's CapTable.
    pub slots: u64,
    /// How many Untypeds of RAM there are.
    pub untyped_count: u64,
    /// How many Untypeds of device memory there are.
    pub device_count: u64,
    /// The physical address of the firmware's root table (RSDP), or 0.
    pub firmware: u64,
    /// The address of the archive in the program's memory, or 0 if there is none.
    pub archive: u64,
    /// The size of the archive in bytes, or 0.
    pub archive_size: u64,
    /// How often the counter that `rdtsc` reads counts in one second. Never 0.
    pub clock_rate: u64,
    /// 1 if the processor promises that this counter always runs at the same speed,
    /// otherwise 0.
    pub clock_is_steady: u64,
    /// Whose IOMMUs limit what devices can reach: 0 none, 1 those of AMD, 2 those of
    /// Intel.
    pub iommu: u64,
    /// 1 if the kernel can protect others from untrusted programs, otherwise 0.
    pub protection: u64,
    /// Where the settings of the PCI devices are.
    pub pci: PciArea,
    /// The screen.
    pub screen: Screen,
    /// How to switch the computer off.
    pub power_off: PowerOff,
    /// The number of the disk from which Hyle has started, as its GPT has it: 16 bytes, with the
    /// first one lowest. Both words are 0 if nobody knows it.
    pub boot_disk: [u64; 2],
    /// How many bytes of `text` are used.
    pub text_size: u64,
    /// Each Untyped of RAM, largest first. The first is in slot
    /// [`BootInfo::FIRST_UNTYPED`], and the others follow.
    pub untyped: [UntypedBlock; Self::MAX_UNTYPED],
    /// Each Untyped of device memory. They are in the slots after those of RAM.
    pub devices: [UntypedBlock; Self::MAX_DEVICES],
    /// The last lines that the kernel has written, each with the character 10 after it.
    pub text: [u8; Self::TEXT],
}

impl BootInfo {
    /// "hyle" and the version of this layout.
    pub const MAGIC: u64 = 0x6879_6c65_0000_0009;
    /// The size of the Pages that hold it, in bytes.
    pub const SPACE: usize = 2 * 4096;
    /// The slot with the capability for the program's own CapTable.
    pub const TABLE: u32 = 1;
    /// The slot with the capability for the program's Thread.
    pub const THREAD: u32 = 2;
    /// The slot with the capability for its AddressSpace.
    pub const ADDRESS_SPACE: u32 = 3;
    /// The slot with the capability for all interrupts.
    pub const INTERRUPTS: u32 = 4;
    /// The slot with the capability for all I/O ports.
    pub const PORTS: u32 = 5;
    /// The slot with the capability for all shares of the processor's time.
    pub const SHARES: u32 = 6;
    /// The slot with the capability for the places of all devices.
    pub const DEVICES: u32 = 7;
    /// The slot with the largest Untyped of RAM.
    pub const FIRST_UNTYPED: u32 = 8;
    /// The most Untypeds of RAM that fit into the list.
    pub const MAX_UNTYPED: usize = 200;
    /// The most Untypeds of device memory that fit into the list.
    pub const MAX_DEVICES: usize = 150;
    /// How many bytes of text fit.
    pub const TEXT: usize = 2048;
}

/// What the first program puts into `rax` before a wrong instruction, if other registers
/// hold the reason why it stops: "hylestop".
pub const LAST_WORDS: u64 = 0x6879_6c65_7374_6f70;

/// How many characters such a reason has at most. They are in `rdi`, `rsi`, `rdx`, `r8`,
/// `r9`, `r10`, `r12`, `r13`, `r14` and `r15`, with the first one in the lowest byte of
/// `rdi`.
pub const LAST_WORDS_LENGTH: usize = 80;

/// Why the kernel refused a system call.
///
/// A call that returns one of these has changed nothing a program can observe.
/// The exceptions are:
/// - `revoke` can stop with part of its work done.
/// - `retype` can empty dying objects before it fails.
/// - `call` with [`Error::NoReply`] has delivered its message.
/// - `reply_recv` with [`Error::Cancelled`] has sent its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum Error {
    /// There is no call with this number.
    InvalidCall = 1,
    /// A slot index is 0 or past the end of its table.
    InvalidSlot,
    /// A slot that must hold a capability is empty.
    EmptySlot,
    /// A slot that must be empty holds a capability.
    SlotInUse,
    /// The capability is for a different kind of object than the call needs.
    WrongKind,
    /// There is no object type with this number.
    InvalidType,
    /// The size is not allowed for this object type.
    InvalidSize,
    /// The number of objects is 0 or more than 256.
    InvalidCount,
    /// The new objects do not fit in the Untyped.
    NotEnoughRam,
    /// Device memory cannot be used in this way.
    DeviceMemory,
    /// This kind of capability cannot be copied.
    CannotCopy,
    /// A badge was given for a capability that already has one, or that cannot
    /// have one.
    InvalidBadge,
    /// Programs cannot use this address, or it is not a multiple of 4,096.
    InvalidAddress,
    /// The access lacks Read, has an unknown bit, or asks for a right that the
    /// capability lacks.
    InvalidAccess,
    /// The capability is mapped already.
    AlreadyMapped,
    /// Something is mapped at this address already.
    AddressInUse,
    /// A PageTable is missing on the way to this address.
    NoPageTable,
    /// Something is still mapped in the PageTable.
    TableNotEmpty,
    /// The priority is above 63 or above the caller's own.
    InvalidPriority,
    /// The Thread must be Stopped for this.
    NotStopped,
    /// The Thread has no CapTable or no AddressSpace.
    NotConfigured,
    /// The capability lacks the right that the call needs.
    MissingRight,
    /// The Reply is connected to a caller, or another Thread waits to receive
    /// with it.
    ReplyInUse,
    /// No Thread waits for the answer of this Reply.
    NoCaller,
    /// The wait has ended early. Nothing was received.
    Cancelled,
    /// The message has arrived, but no answer will come.
    NoReply,
    /// A number is not in the range that the capability names.
    OutOfRange,
    /// The computer has no such interrupt, or it cannot be used in this way.
    InvalidInterrupt,
    /// Another Thread waits for signals of this Notification, in a way that excludes
    /// this call.
    NotificationInUse,
    /// A share cannot be more than 1,000 thousandths.
    InvalidAmount,
    /// The kernel uses no IOMMU, so nothing limits devices.
    NoIommu,
    /// The device is not connected with a DeviceSpace.
    NotConnected,
    /// Nobody can connect the device at this place.
    InvalidDevice,
    /// 64 other devices are connected.
    TooManyDevices,
    /// The kernel cannot protect others from untrusted programs on this processor.
    NoProtection,
}

impl Error {
    /// Every error, in the order of their numbers.
    pub const ALL: [Self; 35] = [
        Self::InvalidCall,
        Self::InvalidSlot,
        Self::EmptySlot,
        Self::SlotInUse,
        Self::WrongKind,
        Self::InvalidType,
        Self::InvalidSize,
        Self::InvalidCount,
        Self::NotEnoughRam,
        Self::DeviceMemory,
        Self::CannotCopy,
        Self::InvalidBadge,
        Self::InvalidAddress,
        Self::InvalidAccess,
        Self::AlreadyMapped,
        Self::AddressInUse,
        Self::NoPageTable,
        Self::TableNotEmpty,
        Self::InvalidPriority,
        Self::NotStopped,
        Self::NotConfigured,
        Self::MissingRight,
        Self::ReplyInUse,
        Self::NoCaller,
        Self::Cancelled,
        Self::NoReply,
        Self::OutOfRange,
        Self::InvalidInterrupt,
        Self::NotificationInUse,
        Self::InvalidAmount,
        Self::NoIommu,
        Self::NotConnected,
        Self::InvalidDevice,
        Self::TooManyDevices,
        Self::NoProtection,
    ];

    /// Returns the number that the kernel puts into `rax`.
    #[must_use]
    pub const fn number(self) -> u64 {
        self as u64
    }

    /// Undoes [`Error::number`]. Returns `None` for 0, which means success, and
    /// for unknown numbers.
    #[must_use]
    pub fn from_number(number: u64) -> Option<Self> {
        Self::ALL.into_iter().find(|error| error.number() == number)
    }
}

/// Checked here, because programs may be compiled apart from the kernel.
const _: () = assert!(size_of::<BootInfo>() <= BootInfo::SPACE);

#[cfg(test)]
mod tests {
    use core::mem::offset_of;

    use super::*;

    #[test]
    fn the_boot_information_lies_as_in_the_specification() {
        let offsets = [
            offset_of!(BootInfo, magic),
            offset_of!(BootInfo, slots),
            offset_of!(BootInfo, untyped_count),
            offset_of!(BootInfo, device_count),
            offset_of!(BootInfo, firmware),
            offset_of!(BootInfo, archive),
            offset_of!(BootInfo, archive_size),
            offset_of!(BootInfo, clock_rate),
            offset_of!(BootInfo, clock_is_steady),
            offset_of!(BootInfo, iommu),
            offset_of!(BootInfo, protection),
            offset_of!(BootInfo, pci.address),
            offset_of!(BootInfo, pci.first_bus),
            offset_of!(BootInfo, pci.bus_count),
            offset_of!(BootInfo, screen.address),
            offset_of!(BootInfo, screen.width),
            offset_of!(BootInfo, screen.height),
            offset_of!(BootInfo, screen.row_size),
            offset_of!(BootInfo, screen.bits_per_pixel),
            offset_of!(BootInfo, screen.red_shift),
            offset_of!(BootInfo, screen.red_size),
            offset_of!(BootInfo, screen.green_shift),
            offset_of!(BootInfo, screen.green_size),
            offset_of!(BootInfo, screen.blue_shift),
            offset_of!(BootInfo, screen.blue_size),
            offset_of!(BootInfo, power_off.control_a),
            offset_of!(BootInfo, power_off.kind_a),
            offset_of!(BootInfo, power_off.control_b),
            offset_of!(BootInfo, power_off.kind_b),
            offset_of!(BootInfo, power_off.command),
            offset_of!(BootInfo, power_off.enable),
            offset_of!(BootInfo, boot_disk),
            offset_of!(BootInfo, boot_disk) + size_of::<u64>(),
            offset_of!(BootInfo, text_size),
            offset_of!(BootInfo, untyped),
        ];
        // Every field before the lists is one number.
        for (position, offset) in offsets.into_iter().enumerate() {
            assert_eq!(offset, position * 8, "field {position}");
        }
        assert_eq!(offset_of!(UntypedBlock, start), 0);
        assert_eq!(offset_of!(UntypedBlock, size), 8);
        assert_eq!(offset_of!(BootInfo, untyped), 272);
        assert_eq!(offset_of!(BootInfo, devices), 272 + 200 * 16);
        assert_eq!(offset_of!(BootInfo, text), 272 + 350 * 16);
        assert_eq!(size_of::<BootInfo>(), 7920);
        assert_eq!(BootInfo::MAGIC, 0x6879_6c65_0000_0009);
        assert_eq!(BootInfo::MAGIC.to_be_bytes()[..4], *b"hyle");
        assert_eq!(LAST_WORDS.to_be_bytes(), *b"hylestop");
    }

    #[test]
    fn errors_are_numbered_as_in_the_specification() {
        for (position, error) in Error::ALL.into_iter().enumerate() {
            assert_eq!(error.number(), position as u64 + 1);
            assert_eq!(Error::from_number(error.number()), Some(error));
        }
        assert_eq!(Error::from_number(0), None);
        assert_eq!(Error::from_number(36), None);
    }

    #[test]
    fn slot_names_keep_both_halves() {
        let name = SlotName::new(u32::MAX, 7);
        assert_eq!((name.table(), name.index()), (0xffff_ffff, 7));
        assert_eq!(SlotName::from_raw(name.raw()), name);
    }
}
