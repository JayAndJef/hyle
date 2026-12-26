//! The buffer never reaches outside its Pages.

use std::ptr::NonNull;

use runtime::buffer::{Buffer, OutsideBuffer};

/// Pages with one more before and after them, to notice wrong writes.
#[repr(align(4096))]
struct Pages([u8; 4 * 4096]);

const PAGE: usize = 4096;
/// What the outer Pages are filled with.
const MARK: u8 = 0xaa;

/// Runs a test with a buffer of two Pages full of zeros. Returns all four Pages.
fn with_buffer(test: impl FnOnce(&Buffer)) -> Box<Pages> {
    let mut pages = Box::new(Pages([MARK; 4 * PAGE]));
    pages.0[PAGE..3 * PAGE].fill(0);
    let start = NonNull::from(&mut pages.0[PAGE..3 * PAGE]).cast();
    // SAFETY: the two Pages exist until this function returns, and `test` uses them only
    // through the buffer.
    let buffer = unsafe { Buffer::new(start, 2) };
    test(&buffer);
    pages
}

#[test]
fn it_copies_in_and_out() {
    let pages = with_buffer(|buffer| {
        assert_eq!(buffer.size(), 8192);
        assert_eq!(buffer.write(4094, b"Hyle!"), Ok(()));
        let mut copy = [1; 7];
        assert_eq!(buffer.read(4093, &mut copy), Ok(()));
        assert_eq!(&copy, b"\0Hyle!\0");
    });
    assert_eq!(&pages.0[PAGE + 4094..][..5], b"Hyle!");
}

#[test]
fn it_can_be_used_up_to_its_last_byte() {
    let pages = with_buffer(|buffer| {
        let mut all = [1; 8192];
        assert_eq!(buffer.read(0, &mut all), Ok(()));
        assert!(all.iter().all(|byte| *byte == 0));
        assert_eq!(buffer.write(0, &[7; 8192]), Ok(()));
        assert_eq!(buffer.write(8191, &[8]), Ok(()));
        assert_eq!(buffer.read(8192, &mut []), Ok(()));
    });
    assert!(pages.0[PAGE..3 * PAGE - 1].iter().all(|byte| *byte == 7));
    assert_eq!(pages.0[3 * PAGE - 1], 8);
    let outside = pages.0[..PAGE].iter().chain(&pages.0[3 * PAGE..]);
    assert!(outside.into_iter().all(|byte| *byte == MARK));
}

#[test]
fn nothing_happens_outside_of_it() {
    let pages = with_buffer(|buffer| {
        let places = [
            (8192, 1),
            (8190, 3),
            (0, 8193),
            (8193, 0),
            (u64::MAX, 0),
            (u64::MAX, 1),
            (u64::MAX - 1, 8192),
        ];
        for (place, length) in places {
            let mut copy = vec![1; length];
            let result = buffer.read(place, &mut copy);
            assert_eq!(result, Err(OutsideBuffer), "{length} bytes at {place}");
            assert!(copy.iter().all(|byte| *byte == 1));
            let result = buffer.write(place, &copy);
            assert_eq!(result, Err(OutsideBuffer), "{length} bytes at {place}");
        }
    });
    assert!(pages.0[PAGE..3 * PAGE].iter().all(|byte| *byte == 0));
    let outside = pages.0[..PAGE].iter().chain(&pages.0[3 * PAGE..]);
    assert!(outside.into_iter().all(|byte| *byte == MARK));
}
