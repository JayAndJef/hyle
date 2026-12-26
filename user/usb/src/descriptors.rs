//! What devices say about themselves (sections 9.6 and 11.23.2 of USB 2.0).
//!
//! **A device can send anything.** So each length is compared with what has arrived, and a
//! description that lies ends where it stops making sense.
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        reason = "numbers here come from a device, which can lie"
    )
)]

use crate::speed::Speed;

/// The type of the description of the device (table 9-5).
pub(crate) const DEVICE: u8 = 1;
/// The type of the description of a configuration.
pub(crate) const CONFIGURATION: u8 = 2;
/// The type of the description of an interface.
const INTERFACE: u8 = 4;
/// The type of the description of an endpoint.
const ENDPOINT: u8 = 5;
/// The type of the description of a hub (table 11-13).
const HUB: u8 = 0x29;

/// The class of hubs.
const HUB_CLASS: u8 = 9;
/// The class, the subclass and the protocol of a keyboard that knows the "boot" protocol
/// (sections 4.1 to 4.3 of HID 1.11).
const KEYBOARD: (u8, u8, u8) = (3, 1, 1);

/// How many bytes the description of a device has.
pub(crate) const DEVICE_SIZE: u16 = 18;
/// How many bytes of it say how long a packet can be.
pub(crate) const START_SIZE: u16 = 8;
/// How many bytes a configuration has without what belongs to it.
pub(crate) const HEAD_SIZE: u16 = 9;
/// How many bytes of a configuration the driver looks at.
pub(crate) const MOST: u16 = 1_024;

/// Reads how long a packet of endpoint 0 can be from the first 8 bytes of the description of a
/// device.
///
/// Section 5.5.3 allows only 8 for slow devices, and only 64 for the fastest. A device of USB 3
/// gives an exponent, and only 9 is allowed (section 9.6.1 of USB 3.2).
pub(crate) fn packet_size(bytes: &[u8], speed: Speed) -> Option<u16> {
    let [length, DEVICE, .., size] = *bytes else {
        return None;
    };
    let packet = match (speed, size) {
        (Speed::Low, 8) | (Speed::Full, 8 | 16 | 32 | 64) | (Speed::High, 64) => size.into(),
        (Speed::Super(_), 9) => 512,
        _ => return None,
    };
    (bytes.len() == usize::from(START_SIZE) && u16::from(length) >= DEVICE_SIZE).then_some(packet)
}

/// Which device it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Names {
    /// The number of its maker.
    pub(crate) maker: u16,
    /// The number of its model.
    pub(crate) model: u16,
    /// Its class. 0 means that each interface has its own.
    pub(crate) class: u8,
}

impl Names {
    /// Returns whether the device is a hub, or has not said yet what it is.
    pub(crate) fn can_be_hub(self) -> bool {
        self.is_hub() || self == Self::default()
    }

    /// Returns whether the device says that it is a hub.
    pub(crate) const fn is_hub(self) -> bool {
        self.class == HUB_CLASS
    }
}

impl Names {
    /// Reads the whole description of a device (table 9-8).
    pub(crate) fn read(bytes: &[u8]) -> Option<Self> {
        let [_, DEVICE, _, _, class, _, _, _, a, b, c, d, ..] = *bytes else {
            return None;
        };
        (bytes.len() == usize::from(DEVICE_SIZE)).then_some(Self {
            maker: u16::from_le_bytes([a, b]),
            model: u16::from_le_bytes([c, d]),
            class,
        })
    }
}

/// Reads how long the description of a configuration is, from its first 9 bytes (table 9-10).
/// Returns at most [`MOST`].
pub(crate) fn total_size(bytes: &[u8]) -> Option<u16> {
    let [length, CONFIGURATION, a, b, ..] = *bytes else {
        return None;
    };
    let total = u16::from_le_bytes([a, b]);
    let is_right = bytes.len() == usize::from(HEAD_SIZE)
        && u16::from(length) >= HEAD_SIZE
        && total >= length.into();
    is_right.then_some(total.min(MOST))
}

/// The endpoint for reports of a keyboard or a hub.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Endpoint {
    /// Its number, 1 to 15. It is one towards the computer.
    pub(crate) number: u8,
    /// How many bytes a packet has at most, 1 to 1,024.
    pub(crate) packet: u16,
    /// How many more packets can follow at once, 0 to 2. Only for the fastest devices.
    pub(crate) burst: u8,
    /// How often the controller asks, as a power of 2 in units of 125 µs.
    pub(crate) interval: u8,
}

impl Endpoint {
    /// Reads an endpoint (table 9-13). `None` if it is not one for interrupts towards the
    /// computer, or makes no sense.
    fn read(bytes: &[u8], speed: Speed) -> Option<Self> {
        let [_, ENDPOINT, address, kind, a, b, interval, ..] = *bytes else {
            return None;
        };
        let number = address & 0xf;
        if address & 0x80 == 0 || number == 0 || kind & 0b11 != 0b11 {
            return None;
        }
        let size = u16::from_le_bytes([a, b]);
        let packet = size & 0x7ff;
        let [more, ..] = (size.wrapping_shr(11) & 0b11).to_le_bytes();
        // Section 5.7.3.
        let (most, burst) = match speed {
            Speed::Low => (8, 0),
            Speed::Full => (64, 0),
            Speed::High => (1_024, more),
            // Keyboards and hubs always work with USB 2.
            Speed::Super(_) => return None,
        };
        if packet == 0 || packet > most || burst > 2 {
            return None;
        }
        // Section 6.2.3.6 of xHCI 1.2: a fast device gives the power itself, from 1 on. A slow one
        // gives thousandths of a second, which are 8 units each.
        let interval = match speed {
            Speed::High => interval.clamp(1, 16).saturating_sub(1),
            _ => match interval.checked_ilog2() {
                Some(power) => u8::try_from(power).unwrap_or(0).saturating_add(3),
                None => 3,
            },
        };
        Some(Self {
            number,
            packet,
            burst,
            interval,
        })
    }

    /// Returns the number of the endpoint for the controller (section 4.5.1 of xHCI 1.2): twice
    /// the number, and one more for the direction towards the computer.
    pub(crate) const fn index(self) -> u8 {
        self.number.saturating_mul(2).saturating_add(1)
    }

    /// Returns how many bytes a report can have: as many as the largest packet, and at most 64.
    pub(crate) fn report_size(self) -> u16 {
        self.packet.min(64)
    }
}

/// What Hyle does with a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Use {
    /// It is a hub.
    Hub(Endpoint),
    /// It has a keyboard.
    Keyboard {
        /// The number of the interface.
        interface: u8,
        /// Where its reports come from.
        endpoint: Endpoint,
    },
    /// Hyle cannot use it.
    Nothing {
        /// The class of its first interface, or 0 if it has none.
        class: u8,
    },
}

/// The first configuration of a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Configuration {
    /// The number by which the device knows it.
    pub(crate) number: u8,
    /// What Hyle does with it.
    pub(crate) usage: Use,
}

impl Configuration {
    /// Reads a configuration with everything that belongs to it, as far as it has arrived. `class`
    /// is the class of the device.
    pub(crate) fn read(bytes: &[u8], class: u8, speed: Speed) -> Option<Self> {
        let mut pieces = Pieces(bytes);
        let [_, CONFIGURATION, _, _, _, number, ..] = *pieces.next()? else {
            return None;
        };
        let mut first = None;
        // The interface to which the next endpoints belong, if it is one that Hyle can use.
        let mut current = None;
        for piece in pieces {
            match *piece {
                [
                    _,
                    INTERFACE,
                    interface,
                    setting,
                    _,
                    class,
                    subclass,
                    protocol,
                    ..,
                ] => {
                    first.get_or_insert(class);
                    let is_hub = class == HUB_CLASS;
                    let is_keyboard = (class, subclass, protocol) == KEYBOARD;
                    // Another setting than 0 would need a request of its own (section 9.6.5).
                    current =
                        (setting == 0 && (is_hub || is_keyboard)).then_some((interface, is_hub));
                }
                [_, ENDPOINT, ..] => {
                    let endpoint = Endpoint::read(piece, speed);
                    let (Some(endpoint), Some((interface, is_hub))) = (endpoint, current) else {
                        continue;
                    };
                    // A hub says so in both places (section 11.23.1). No hub is that slow.
                    let usage = match (class == HUB_CLASS, is_hub) {
                        (true, true) if speed != Speed::Low => Use::Hub(endpoint),
                        (false, false) => Use::Keyboard {
                            interface,
                            endpoint,
                        },
                        _ => continue,
                    };
                    return Some(Self { number, usage });
                }
                _ => {}
            }
        }
        let class = first.unwrap_or_default();
        Some(Self {
            number,
            usage: Use::Nothing { class },
        })
    }
}

/// The single descriptions in a configuration, one behind the other. It ends with the first one
/// whose length makes no sense, or that has not arrived completely.
struct Pieces<'a>(&'a [u8]);

impl<'a> Iterator for Pieces<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        // Each has its length and its type at least. So this never stands still.
        let length = usize::from(*self.0.first()?);
        if length < 2 {
            return None;
        }
        let (piece, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        Some(piece)
    }
}

/// What a hub says about itself (table 11-13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HubFacts {
    /// How many ports it has.
    pub(crate) ports: u8,
    /// How long it needs between two packets to slow devices, for the controller (0 to 3).
    pub(crate) think_time: u8,
    /// How long its ports need until their power is there, in thousandths of a second.
    pub(crate) power_time: u16,
}

impl HubFacts {
    /// Reads the description of a hub.
    pub(crate) fn read(bytes: &[u8]) -> Option<Self> {
        let [length, HUB, ports, flags, _, time, _, ..] = *bytes else {
            return None;
        };
        (length >= 7 && ports != 0).then_some(Self {
            ports,
            think_time: flags.wrapping_shr(5) & 0b11,
            power_time: u16::from(time).saturating_mul(2),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slow keyboard as it is sold: a configuration, an interface, HID, and an endpoint.
    const KEYBOARD: [u8; 34] = [
        9, 2, 34, 0, 1, 1, 0, 0xa0, 49, //
        9, 4, 0, 0, 1, 3, 1, 1, 0, //
        9, 0x21, 0x10, 1, 0, 1, 0x22, 65, 0, //
        7, 5, 0x81, 3, 8, 0, 10,
    ];
    /// Its endpoint.
    const REPORTS: Endpoint = Endpoint {
        number: 1,
        packet: 8,
        burst: 0,
        interval: 6,
    };

    /// Returns what Hyle does with a device that has this configuration.
    fn usage(bytes: &[u8], speed: Speed) -> Option<Use> {
        Configuration::read(bytes, 0, speed).map(|configuration| configuration.usage)
    }

    #[test]
    fn a_keyboard_is_found() {
        let configuration = Configuration::read(&KEYBOARD, 0, Speed::Low);
        let usage = Use::Keyboard {
            interface: 0,
            endpoint: REPORTS,
        };
        assert_eq!(configuration, Some(Configuration { number: 1, usage }));
        assert_eq!(REPORTS.index(), 3);
    }

    #[test]
    fn a_keyboard_can_be_the_second_part_of_a_device() {
        let mut bytes = KEYBOARD[..9].to_vec();
        // A mouse with an endpoint, another setting of a keyboard, a keyboard without an
        // endpoint that fits, and the right one.
        bytes.extend([9, 4, 0, 0, 1, 3, 1, 2, 0, 7, 5, 0x81, 3, 4, 0, 10]);
        bytes.extend([9, 4, 1, 1, 1, 3, 1, 1, 0, 7, 5, 0x82, 3, 8, 0, 10]);
        bytes.extend([9, 4, 2, 0, 2, 3, 1, 1, 0, 7, 5, 0x02, 3, 8, 0, 10]);
        bytes.extend([7, 5, 0x83, 2, 8, 0, 10, 7, 5, 0x80, 3, 8, 0, 10]);
        bytes.extend([9, 4, 5, 0, 1, 3, 1, 1, 0, 7, 5, 0x84, 3, 8, 0, 1]);
        let endpoint = Endpoint {
            number: 4,
            interval: 3,
            ..REPORTS
        };
        let expected = Use::Keyboard {
            interface: 5,
            endpoint,
        };
        assert_eq!(usage(&bytes, Speed::Low), Some(expected));
    }

    #[test]
    fn a_description_ends_where_it_stops_making_sense() {
        for length in [0, 1, 200] {
            let mut bytes = KEYBOARD;
            bytes[18] = length;
            assert_eq!(usage(&bytes, Speed::Low), Some(Use::Nothing { class: 3 }));
        }
        // Behind a piece without a type, nothing counts, even if it would make sense again.
        let bytes = [&KEYBOARD[..18], &[1], &KEYBOARD[18..]].concat();
        assert_eq!(usage(&bytes, Speed::Low), Some(Use::Nothing { class: 3 }));
        for length in 0..9 {
            assert_eq!(usage(&KEYBOARD[..length], Speed::Low), None);
        }
        for length in 9..18 {
            let nothing = Use::Nothing { class: 0 };
            assert_eq!(usage(&KEYBOARD[..length], Speed::Low), Some(nothing));
        }
        for length in 18..34 {
            let nothing = Use::Nothing { class: 3 };
            assert_eq!(usage(&KEYBOARD[..length], Speed::Low), Some(nothing));
        }
    }

    #[test]
    fn packets_have_the_sizes_of_their_speed() {
        let size = |size: u16, speed: Speed| {
            let mut bytes = KEYBOARD;
            [bytes[31], bytes[32]] = size.to_le_bytes();
            match usage(&bytes, speed) {
                Some(Use::Keyboard { endpoint, .. }) => Some((endpoint.packet, endpoint.burst)),
                _ => None,
            }
        };
        assert_eq!(
            [0, 8, 9].map(|bytes| size(bytes, Speed::Low)),
            [None, Some((8, 0)), None]
        );
        assert_eq!(
            [64, 65].map(|bytes| size(bytes, Speed::Full)),
            [Some((64, 0)), None]
        );
        assert_eq!(size(1_024, Speed::High), Some((1_024, 0)));
        assert_eq!(size(1_025, Speed::High), None);
        assert_eq!(size(2 << 11 | 700, Speed::High), Some((700, 2)));
        assert_eq!(size(3 << 11 | 700, Speed::High), None);
    }

    #[test]
    fn intervals_become_powers_of_two() {
        let interval = |interval: u8, speed: Speed| {
            let bytes = [7, 5, 0x81, 3, 8, 0, interval];
            Endpoint::read(&bytes, speed).map(|endpoint| endpoint.interval)
        };
        let slow = [0, 1, 2, 3, 8, 10, 127, 128, 255].map(|time| interval(time, Speed::Full));
        assert_eq!(slow, [3, 3, 4, 4, 6, 6, 9, 10, 10].map(Some));
        let fast = [0, 1, 4, 16, 17, 255].map(|time| interval(time, Speed::High));
        assert_eq!(fast, [0, 0, 3, 15, 15, 15].map(Some));
    }

    #[test]
    fn a_hub_says_so_twice() {
        let mut bytes = [0; 25];
        bytes[..9].copy_from_slice(&[9, 2, 25, 0, 1, 1, 0, 0xe0, 0]);
        bytes[9..18].copy_from_slice(&[9, 4, 0, 0, 1, 9, 0, 0, 0]);
        bytes[18..].copy_from_slice(&[7, 5, 0x81, 3, 1, 0, 255]);
        let read = |class, speed| {
            Configuration::read(&bytes, class, speed).map(|configuration| configuration.usage)
        };
        assert!(matches!(read(9, Speed::Full), Some(Use::Hub(_))));
        assert!(matches!(read(9, Speed::High), Some(Use::Hub(_))));
        let nothing = Some(Use::Nothing { class: 9 });
        assert_eq!(read(9, Speed::Low), nothing);
        assert_eq!(read(0, Speed::Full), nothing);
    }

    #[test]
    fn the_first_bytes_of_a_device_are_checked() {
        let bytes = [18, 1, 0, 2, 0, 0, 0, 8];
        assert_eq!(packet_size(&bytes, Speed::Low), Some(8));
        assert_eq!(packet_size(&bytes, Speed::Full), Some(8));
        assert_eq!(packet_size(&bytes, Speed::High), None);
        for (place, value) in [(0, 17), (1, 2), (7, 9), (7, 0)] {
            let mut bytes = bytes;
            bytes[place] = value;
            assert_eq!(packet_size(&bytes, Speed::Full), None);
        }
        assert_eq!(packet_size(&bytes[..7], Speed::Low), None);
        assert_eq!(
            packet_size(&[18, 1, 0, 2, 0, 0, 0, 64], Speed::High),
            Some(64)
        );
        assert_eq!(packet_size(&[18, 1, 0, 2, 0, 0, 0, 64], Speed::Low), None);
    }

    #[test]
    fn a_device_has_its_names() {
        let bytes = [
            18, 1, 0, 2, 9, 0, 1, 64, 0x6d, 0x04, 0x1c, 0xc3, 0, 0, 0, 0, 0, 1,
        ];
        let names = Names {
            maker: 0x046d,
            model: 0xc31c,
            class: 9,
        };
        assert_eq!(Names::read(&bytes), Some(names));
        assert_eq!(Names::read(&bytes[..17]), None);
    }

    #[test]
    fn a_configuration_has_a_size() {
        assert_eq!(total_size(&KEYBOARD[..9]), Some(34));
        assert_eq!(total_size(&[9, 2, 8, 0, 1, 1, 0, 0, 0]), None);
        assert_eq!(total_size(&[8, 2, 34, 0, 1, 1, 0, 0, 0]), None);
        assert_eq!(total_size(&[9, 3, 34, 0, 1, 1, 0, 0, 0]), None);
        assert_eq!(total_size(&[9, 2, 34, 0, 1, 1, 0, 0]), None);
        assert_eq!(total_size(&[9, 2, 0xff, 0xff, 1, 1, 0, 0, 0]), Some(1_024));
    }

    #[test]
    fn a_hub_describes_itself() {
        let facts = HubFacts {
            ports: 4,
            think_time: 3,
            power_time: 100,
        };
        assert_eq!(
            HubFacts::read(&[9, 0x29, 4, 0xe9, 0, 50, 100, 0, 0xff]),
            Some(facts)
        );
        assert_eq!(HubFacts::read(&[9, 0x29, 0, 0xe9, 0, 50, 100]), None);
        assert_eq!(HubFacts::read(&[9, 0x2a, 4, 0xe9, 0, 50, 100]), None);
        assert_eq!(HubFacts::read(&[9, 0x29, 4, 0xe9, 0, 50]), None);
    }
}
