//! What a hostile device can do, and what it cannot. The device is `edu`, because it copies
//! between RAM and a buffer of its own, and the test chooses each address.
//!
//! Nothing here sees the serial port. So `cargo xtask qemu --iommu` compares what the kernel
//! has printed with the lines of this module.

use core::fmt;

use abi::{BootInfo, Error, SlotName, object, rights};
use ktest::kernel;
use ktest::say;

use crate::devices::{self, Edu, INTERRUPTS, PLACES, PORTS};
use crate::kit::{Kit, SPACE};

/// The number of the timer.
const TIMER: u64 = 176;
/// The bit that it sets.
const TIME_IS_OVER: u64 = 1 << 2;

/// Two numbers for messages.
const FIRST: u64 = 130;
/// See [`FIRST`].
const SECOND: u64 = 131;
/// The bit that the first one sets.
const HAS_FIRST: u64 = 1 << 0;
/// The bit that the second one sets.
const HAS_SECOND: u64 = 1 << 1;

/// A place on the second bus, where QEMU has no device. Many more follow it.
const NOBODY: u64 = 0x100;

/// The place of the bridge between the processor and the first bus. It exists in every
/// computer with QEMU's IOMMU of Intel, and does nothing by itself.
const HOST_BRIDGE: u64 = 0;

/// Where the device finds its Page. This is never the physical address.
const HERE: u64 = 0x1000_0000;

/// What a Page holds before the device writes to it.
const BEFORE: u32 = 0x1111_1111;
/// What the device writes, after [`Test::load`].
const LOADED: u32 = 0x2222_2222;
/// What the device must never read.
const SECRET: u32 = 0x3333_3333;

/// What a device may do with a Page.
const BOTH: u64 = rights::READ | rights::WRITE;

/// What limits the devices of this computer. The last line of `ktest` says it, and `xtask`
/// checks that it is what the computer has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Nothing.
    None,
    /// An IOMMU of AMD.
    Amd,
    /// One of Intel. QEMU's table names each device behind it, and nobody can connect another
    /// place.
    Intel,
    /// One of Intel that cannot force the accesses of devices through the processor's caches.
    /// Behind it, nobody can connect a device.
    RefusesAll,
}

impl Kind {
    /// Finds out what it is.
    pub fn of(info: &BootInfo) -> Self {
        match info.iommu {
            0 => Self::None,
            1 => Self::Amd,
            2 => match kernel::connect_device(PLACES, Edu::device() << 3, 0) {
                Ok(()) => Self::Intel,
                Err(Error::InvalidDevice) => Self::RefusesAll,
                Err(error) => panic!("no connection to end: {error:?}"),
            },
            other => panic!("the kernel says that the IOMMU is of kind {other}"),
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::None => "without an IOMMU",
            Self::Amd => "with an IOMMU of AMD",
            Self::Intel => "with an IOMMU of Intel",
            Self::RefusesAll => "with an IOMMU of Intel that refuses all devices",
        })
    }
}

/// Runs all tests of this module that this computer allows.
pub fn run(info: &BootInfo) {
    let kind = Kind::of(info);
    if kind == Kind::None {
        without_iommu();
        return;
    }
    let mut test = Test::new(info, kind);
    if kind == Kind::RefusesAll {
        test.all_refused();
        test.blocked_from_the_start(info);
        test.lines_go_on();
        test.flood();
        test.finish(info);
        return;
    }
    test.refused();
    if kind == Kind::Amd {
        test.sixty_four_devices();
    }
    test.blocked_from_the_start(info);
    test.mapped();
    test.everything_ends_it();
    test.another_space();
    test.messages();
    test.lines_go_on();
    test.flood();
    test.finish(info);
}

/// Without an IOMMU, nobody can connect a device, and messages need no connection.
fn without_iommu() {
    let mut kit = Kit::new();
    wrong_arguments(&mut kit);
    let space = kit.object(object::DEVICE_SPACE, 0);
    for space in [0, space.raw()] {
        let result = kernel::connect_device(PLACES, NOBODY, space);
        assert_eq!(result, Err(Error::NoIommu));
    }
    let message = |place| kernel::message_of(INTERRUPTS, FIRST, PLACES, place);
    assert!(message(0).is_ok());
    // The kernel does not look at the place.
    assert_eq!(message(0), message(65_535));
    kit.finish();
}

/// Mistakes that are the same with and without an IOMMU.
fn wrong_arguments(kit: &mut Kit) {
    let connect = |devices, place| kernel::connect_device(devices, place, 0);
    assert_eq!(connect(kit.slot(), 0), Err(Error::EmptySlot));
    assert_eq!(connect(PORTS, 0), Err(Error::WrongKind));
    assert_eq!(connect(PLACES, 65_536), Err(Error::OutOfRange));
    let few = kit.slot();
    assert_eq!(kernel::narrow(PLACES, few, NOBODY, 2), Ok(()));
    assert_eq!(connect(few, NOBODY + 2), Err(Error::OutOfRange));
    let message = |devices, place| kernel::message_of(INTERRUPTS, FIRST, devices, place);
    assert_eq!(message(PORTS, 0), Err(Error::WrongKind));
    assert_eq!(message(few, NOBODY - 1), Err(Error::OutOfRange));
    // It comes from no Untyped, so `Kit::finish` would leave it there.
    assert_eq!(kernel::delete(few), Ok(()));
}

/// A DeviceSpace with one Page at [`HERE`].
struct Mapping {
    /// The DeviceSpace.
    space: SlotName,
    /// The capability that is mapped there.
    page: SlotName,
    /// The PageTables, the highest one first.
    tables: [SlotName; 3],
}

/// What all tests here use.
struct Test {
    /// What limits the devices.
    kind: Kind,
    /// Makes the objects.
    kit: Kit,
    /// The device.
    edu: Edu,
    /// A Page of RAM. The mappings for the device are copies of it.
    page: SlotName,
    /// Where this program has mapped it.
    ram: *mut u32,
    /// The Notification for the timer and for both numbers.
    signals: SlotName,
}

impl Test {
    /// Finds the device, and prepares a Page and the signals.
    fn new(info: &BootInfo, kind: Kind) -> Self {
        let mut kit = Kit::new();
        // The first object, so that `blocked_from_the_start` knows where it is.
        let (page, ram) = kit.page();
        let edu = Edu::find(&mut kit, info);
        let signals = kit.object(object::NOTIFICATION, 0);
        for (number, bit) in [
            (TIMER, TIME_IS_OVER),
            (FIRST, HAS_FIRST),
            (SECOND, HAS_SECOND),
        ] {
            let one = kit.slot();
            assert_eq!(kernel::copy(signals, one, rights::WRITE, bit), Ok(()));
            assert_eq!(kernel::bind(INTERRUPTS, number, one.raw()), Ok(()));
        }
        Self {
            kind,
            kit,
            edu,
            page,
            ram: ram as *mut u32,
            signals,
        }
    }

    /// Takes everything back.
    fn finish(self, info: &BootInfo) {
        for number in [TIMER, FIRST, SECOND] {
            assert_eq!(kernel::bind(INTERRUPTS, number, 0), Ok(()));
        }
        devices::end_device_pages(info);
        self.kit.finish();
    }

    /// Waits this long, and returns which numbers have signalled meanwhile. The processor
    /// sleeps, because no other Thread runs.
    fn sleep(&self, milliseconds: u64) -> u64 {
        let time = milliseconds * 1_000_000;
        assert_eq!(kernel::set_timer(INTERRUPTS, TIMER, time), Ok(()));
        let mut all = 0;
        while all & TIME_IS_OVER == 0 {
            all |= kernel::wait(self.signals).unwrap_or_else(devices::fail);
        }
        for (number, bit) in [(FIRST, HAS_FIRST), (SECOND, HAS_SECOND)] {
            if all & bit != 0 {
                assert_eq!(kernel::acknowledge(INTERRUPTS, number), Ok(()));
            }
        }
        all & !TIME_IS_OVER
    }

    /// Connects `edu` with a DeviceSpace, or with none.
    fn connect(&self, space: Option<SlotName>) {
        let space = space.map_or(0, SlotName::raw);
        let result = kernel::connect_device(PLACES, self.edu.place(), space);
        assert_eq!(result, Ok(()));
    }

    /// Returns the place of another device that can be connected.
    fn other(&self) -> u64 {
        if self.kind == Kind::Amd {
            NOBODY
        } else {
            HOST_BRIDGE
        }
    }

    /// Makes a DeviceSpace that maps the Page.
    fn mapping(&mut self, access: u64) -> Mapping {
        let space = self.kit.object(object::DEVICE_SPACE, 0);
        let tables = [(); 3].map(|()| {
            let table = self.kit.object(object::PAGE_TABLE, 0);
            assert_eq!(kernel::map_table(table, space, HERE), Ok(()));
            table
        });
        let page = self.kit.slot();
        assert_eq!(kernel::copy(self.page, page, BOTH, 0), Ok(()));
        assert_eq!(kernel::map_page(page, space, HERE, access), Ok(()));
        Mapping {
            space,
            page,
            tables,
        }
    }

    /// Changes the Page.
    fn set(&self, value: u32) {
        // SAFETY: `new` has mapped the Page there for good. No reference to it exists.
        unsafe { self.ram.write_volatile(value) };
    }

    /// Lets the device write four bytes, and reports whether the Page holds this value then.
    fn arrives_as(&self, address: u64, value: u32) -> bool {
        self.set(BEFORE);
        self.write(address, 4);
        // SAFETY: as in `set`.
        unsafe { self.ram.read_volatile() == value }
    }

    /// Lets the device write four bytes, and reports whether they arrive in the Page.
    fn arrives(&self, address: u64) -> bool {
        self.set(BEFORE);
        self.write(address, 4);
        // SAFETY: as in `set`.
        let found = unsafe { self.ram.read_volatile() };
        assert!(found == BEFORE || found == LOADED, "{found:#x} in the Page");
        found == LOADED
    }

    /// Lets the device write its buffer to an address.
    fn write(&self, address: u64, len: u64) {
        // SAFETY: the kernel uses an IOMMU. So the device reaches at most the Page, to which
        // no reference exists.
        unsafe { self.edu.copy_to(address, len) };
    }

    /// Lets the device read the Page into its buffer.
    fn read(&self) {
        // SAFETY: as in `write`.
        unsafe { self.edu.copy_from(HERE, 4) };
    }

    /// Makes sure that the device writes [`LOADED`] from now on. This needs a mapping.
    fn load(&self) {
        self.set(LOADED);
        self.read();
    }

    /// Mistakes give the specified errors.
    fn refused(&mut self) {
        wrong_arguments(&mut self.kit);
        let connect = |place, space| kernel::connect_device(PLACES, place, space);
        let empty = self.kit.slot().raw();
        let other = self.other();
        assert_eq!(connect(other, empty), Err(Error::EmptySlot));
        assert_eq!(connect(other, SPACE.raw()), Err(Error::WrongKind));
        // That there is no connection to end is no mistake.
        assert_eq!(connect(other, 0), Ok(()));

        let space = self.kit.object(object::DEVICE_SPACE, 0).raw();
        // Class 8 and subclass 6 are IOMMUs. Only one of AMD is a device itself.
        let iommu = (0..32).find(|device| devices::pci_read(*device, 8) >> 16 == 0x0806);
        assert_eq!(iommu.is_some(), self.kind == Kind::Amd, "the IOMMU itself");
        // QEMU's tables say that the interrupt controller sends from the place 00:14.0, or
        // with an IOMMU of Intel, from ff:00.0.
        let controller = if self.kind == Kind::Amd {
            0x14 << 3
        } else {
            0xff00
        };
        // Nothing would limit a device that appears where the table names none. The kernel looks
        // at the place first, and so also with an empty slot.
        let unlimited = [NOBODY, 0xff00, 0xffff, self.edu.place() | 1];
        let refused = [iommu.unwrap_or(controller >> 3) << 3, controller];
        let unlimited = unlimited.iter().filter(|_| self.kind == Kind::Intel);
        for place in refused.iter().chain(unlimited) {
            for space in [0, space, empty] {
                let result = connect(*place, space);
                assert_eq!(result, Err(Error::InvalidDevice), "{place:#x}");
            }
        }
        let message = kernel::message_of(INTERRUPTS, FIRST, PLACES, self.edu.place());
        assert_eq!(message, Err(Error::NotConnected));
    }

    /// Nobody can connect any device, and so no device can send messages.
    fn all_refused(&mut self) {
        wrong_arguments(&mut self.kit);
        let space = self.kit.object(object::DEVICE_SPACE, 0).raw();
        for place in [0, self.edu.place(), NOBODY, 0xff00, 0xffff] {
            for space in [0, space] {
                let result = kernel::connect_device(PLACES, place, space);
                assert_eq!(result, Err(Error::InvalidDevice), "{place:#x}");
            }
            let message = kernel::message_of(INTERRUPTS, FIRST, PLACES, place);
            assert_eq!(message, Err(Error::NotConnected), "{place:#x}");
        }
        say!("ktest: no device can be connected");
    }

    /// 64 devices can be connected at once, and `revoke` ends all of the connections.
    fn sixty_four_devices(&mut self) {
        let space = self.kit.object(object::DEVICE_SPACE, 0);
        let connect = |place| kernel::connect_device(PLACES, place, space.raw());
        for _ in 0..2 {
            for place in NOBODY..NOBODY + 64 {
                assert_eq!(connect(place), Ok(()));
            }
            assert_eq!(connect(NOBODY + 64), Err(Error::TooManyDevices));
            // This one is connected already.
            assert_eq!(connect(NOBODY + 63), Ok(()));
            assert_eq!(kernel::revoke(space), Ok(()));
        }
    }

    /// Nobody has connected the device yet. So it cannot use the physical address of a Page.
    fn blocked_from_the_start(&self, info: &BootInfo) {
        // `new` has made the Page first, and the last test has emptied this Untyped. So the
        // Page lies at its start.
        let address = info.untyped[0].start;
        let place = self.edu.place();
        let device = place >> 3;
        // An IOMMU of AMD does not say what the device wanted.
        let wanted = if self.kind == Kind::Amd {
            "access"
        } else {
            "write"
        };
        say!("ktest: expect blocked: device 00:{device:02x}.0 {wanted} {address:#x}");
        assert!(!self.arrives(address), "a device is not blocked");
    }

    /// The device reaches what is mapped for it, and only in the way that the mapping allows.
    fn mapped(&mut self) {
        let space = self.kit.object(object::DEVICE_SPACE, 0);
        self.connect(Some(space));
        assert!(!self.arrives(HERE), "nothing is mapped");

        let Mapping { space, page, .. } = self.mapping(BOTH);
        self.connect(Some(space));
        self.load();
        assert!(self.arrives(HERE));
        assert!(!self.arrives(HERE + 4096), "this Page is not mapped");
        assert!(!self.arrives(HERE | 1 << 39), "the IOMMU ignores a bit");

        // Only for reading: the device gets what is there, and changes nothing.
        let access = |access| {
            assert_eq!(kernel::unmap(page), Ok(()));
            assert_eq!(kernel::map_page(page, space, HERE, access), Ok(()));
        };
        access(rights::READ);
        self.load();
        assert!(!self.arrives(HERE), "the Page can only be read");

        // As for programs, there is no mapping only for writing.
        assert_eq!(kernel::unmap(page), Ok(()));
        let only_write = kernel::map_page(page, space, HERE, rights::WRITE);
        assert_eq!(only_write, Err(Error::InvalidAccess));

        // Nothing is mapped now, so the device does not learn the secret.
        self.set(SECRET);
        self.read();
        assert_eq!(kernel::map_page(page, space, HERE, BOTH), Ok(()));
        assert!(!self.arrives_as(HERE, SECRET), "the device has read it");

        access(BOTH);
        self.load();
        assert!(self.arrives(HERE));
        self.connect(None);
        say!("ktest: edu reaches only what is mapped for it");
    }

    /// Every way to take back a part of the mapping stops the device at once.
    fn everything_ends_it(&mut self) {
        /// Takes something back.
        type End = fn(&Test, &Mapping) -> Result<(), Error>;
        let ways: [(&str, End); 7] = [
            ("unmap a Page", |_, mapping| kernel::unmap(mapping.page)),
            ("delete a Page", |_, mapping| kernel::delete(mapping.page)),
            ("revoke a Page", |test, _| kernel::revoke(test.page)),
            ("unmap a PageTable", |_, mapping| {
                kernel::unmap(mapping.tables[2])
            }),
            ("delete a PageTable", |_, mapping| {
                kernel::delete(mapping.tables[1])
            }),
            ("revoke the DeviceSpace", |_, mapping| {
                kernel::revoke(mapping.space)
            }),
            ("connect with none", |test, _| {
                kernel::connect_device(PLACES, test.edu.place(), 0)
            }),
        ];
        for (name, end) in ways {
            let mapping = self.mapping(BOTH);
            self.connect(Some(mapping.space));
            assert!(self.arrives(HERE), "before: {name}");
            assert_eq!(end(self, &mapping), Ok(()), "{name}");
            assert!(!self.arrives(HERE), "after: {name}");
        }
        say!("ktest: {} ways to stop edu", ways.len());
    }

    /// The last DeviceSpace counts.
    fn another_space(&mut self) {
        let empty = self.kit.object(object::DEVICE_SPACE, 0);
        let mapping = self.mapping(BOTH);
        for _ in 0..2 {
            self.connect(Some(mapping.space));
            assert!(self.arrives(HERE), "the DeviceSpace with the Page");
            self.connect(Some(empty));
            assert!(!self.arrives(HERE), "the empty DeviceSpace");
        }
        // The kernel keeps a capability of its own, so this ends nothing.
        self.connect(Some(mapping.space));
        assert_eq!(kernel::delete(mapping.space), Ok(()));
        assert!(self.arrives(HERE), "a deleted capability");
        self.connect(None);
    }

    /// Gives a number to the device at a place. Returns the address and the value.
    fn give(number: u64, place: u64) -> (u64, u64) {
        kernel::message_of(INTERRUPTS, number, PLACES, place).unwrap_or_else(devices::fail)
    }

    /// Lets the device send this value as its message, and returns which numbers have
    /// signalled.
    fn send(&self, address: u64, value: u64) -> u64 {
        self.edu.use_messages(address, value);
        self.edu.raise(1);
        let signals = self.sleep(20);
        self.edu.clear(1);
        signals
    }

    /// The device can send only the interrupts that were given to it, whatever it writes.
    fn messages(&mut self) {
        let place = self.edu.place();
        let space = self.kit.object(object::DEVICE_SPACE, 0);
        self.connect(Some(space));
        let (address, value) = Self::give(FIRST, place);
        assert_eq!(self.send(address, value), HAS_FIRST);
        if self.kind == Kind::Intel {
            // One of Intel also reports interrupts. The lines about all accesses before must
            // be out, or there could be no room for this one.
            assert_eq!(self.sleep(2_500), 0);
            let device = place >> 3;
            say!("ktest: expect blocked: device 00:{device:02x}.0 interrupt");
        }
        // The next value belongs to the next number.
        assert_eq!(self.send(address, value + 1), 0, "never given to anybody");
        let other = self.other();
        let connected = kernel::connect_device(PLACES, other, space.raw());
        assert_eq!(connected, Ok(()));
        assert_eq!(Self::give(SECOND, other), (address, value + 1));
        assert_eq!(self.send(address, value + 1), 0, "given to somebody else");
        // Without an IOMMU, a device writes the vector. That of the first number is 194.
        assert_eq!(self.send(address, 194), 0, "a vector");
        if self.kind == Kind::Intel {
            // The table of the IOMMU is for all devices together, and has 256 entries.
            assert_eq!(self.send(address, 255), 0, "the last entry");
            assert_eq!(self.send(address, 256), 0, "behind the table");
        }

        assert_eq!(Self::give(SECOND, place), (address, value + 1));
        assert_eq!(self.send(address, value + 1), HAS_SECOND);
        assert_eq!(Self::give(FIRST, other), (address, value));
        assert_eq!(self.send(address, value), 0, "taken away");
        assert_eq!(Self::give(FIRST, place), (address, value));
        assert_eq!(self.send(address, value), HAS_FIRST);

        // Another DeviceSpace changes nothing about the numbers, but no connection does.
        let other = self.kit.object(object::DEVICE_SPACE, 0);
        self.connect(Some(other));
        assert_eq!(self.send(address, value), HAS_FIRST);
        self.connect(None);
        assert_eq!(self.send(address, value), 0, "not connected");
        self.connect(Some(other));
        assert_eq!(self.send(address, value), 0, "connected again");
        Self::give(FIRST, place);
        assert_eq!(self.send(address, value), HAS_FIRST);
        assert_eq!(kernel::revoke(other), Ok(()));
        assert_eq!(self.send(address, value), 0, "revoked");
        self.edu.use_line();
        say!("ktest: edu sends only the messages that it may send");
    }

    /// The line of a device works although the device is not connected, more than once.
    fn lines_go_on(&mut self) {
        let line = devices::find_line(&mut self.kit, &self.edu);
        let notification = self.kit.object(object::NOTIFICATION, 0);
        assert_eq!(kernel::bind(INTERRUPTS, line, notification.raw()), Ok(()));
        devices::serve_some(&self.edu, notification, line);
        assert_eq!(kernel::bind(INTERRUPTS, line, 0), Ok(()));
    }

    /// Many blocked accesses at once do not fill the serial port.
    fn flood(&self) {
        // The lines about all accesses before must be out.
        assert_eq!(self.sleep(2_500), 0);
        say!("ktest: many blocked accesses");
        self.write(HERE, 800);
        // The kernel must wake up by itself to write the last line.
        assert_eq!(self.sleep(1_500), 0);
        say!("ktest: end of the blocked accesses");
    }
}
