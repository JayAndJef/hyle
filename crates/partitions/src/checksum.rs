//! The checksum of a GPT: CRC-32, as Ethernet and `zip` use it too.

/// The number behind the checksum, with its bits in reverse order.
const POLYNOMIAL: u32 = 0xedb8_8320;

/// What each value of a byte does to the checksum. With it, a list of 512 KiB takes one step for
/// each byte instead of eight.
const STEPS: [u32; 256] = {
    let mut steps = [0; 256];
    let mut byte = 0_u8;
    loop {
        // A `const` can neither call `u32::from` nor `get_mut`, and `byte` has 8 bits.
        #[expect(
            clippy::as_conversions,
            clippy::indexing_slicing,
            reason = "the compiler carries this out, and would refuse a wrong index"
        )]
        {
            steps[byte as usize] = step(byte as u32);
        }
        match byte.checked_add(1) {
            Some(next) => byte = next,
            None => break steps,
        }
    }
};

/// Carries out the eight steps for the lowest byte of a checksum.
const fn step(mut value: u32) -> u32 {
    let mut left = 8_u32;
    while let Some(next) = left.checked_sub(1) {
        let is_odd = value & 1 == 1;
        value >>= 1;
        if is_odd {
            value ^= POLYNOMIAL;
        }
        left = next;
    }
    value
}

/// A checksum of which some bytes are known.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Checksum(u32);

impl Checksum {
    /// Knows no bytes yet.
    pub(crate) const fn new() -> Self {
        Self(u32::MAX)
    }

    /// Adds the next bytes.
    pub(crate) fn add(&mut self, bytes: &[u8]) {
        for byte in bytes {
            let [low, ..] = self.0.to_le_bytes();
            // Every value of a byte is in the table.
            let step = STEPS.get(usize::from(low ^ byte)).copied().unwrap_or(0);
            self.0 = self.0 >> 8 ^ step;
        }
    }

    /// Returns the checksum of all bytes so far.
    pub(crate) const fn finish(self) -> u32 {
        !self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every description of this checksum names its value for these nine characters.
    #[test]
    fn it_is_the_usual_one() {
        let mut checksum = Checksum::new();
        assert_eq!(checksum.finish(), 0);
        checksum.add(b"1234");
        checksum.add(b"56789");
        assert_eq!(checksum.finish(), 0xcbf4_3926);
    }
}
