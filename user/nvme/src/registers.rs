//! Reaching the registers of the device.

use protocol::memory::DeviceAddress;

use crate::hardware::{Hardware, Page};
use crate::trouble::Trouble;

/// How many bytes a Page has.
const PAGE: u64 = 4_096;

/// How many Pages of registers the driver can need: one for the controller, one for each of the
/// four doorbells, and two for an entry of the table for messages, which can reach over the end of
/// a Page.
const MOST: usize = 7;

/// The registers that are mapped, which are found by their physical addresses.
///
/// Several of them can lie in one Page, but a program can map each Page only once. So all of them
/// ask here.
#[derive(Debug)]
pub(crate) struct Registers<P> {
    /// The Pages, each with its number: the address divided by 4,096. Those in use come first.
    pages: [Option<(u64, P)>; MOST],
}

impl<P: Page> Registers<P> {
    /// Has nothing yet.
    pub(crate) const fn new() -> Self {
        Self {
            pages: [const { None }; MOST],
        }
    }

    /// Makes `size` bytes from `address` on reachable, unless they are already.
    ///
    /// # Errors
    /// [`Trouble::Outside`].
    pub(crate) fn open(
        &mut self,
        hardware: &mut impl Hardware<Page = P>,
        address: u64,
        size: u64,
    ) -> Result<(), Trouble> {
        let last = address.checked_add(size.saturating_sub(1));
        let last = last.ok_or(Trouble::Outside)?;
        for number in address / PAGE..=last / PAGE {
            if self.find(number).is_some() {
                continue;
            }
            let free = self.pages.iter_mut().find(|page| page.is_none());
            let free = free.ok_or(Trouble::Outside)?;
            let address = DeviceAddress::new(number * PAGE).ok_or(Trouble::Outside)?;
            *free = Some((number, hardware.map(address).ok_or(Trouble::Outside)?));
        }
        Ok(())
    }

    /// Returns the Page with this number.
    fn find(&self, number: u64) -> Option<&P> {
        let mut pages = self.pages.iter().flatten();
        pages
            .find(|(other, _)| *other == number)
            .map(|(_, page)| page)
    }

    /// Returns the Page of a register, and the place in it.
    fn place(&self, address: u64) -> Option<(&P, u16)> {
        let place = u16::try_from(address % PAGE).ok()?;
        Some((self.find(address / PAGE)?, place))
    }

    /// Reads a register. If it is not reachable, all bits are ones, as if no device were there.
    pub(crate) fn read(&self, address: u64) -> u32 {
        self.place(address)
            .map_or(u32::MAX, |(page, place)| page.read(place))
    }

    /// Writes a register, if it is reachable.
    pub(crate) fn write(&self, address: u64, value: u32) {
        if let Some((page, place)) = self.place(address) {
            page.write(place, value);
        }
    }

    /// Reads 64 bits as two halves.
    pub(crate) fn read_long(&self, address: u64) -> u64 {
        u64::from(self.read(address)) | u64::from(self.read(address + 4)) << 32
    }

    /// Writes 64 bits as two halves, the lower one first.
    pub(crate) fn write_long(&self, address: u64, value: u64) {
        let [a, b, c, d, e, f, g, h] = value.to_le_bytes();
        self.write(address, u32::from_le_bytes([a, b, c, d]));
        self.write(address + 4, u32::from_le_bytes([e, f, g, h]));
    }
}
