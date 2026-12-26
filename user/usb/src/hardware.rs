//! What the driver needs from outside. The program has the real things, and a test imitations,
//! which can lie.
//!
//! RAM that the controller can use is not here. The driver gets it with
//! [`device_pages`](runtime::root::Root::device_pages), and an imitation finds it with the
//! function of the same name of the stand-in for the root program.

use core::fmt;

use protocol::Failure;
use protocol::memory::DeviceAddress;
use protocol::pci::Setting;
use protocol::{Error, usb_devices};

/// One of the two servers for devices. `docs/spec/usb-devices.md` says which one gets a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    /// The one that looks for a stick with `/home`. The driver asks it first, and only if it has
    /// the setting `disks`.
    Disks,
    /// The one for `/usb`.
    Devices,
}

impl Service {
    /// Both, in the order in which a device is offered to them.
    pub const ALL: [Self; 2] = [Self::Disks, Self::Devices];

    /// Returns the name under which the root program knows it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Disks => usb_devices::DISKS_SERVICE,
            Self::Devices => usb_devices::SERVICE,
        }
    }
}

/// The controller, the time, the log, the keyboard server, and the servers for devices.
///
/// No function here may wait for a device. Every one of them returns soon.
pub trait Hardware {
    /// A Page of registers that is mapped.
    type Page: Page + fmt::Debug;

    /// Reads the settings of the controller, as [`pci`](protocol::pci::Request::ReadSetting) does.
    /// Returns `None` if `pci` does not answer or refuses.
    fn setting(&mut self, setting: Setting) -> Option<u32>;

    /// Maps one Page of registers at this physical address, a multiple of 4,096. Returns `None` if
    /// the driver may not use it. The driver never asks for the same Page twice, after it has got
    /// it.
    fn map(&mut self, address: DeviceAddress) -> Option<Self::Page>;

    /// Returns to which address the controller must write which value to send this interrupt, as
    /// [`interrupt_message`](runtime::root::Root::interrupt_message) does.
    ///
    /// # Errors
    /// Those of the root program.
    fn message(&mut self, interrupt: u64) -> Result<(u64, u64), Failure>;

    /// Lets the controller use RAM and send interrupts, as `switch_on` of `pci` does. With the
    /// address 0, it uses MSI-X, and the value is 0 too. Otherwise it uses MSI, with this message.
    ///
    /// # Errors
    /// Those of `pci`.
    fn switch_on(&mut self, address: u64, value: u16) -> Result<(), Failure>;

    /// Connects this interrupt. From now on, it wakes the program, which then calls
    /// [`Usb::handle`](crate::Usb::handle).
    ///
    /// # Errors
    /// Those of the kernel.
    fn connect_interrupt(&mut self, interrupt: u64) -> Result<(), abi::Error>;

    /// Returns how much time has passed since some moment, in millionths of a second. It never
    /// goes back, and goes on without a clock too.
    ///
    /// On some computers, it stands still while the processor sleeps. Then it is late, but never
    /// early. When an alarm comes, it counts the whole time of the alarm. That happens when the
    /// program hears of the alarm, and so never during a call of the driver.
    fn now(&mut self) -> u64;

    /// Lets at least so many thousandths of a second pass. The driver calls it only while it gets
    /// the controller ready, when there is no device yet that could wait. It works without a clock
    /// too.
    fn pause(&mut self, milliseconds: u32);

    /// Sets the alarm of the program at the clock, in thousandths of a second from now. It replaces
    /// the one before, comes once, and is never early. 0 only ends the one before.
    ///
    /// If the program is not connected to a clock, this connects it first. Returns `false` if there
    /// is no clock. Then no alarm is set.
    fn set_alarm(&mut self, milliseconds: u32) -> bool;

    /// Writes a line to the log, without a line break at its end. The line has everything that
    /// `docs/spec/usb.md` lists, from the `usb/1` or `WARN` at its start on.
    fn log(&mut self, line: fmt::Arguments<'_>);

    /// Connects to the keyboard server that runs now, and forgets the one before.
    ///
    /// # Errors
    /// [`Error::NotFound`] if there is none, and others of the root
    /// program.
    fn connect_keyboard(&mut self) -> Result<(), Failure>;

    /// Tells the keyboard server that a key was pressed or let go, with the operation `key`. It
    /// never connects by itself.
    ///
    /// # Errors
    /// [`Error::Gone`] if the server has ended or the driver has not
    /// connected to it. The others are those of the server.
    fn key(&mut self, usage: u8, is_down: bool) -> Result<(), Failure>;

    /// Connects to the server that offers this service now, and forgets the one before. Then asks
    /// for its buffer, calls [`listen`](usb_devices::Request::Listen), and asks to be told when it
    /// ends. From now on, its [`ServerSignals`] can come. The other server has a buffer and signals
    /// of its own, and hears nothing of this.
    ///
    /// # Errors
    /// [`Error::NotFound`] if there is none, and others of the root program and of the server.
    /// Then the driver is connected to none.
    fn connect_devices(&mut self, _service: Service) -> Result<(), Failure> {
        Err(Error::NotFound.into())
    }

    /// Returns whether the server to which the driver is connected still runs. The driver asks right
    /// before each `Arrived`: if the server has ended before that, the new device is not the reason.
    ///
    /// The signal for the end can come much later, because the memory of a program is freed first.
    /// An imitation that cannot say more than its signals may always return `true`.
    fn is_running(&mut self, _service: Service) -> bool {
        true
    }

    /// Asks this server. The driver uses only `Arrived`, `Gone`, `Next` and `Done`, and once
    /// `Looked` at [`Service::Disks`]. It never connects by itself.
    ///
    /// # Errors
    /// [`Error::Gone`] if the server has ended or the driver has not connected to it. The others
    /// are those of the server.
    fn ask_devices(
        &mut self,
        _service: Service,
        _request: usb_devices::Request,
    ) -> Result<usb_devices::Answer, Failure> {
        Err(Error::Gone.into())
    }

    /// Copies bytes out of the buffer of this server, from `place` on. The driver stays within
    /// [`usb_devices::MAX_BYTES`].
    fn read_buffer(&mut self, _service: Service, _place: usize, _copy: &mut [u8]) {}

    /// Copies bytes into this buffer, from `place` on.
    fn write_buffer(&mut self, _service: Service, _place: usize, _bytes: &[u8]) {}
}

/// One Page of registers.
///
/// Each function is one access of exactly 32 bits. Section 5.1 of xHCI 1.2 allows that for every
/// register, and for those with 64 bits as two halves, the lower one first. `place` counts bytes
/// from the start of the Page, is a multiple of 4, and is below 4,096.
pub trait Page {
    /// Reads a register. Where no device answers, all bits are ones.
    fn read(&self, place: u16) -> u32;

    /// Writes a register. Everything that the driver has written to RAM before must be there for
    /// the controller first.
    fn write(&self, place: u16, value: u32);
}

/// Why the program was woken. Several reasons can come together, and none of them is a signal without
/// a reason, which does no harm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Signals {
    /// The controller has interrupted. The program has allowed the next interrupt already.
    pub interrupt: bool,
    /// The alarm has come.
    pub alarm: bool,
    /// The clock has ended at which the alarm was set. So the alarm does not come any more.
    pub clock_ended: bool,
    /// What has come from [`Service::Disks`].
    pub disks: ServerSignals,
    /// What has come from [`Service::Devices`].
    pub devices: ServerSignals,
}

impl Signals {
    /// Returns what has come from this server.
    #[must_use]
    pub const fn of(&self, service: Service) -> ServerSignals {
        match service {
            Service::Disks => self.disks,
            Service::Devices => self.devices,
        }
    }

    /// The same, to change it.
    pub const fn of_mut(&mut self, service: Service) -> &mut ServerSignals {
        match service {
            Service::Disks => &mut self.disks,
            Service::Devices => &mut self.devices,
        }
    }
}

/// What a server for devices can say without being asked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerSignals {
    /// It has signalled. Perhaps there is an order.
    pub has_order: bool,
    /// It has ended, and the driver was connected to it.
    pub has_ended: bool,
}
