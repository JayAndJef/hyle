//! Reading and writing the memory of the program for which the layer works.

use core::ptr;
use core::slice;

use alloc::vec::Vec;

/// Allows the use of addresses that the program has passed to the library.
///
/// The layer is a part of the program, so an address is only a number in the same memory. As on
/// every Unix, a wrong one is a mistake of the program. Here it ends the program, and harms
/// nobody else.
#[derive(Clone, Copy, Debug)]
pub struct Caller(());

/// Turns an address into a pointer.
fn pointer<T>(address: u64) -> *mut T {
    ptr::with_exposed_provenance_mut(usize::try_from(address).unwrap_or(0))
}

impl Caller {
    /// Begins a request of the library.
    ///
    /// # Safety
    /// As long as the value and what it returns are used, all addresses that go into it must lead
    /// to memory of the kind and size that the request of the library asks for, and nothing else
    /// may use that memory.
    #[must_use]
    pub const unsafe fn new() -> Self {
        Self(())
    }

    /// Reads a value.
    #[must_use]
    pub fn read<T: Copy>(self, address: u64) -> T {
        // SAFETY: as `new` was promised, there is such a value.
        unsafe { pointer::<T>(address).read_unaligned() }
    }

    /// Reads a value, unless the address is 0.
    #[must_use]
    pub fn read_some<T: Copy>(self, address: u64) -> Option<T> {
        (address != 0).then(|| self.read(address))
    }

    /// Writes a value.
    pub fn write<T: Copy>(self, address: u64, value: T) {
        // SAFETY: as `new` was promised, there is room for it.
        unsafe { pointer::<T>(address).write_unaligned(value) };
    }

    /// Writes a value, unless the address is 0.
    pub fn write_some<T: Copy>(self, address: u64, value: T) {
        if address != 0 {
            self.write(address, value);
        }
    }

    /// Returns bytes, to read or write them.
    #[must_use]
    pub fn bytes<'a>(self, address: u64, count: u64) -> &'a mut [u8] {
        let count = usize::try_from(count).unwrap_or(0);
        if address == 0 || count == 0 {
            return &mut [];
        }
        // SAFETY: as `new` was promised, they are there, and nobody else uses them meanwhile.
        unsafe { slice::from_raw_parts_mut(pointer::<u8>(address), count) }
    }

    /// Returns bytes that nobody changes. The program may only be able to read them.
    #[must_use]
    pub fn constant_bytes<'a>(self, address: u64, count: u64) -> &'a [u8] {
        let count = usize::try_from(count).unwrap_or(0);
        if address == 0 || count == 0 {
            return &[];
        }
        // SAFETY: as `new` was promised, they are there, and nobody writes to them meanwhile.
        unsafe { slice::from_raw_parts(pointer::<u8>(address), count) }
    }

    /// Returns the text up to the first byte 0, without it.
    #[must_use]
    pub fn text<'a>(self, address: u64) -> &'a [u8] {
        let mut length = 0;
        while address != 0 && self.read::<u8>(address.saturating_add(length)) != 0 {
            length = length.saturating_add(1);
        }
        self.constant_bytes(address, length)
    }

    /// Returns the texts of a list of addresses that ends with 0, such as the words of a program.
    #[must_use]
    pub fn texts<'a>(self, address: u64) -> Vec<&'a [u8]> {
        let mut texts = Vec::new();
        let mut place = address;
        while place != 0 {
            let text: u64 = self.read(place);
            if text == 0 {
                break;
            }
            texts.push(self.text(text));
            place = place.saturating_add(8);
        }
        texts
    }
}
