//! Memory that a test passes to the layer, as a C program does: by its address.
//!
//! This is the only file of these tests with unsafe code.

use std::ffi::CString;

use unix::caller::Caller;

/// Returns what lets the layer use the addresses of a test.
pub fn caller() -> Caller {
    // SAFETY: every address in these tests comes from the functions below or is 0. They are for
    // places that the test keeps until the request is over, and that it does not use meanwhile.
    // Each place has the size that goes with it in the same request.
    unsafe { Caller::new() }
}

/// Returns the address of something that the layer only reads.
pub fn address<T: ?Sized>(place: &T) -> u64 {
    std::ptr::from_ref(place).expose_provenance() as u64
}

/// Returns the address of something that the layer may change.
pub fn place<T: ?Sized>(place: &mut T) -> u64 {
    std::ptr::from_mut(place).expose_provenance() as u64
}

/// Makes a text with the byte 0 at its end.
pub fn text(bytes: impl AsRef<[u8]>) -> CString {
    CString::new(bytes.as_ref()).unwrap()
}

/// Returns the address of the first byte of a text.
pub fn start(text: &CString) -> u64 {
    text.as_ptr().expose_provenance() as u64
}
