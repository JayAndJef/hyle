//! How fast a device is.
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        reason = "numbers here come from the controller, which can lie"
    )
)]

/// The speeds of devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Speed {
    /// 1.5 MBit/s, as most keyboards.
    Low,
    /// 12 MBit/s.
    Full,
    /// 480 MBit/s.
    High,
    /// A speed of USB 3, by the number that the controller has for it. Nothing here depends on how
    /// fast it is.
    Super(u8),
}

impl Speed {
    /// Those of USB 2.0.
    const ALL: [Self; 3] = [Self::Low, Self::Full, Self::High];

    /// Returns how many bits a second has.
    const fn bits(self) -> u64 {
        match self {
            Self::Low => 1_500_000,
            Self::Full => 12_000_000,
            Self::High => 480_000_000,
            Self::Super(_) => 5_000_000_000,
        }
    }

    /// Returns the number that a controller uses if it lists no others (section 7.2.2.1.1 of
    /// xHCI 1.2).
    const fn usual(self) -> u8 {
        match self {
            Self::Full => 1,
            Self::Low => 2,
            Self::High => 3,
            Self::Super(number) => number,
        }
    }
}

/// By which numbers a controller calls the speeds at some of its ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpeedNumbers {
    /// The number of each speed: low, full and high. A speed can be missing.
    numbers: [Option<u8>; 3],
}

impl SpeedNumbers {
    /// Reads the list of a controller (section 7.2.2.1.2 of xHCI 1.2). An empty one stands for the
    /// usual numbers.
    ///
    /// Each entry has the number in bits 0 to 3, and the speed in bits 16 to 31. The unit is 1,
    /// 1,000, 1,000,000 or 1,000,000,000 bits in a second, by bits 4 and 5.
    pub(crate) fn new(list: impl Iterator<Item = u32> + Clone) -> Self {
        if list.clone().next().is_none() {
            let numbers = Speed::ALL.map(|speed| Some(speed.usual()));
            return Self { numbers };
        }
        let numbers = Speed::ALL.map(|speed| {
            let entry = list.clone().find(|entry| {
                let unit = 1_000_u64.saturating_pow(entry.wrapping_shr(4) & 0b11);
                let bits = u64::from(entry.wrapping_shr(16)).saturating_mul(unit);
                bits == speed.bits()
            })?;
            let [number, ..] = entry.to_le_bytes();
            Some(number & 0xf)
        });
        Self { numbers }
    }

    /// Returns which speed has this number.
    pub(crate) fn speed(self, number: u32) -> Option<Speed> {
        let mut speeds = Speed::ALL.into_iter().zip(self.numbers);
        let found = speeds.find(|(_, other)| other.map(u32::from) == Some(number));
        found.map(|(speed, _)| speed)
    }

    /// Returns the number of this speed.
    pub(crate) fn number(self, speed: Speed) -> u8 {
        let mut speeds = Speed::ALL.into_iter().zip(self.numbers);
        let found = speeds.find(|(other, _)| *other == speed);
        // A controller that does not list a speed can still have a hub with such devices.
        found
            .and_then(|(_, number)| number)
            .unwrap_or(speed.usual())
    }
}

#[cfg(test)]
mod tests {
    use super::{Speed, SpeedNumbers};

    #[test]
    fn a_controller_without_a_list_uses_the_usual_numbers() {
        let speeds = SpeedNumbers::new([].into_iter());
        let found = [0, 1, 2, 3, 4].map(|number| speeds.speed(number));
        let expected = [
            None,
            Some(Speed::Full),
            Some(Speed::Low),
            Some(Speed::High),
            None,
        ];
        assert_eq!(found, expected);
        assert_eq!(Speed::ALL.map(|speed| speeds.number(speed)), [2, 1, 3]);
    }

    #[test]
    fn a_list_gives_other_numbers() {
        // 480 MBit/s as 5, 12 as 9 and 1.5 as 1.
        let list = [
            480 << 16 | 2 << 4 | 5,
            12 << 16 | 2 << 4 | 9,
            1_500 << 16 | 1 << 4 | 1,
        ];
        let speeds = SpeedNumbers::new(list.into_iter());
        assert_eq!(Speed::ALL.map(|speed| speeds.number(speed)), [1, 9, 5]);
        assert_eq!(speeds.speed(9), Some(Speed::Full));
        assert_eq!(speeds.speed(3), None);
    }
}
