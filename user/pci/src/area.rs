//! The way to the settings of the devices.

use protocol::pci::{Place, Width};

/// The area of memory with the settings of all devices. The program has the real one, and a test
/// an imitation.
pub trait Area {
    /// Settings that are reachable.
    type Registers: Registers;

    /// Makes the settings of `count` places in a row reachable, from `first` on. The server
    /// asks for 1, or for the 256 of one bus. Returns `None` if that is not possible, for example
    /// because the root program has no memory left for it.
    ///
    /// The server only names buses that it was told of at its start.
    fn open(&mut self, first: Place, count: u16) -> Option<Self::Registers>;

    /// Gives them back.
    fn close(&mut self, registers: Self::Registers);

    /// Lets about a millisecond pass.
    fn wait(&mut self);
}

/// The settings of some places, with 4,096 bytes for each.
///
/// Reading and writing is one access of exactly this width, because the bytes are registers.
/// `place` counts bytes from the first setting on. It is a multiple of the width, and the server
/// never names one behind the last setting.
pub trait Registers {
    /// Reads a register. Where no device is, all bits are ones.
    fn read(&self, place: u32, width: Width) -> u32;

    /// Writes the lowest bytes of `value` to a register.
    fn write(&self, place: u32, width: Width, value: u32);
}
