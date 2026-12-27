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

use crate::device::Doubt;
use crate::speed::Speed;

/// The type of the description of the device (table 9-5).
pub(crate) const DEVICE: u8 = 1;
/// The type of the description of a configuration.
pub(crate) const CONFIGURATION: u8 = 2;
/// The type of the description of an interface.
const INTERFACE: u8 = 4;
/// The type of the description of an endpoint.
const ENDPOINT: u8 = 5;
/// The type of what a device of USB 3 adds to each endpoint (section 9.6.7 of USB 3.2).
const ADDITION: u8 = 0x30;
/// The type of the description of a hub (table 11-13).
const HUB: u8 = 0x29;

/// The class of hubs.
const HUB_CLASS: u8 = 9;
/// The class of everything that stores data, whatever language it speaks.
const STORAGE_CLASS: u8 = 8;
/// The class, the subclass and the protocol of a keyboard that knows the "boot" protocol
/// (sections 4.1 to 4.3 of HID 1.11).
const KEYBOARD: (u8, u8, u8) = (3, 1, 1);

/// The same for a stick (the class specification "Bulk-Only Transport", section 4.3).
const STICK: (u8, u8, u8) = (8, 6, 0x50);
/// How many more packets can follow at once at most (section 9.6.7 of USB 3.2).
const MOST_BURST: u8 = 15;

/// How many bytes the description of a device has.
pub(crate) const DEVICE_SIZE: u16 = 18;
/// How many bytes of it say how long a packet can be.
pub(crate) const START_SIZE: u16 = 8;
/// How many bytes a configuration has without what belongs to it.
pub(crate) const HEAD_SIZE: u16 = 9;
/// How many bytes of a configuration the driver looks at.
pub(crate) const MOST: u16 = 16_384;
/// How many configurations of a device it looks at.
pub(crate) const MOST_CONFIGURATIONS: u8 = 8;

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
    /// How many configurations it has.
    pub(crate) configurations: u8,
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
        let [
            _,
            DEVICE,
            _,
            _,
            class,
            _,
            _,
            _,
            a,
            b,
            c,
            d,
            ..,
            configurations,
        ] = *bytes
        else {
            return None;
        };
        (bytes.len() == usize::from(DEVICE_SIZE)).then_some(Self {
            maker: u16::from_le_bytes([a, b]),
            model: u16::from_le_bytes([c, d]),
            class,
            configurations,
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

/// An endpoint for much data at once ("bulk").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bulk {
    /// Its number, 1 to 15.
    pub(crate) number: u8,
    /// How many bytes a packet has, apart from the last one of a transfer.
    pub(crate) packet: u16,
    /// How many more packets can follow at once, 0 to 15. Only for USB 3.
    pub(crate) burst: u8,
}

impl Bulk {
    /// Reads an endpoint (table 9-13), and returns whether it goes towards the computer. `None` if
    /// it is not one for much data, or makes no sense.
    fn read(bytes: &[u8], speed: Speed) -> Option<(bool, Self)> {
        let [_, ENDPOINT, address, kind, a, b, ..] = *bytes else {
            return None;
        };
        let packet = u16::from_le_bytes([a, b]);
        // Section 5.8.3 of USB 2.0, and section 9.6.6 of USB 3.2.
        let is_right = match speed {
            Speed::Low => false,
            Speed::Full => matches!(packet, 8 | 16 | 32 | 64),
            Speed::High => packet == 512,
            Speed::Super(_) => packet == 1_024,
        };
        let number = address & 0xf;
        let endpoint = Self {
            number,
            packet,
            burst: 0,
        };
        (number != 0 && kind & 0b11 == 0b10 && is_right).then_some((address & 0x80 != 0, endpoint))
    }
}

/// The two endpoints of a stick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pair {
    /// The number of the interface.
    pub(crate) interface: u8,
    /// The endpoint towards the computer.
    pub(crate) receive: Bulk,
    /// The endpoint towards the stick.
    pub(crate) send: Bulk,
}

impl Pair {
    /// Returns the numbers of both endpoints for the controller (section 4.5.1 of xHCI 1.2).
    pub(crate) const fn indexes(self) -> (u8, u8) {
        let receive = self.receive.number.saturating_mul(2).saturating_add(1);
        (receive, self.send.number.saturating_mul(2))
    }
}

/// The part of a stick that has been read so far.
#[derive(Clone, Copy, Debug)]
struct HalfPair {
    /// The number of the interface.
    interface: u8,
    /// The endpoints that were there.
    receive: Option<Bulk>,
    /// As above.
    send: Option<Bulk>,
    /// Whether the last endpoint was one of these, and which. What a device of USB 3 adds comes
    /// right behind it.
    last: Option<bool>,
}

impl HalfPair {
    /// Reads what belongs to the interface.
    fn read(&mut self, piece: &[u8], speed: Speed) {
        let last = self.last.take();
        match *piece {
            [_, ENDPOINT, ..] => {
                let Some((is_towards, endpoint)) = Bulk::read(piece, speed) else {
                    return;
                };
                let place = self.place(is_towards);
                if place.is_none() {
                    *place = Some(endpoint);
                    self.last = Some(is_towards);
                }
            }
            [_, ADDITION, burst, ..] if matches!(speed, Speed::Super(_)) => {
                let Some(is_towards) = last else {
                    return;
                };
                let place = self.place(is_towards);
                *place = place
                    .filter(|_| burst <= MOST_BURST)
                    .map(|endpoint| Bulk { burst, ..endpoint });
            }
            _ => {}
        }
    }

    /// Returns the endpoint of a direction.
    const fn place(&mut self, is_towards: bool) -> &mut Option<Bulk> {
        if is_towards {
            &mut self.receive
        } else {
            &mut self.send
        }
    }

    /// Returns the stick, if both endpoints were there.
    fn finish(self) -> Option<Pair> {
        Some(Pair {
            interface: self.interface,
            receive: self.receive?,
            send: self.send?,
        })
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
    /// It has a stick.
    Stick(Pair),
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
    /// Why the device can have more storage than that, or a hub.
    pub(crate) doubt: Option<Doubt>,
}

impl Configuration {
    /// Reads a configuration with everything that belongs to it, as far as it has arrived. `class`
    /// is the class of the device.
    pub(crate) fn read(bytes: &[u8], class: u8, speed: Speed) -> Option<Self> {
        let mut pieces = Pieces(bytes);
        let [_, CONFIGURATION, low, high, _, number, ..] = *pieces.next()? else {
            return None;
        };
        let is_whole = bytes.len() >= usize::from(u16::from_le_bytes([low, high]));
        Some(Self {
            number,
            usage: Use::read(Pieces(pieces.0), class, speed),
            doubt: Doubt::read(pieces, class, is_whole),
        })
    }
}

impl Doubt {
    /// Looks for storage and hubs in all interfaces, also in those that Hyle does not use. `is_whole`
    /// says whether all pieces have arrived.
    fn read(mut pieces: Pieces<'_>, class: u8, is_whole: bool) -> Option<Self> {
        let mut has_storage = class == STORAGE_CLASS;
        let mut has_hub = false;
        let mut is_known = is_whole;
        for piece in &mut pieces {
            match *piece {
                [_, INTERFACE, _, _, _, class, ..] => {
                    has_storage |= class == STORAGE_CLASS;
                    has_hub |= class == HUB_CLASS;
                }
                [_, INTERFACE, ..] => is_known = false,
                _ => {}
            }
        }
        // A piece without sense hides all others behind it.
        is_known &= pieces.0.is_empty();
        if has_storage {
            Some(Self::Storage)
        } else if has_hub {
            Some(Self::Hub)
        } else {
            (!is_known).then_some(Self::Unread)
        }
    }
}

impl Use {
    /// Decides what Hyle does with a device. The first part that it can use counts.
    fn read(pieces: Pieces<'_>, class: u8, speed: Speed) -> Self {
        let mut first = None;
        // The interface to which the next endpoints belong, if it is one that Hyle can use.
        let mut current = None;
        let mut stick: Option<HalfPair> = None;
        for piece in pieces {
            // Only the next interface shows that nothing more belongs to this one.
            if let [_, INTERFACE, ..] = *piece
                && let Some(pair) = stick.take().and_then(HalfPair::finish)
            {
                return Self::Stick(pair);
            }
            if let Some(stick) = &mut stick {
                stick.read(piece, speed);
            }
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
                    let is_stick = setting == 0 && (class, subclass, protocol) == STICK;
                    stick = is_stick.then_some(HalfPair {
                        interface,
                        receive: None,
                        send: None,
                        last: None,
                    });
                }
                [_, ENDPOINT, ..] => {
                    let endpoint = Endpoint::read(piece, speed);
                    let (Some(endpoint), Some((interface, is_hub))) = (endpoint, current) else {
                        continue;
                    };
                    // A hub says so in both places (section 11.23.1). No hub is that slow.
                    return match (class == HUB_CLASS, is_hub) {
                        (true, true) if speed != Speed::Low => Self::Hub(endpoint),
                        (false, false) => Self::Keyboard {
                            interface,
                            endpoint,
                        },
                        _ => continue,
                    };
                }
                _ => {}
            }
        }
        let class = first.unwrap_or_default();
        match stick.and_then(HalfPair::finish) {
            Some(pair) => Self::Stick(pair),
            None => Self::Nothing { class },
        }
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
        let expected = Configuration {
            number: 1,
            usage,
            doubt: None,
        };
        assert_eq!(configuration, Some(expected));
        assert_eq!(REPORTS.index(), 3);
    }

    /// Returns what the driver does not know about a device with these interfaces: the number, the
    /// setting, and the class with the subclass and the protocol.
    fn doubt(class: u8, interfaces: &[(u8, u8, [u8; 3])]) -> Option<Doubt> {
        let mut bytes = KEYBOARD.to_vec();
        for (interface, setting, [class, subclass, protocol]) in interfaces {
            bytes.extend([9, 4, *interface, *setting, 0]);
            bytes.extend([*class, *subclass, *protocol, 0]);
        }
        bytes[2] = bytes.len() as u8;
        Configuration::read(&bytes, class, Speed::High)?.doubt
    }

    /// "A device has storage if any part of it has the class 8, also if `usb` cannot use this part, or
    /// uses another one."
    #[test]
    fn storage_is_noticed_in_every_part() {
        assert_eq!(doubt(0, &[]), None);
        assert_eq!(doubt(0, &[(1, 0, [7, 1, 1]), (2, 0, [3, 1, 2])]), None);
        for names in [[8, 6, 0x50], [8, 6, 0x62], [8, 0, 0]] {
            for setting in [0, 1] {
                let all = [(1, 0, [7, 1, 1]), (2, setting, names), (3, 0, [3, 0, 0])];
                assert_eq!(doubt(0, &all), Some(Doubt::Storage));
            }
        }
        assert_eq!(doubt(8, &[]), Some(Doubt::Storage));
        assert_eq!(doubt(0, &[(1, 0, [9, 0, 0])]), Some(Doubt::Hub));
    }

    /// Only a description that the driver has read to its end shows that there is no storage.
    #[test]
    fn a_part_can_be_unread() {
        let doubt = |bytes: &[u8]| Configuration::read(bytes, 0, Speed::Low).unwrap().doubt;
        for length in 9..34 {
            assert_eq!(doubt(&KEYBOARD[..length]), Some(Doubt::Unread), "{length}");
        }
        for length in [0, 1, 200] {
            let mut bytes = KEYBOARD;
            bytes[27] = length;
            assert_eq!(doubt(&bytes), Some(Doubt::Unread), "{length}");
        }
        // An interface that ends before its class.
        let bytes = [&KEYBOARD[..], &[5, 4, 1, 0, 0]].concat();
        assert_eq!(doubt(&bytes), Some(Doubt::Unread));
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

    /// A stick for USB 2, as it is sold.
    const STICK: [u8; 32] = [
        9, 2, 32, 0, 1, 1, 0, 0x80, 50, //
        9, 4, 0, 0, 2, 8, 6, 0x50, 0, //
        7, 5, 0x81, 2, 0, 2, 0, //
        7, 5, 0x02, 2, 0, 2, 0,
    ];

    /// Returns the two endpoints as numbers, packets and further packets at once.
    fn pair(bytes: &[u8], speed: Speed) -> Option<[(u8, u16, u8); 2]> {
        let facts = |bulk: Bulk| (bulk.number, bulk.packet, bulk.burst);
        match usage(bytes, speed)? {
            Use::Stick(pair) => Some([facts(pair.receive), facts(pair.send)]),
            _ => None,
        }
    }

    #[test]
    fn a_stick_is_found() {
        let both = Some([(1, 512, 0), (2, 512, 0)]);
        assert_eq!(pair(&STICK, Speed::High), both);
        let Some(Use::Stick(found)) = usage(&STICK, Speed::High) else {
            panic!("there is one");
        };
        assert_eq!((found.interface, found.indexes()), (0, (3, 4)));
        // The endpoints can come in any order, and others can be between them.
        let [start, receive, send] = [&STICK[..18], &STICK[18..25], &STICK[25..]];
        let other = [7, 5, 0x83, 3, 2, 0, 4];
        let mixed = [start, &other, send, &other, receive, send].concat();
        assert_eq!(pair(&mixed, Speed::High), both);
        // The first interface that fits counts, and a stick can also be the second one.
        let printer = [9, 4, 0, 0, 1, 7, 1, 1, 0, 7, 5, 0x05, 2, 0, 2, 0];
        let later = [&STICK[..9], &printer, &STICK[9..], &printer].concat();
        assert_eq!(pair(&later, Speed::High), both);
        let twice = [&STICK[..], &KEYBOARD[9..]].concat();
        assert_eq!(pair(&twice, Speed::High), both);
    }

    #[test]
    fn what_only_looks_like_a_stick_is_none() {
        let nothing = Some(Use::Nothing { class: 8 });
        // The subclass, the protocol, another setting, the kind and the number of an endpoint.
        for (place, value) in [
            (15, 5),
            (16, 0x62),
            (12, 1),
            (21, 3),
            (28, 1),
            (27, 0),
            (20, 0x80),
        ] {
            let mut bytes = STICK;
            bytes[place] = value;
            assert_eq!(usage(&bytes, Speed::High), nothing, "{place}");
        }
        // Both go in the same direction, or one is missing.
        let mut bytes = STICK;
        bytes[27] = 0x82;
        assert_eq!(usage(&bytes, Speed::High), nothing);
        for length in 18..32 {
            assert_eq!(usage(&STICK[..length], Speed::High), nothing);
        }
        // An endpoint behind the next interface belongs to that one.
        let printer = [9, 4, 1, 0, 1, 7, 1, 1, 0];
        let split = [&STICK[..25], &printer, &STICK[25..]].concat();
        assert_eq!(usage(&split, Speed::High), nothing);
    }

    #[test]
    fn the_packets_of_a_stick_have_the_size_of_their_speed() {
        let size = |size: u16, speed: Speed| {
            let mut bytes = STICK;
            [bytes[22], bytes[23]] = size.to_le_bytes();
            [bytes[29], bytes[30]] = size.to_le_bytes();
            pair(&bytes, speed).is_some()
        };
        for (speed, allowed) in [
            (Speed::Low, &[][..]),
            (Speed::Full, &[8, 16, 32, 64]),
            (Speed::High, &[512]),
            (Speed::Super(4), &[1_024]),
        ] {
            for bytes in [0, 8, 16, 32, 63, 64, 512, 1_024, 2_048] {
                assert_eq!(
                    size(bytes, speed),
                    allowed.contains(&bytes),
                    "{speed:?}, {bytes}"
                );
            }
        }
    }

    #[test]
    fn a_stick_for_usb_3_says_how_many_packets_can_follow() {
        let with = |first: &[u8], second: &[u8]| {
            let mut bytes = [&STICK[..25], first, &STICK[25..], second].concat();
            for place in [22, 29 + first.len()] {
                [bytes[place], bytes[place + 1]] = 1_024_u16.to_le_bytes();
            }
            pair(&bytes, Speed::Super(4)).map(|[receive, send]| (receive.2, send.2))
        };
        assert_eq!(
            with(&[6, 0x30, 3, 0, 0, 0], &[6, 0x30, 15, 0, 0, 0]),
            Some((3, 15))
        );
        assert_eq!(with(&[], &[]), Some((0, 0)));
        assert_eq!(with(&[6, 0x30, 16, 0, 0, 0], &[]), None);
        // It belongs to the endpoint right before it.
        assert_eq!(
            with(&[4, 0x24, 1, 0, 6, 0x30, 3, 0, 0, 0], &[]),
            Some((0, 0))
        );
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
            configurations: 1,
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
        assert_eq!(total_size(&[9, 2, 0xff, 0xff, 1, 1, 0, 0, 0]), Some(16_384));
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
