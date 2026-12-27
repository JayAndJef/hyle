//! The requests that the driver sends to devices (section 9.3 of USB 2.0). Only here can one be
//! built.

/// A request to a device over its endpoint 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Request {
    /// bmRequestType: the direction in bit 7, who has specified it, and to what it goes.
    kind: u8,
    /// bRequest: the number of the request.
    number: u8,
    /// wValue.
    value: u16,
    /// wIndex.
    index: u16,
    /// wLength: how many bytes may come back.
    length: u16,
}

/// The feature of a port to switch it on or off. A reset switches it on.
const PORT_ENABLE: u16 = 1;
/// The feature of a port that resets it.
const PORT_RESET: u16 = 4;
/// The feature of a port that gives it power.
const PORT_POWER: u16 = 8;
/// The first of the five features of a port that say what has changed there.
const FIRST_CHANGE: u16 = 16;

/// The type of the descriptor of a hub (table 11-13).
const HUB_DESCRIPTOR: u8 = 0x29;

impl Request {
    /// Makes one that brings nothing back.
    const fn order(kind: u8, number: u8, value: u16, index: u16) -> Self {
        Self {
            kind,
            number,
            value,
            index,
            length: 0,
        }
    }

    /// Asks a device about itself (section 9.4.3 of USB 2.0): 1 is the device, and 2 a configuration.
    /// `index` says which one, from 0 on.
    pub(crate) fn describe(descriptor: u8, index: u8, length: u16) -> Self {
        Self {
            kind: 0x80,
            number: 6,
            value: u16::from(descriptor) << 8 | u16::from(index),
            index: 0,
            length,
        }
    }

    /// Chooses a configuration (section 9.4.7 of USB 2.0).
    pub(crate) fn choose(configuration: u8) -> Self {
        Self::order(0x00, 9, configuration.into(), 0)
    }

    /// Ends the halt of an endpoint (`ClearFeature(ENDPOINT_HALT)`, section 9.4.1 of USB 2.0).
    /// `endpoint` has the bit for the direction.
    pub(crate) fn clear_halt(endpoint: u8) -> Self {
        Self::order(0x02, 1, 0, endpoint.into())
    }

    /// Resets the part of a stick that carries out commands ("Bulk-Only Mass Storage Reset",
    /// section 3.1 of "Bulk-Only Transport").
    pub(crate) fn reset_stick(interface: u8) -> Self {
        Self::order(0x21, 0xff, 0, interface.into())
    }

    /// Chooses the "boot" protocol of a keyboard (section 7.2.6 of HID 1.11).
    pub(crate) fn boot_protocol(interface: u8) -> Self {
        Self::order(0x21, 0x0b, 0, interface.into())
    }

    /// Asks a keyboard to report only changes (section 7.2.4 of HID 1.11).
    pub(crate) fn only_changes(interface: u8) -> Self {
        Self::order(0x21, 0x0a, 0, interface.into())
    }

    /// Asks a hub about itself (section 11.24.2.5 of USB 2.0). The answer has up to 71 bytes.
    pub(crate) fn describe_hub() -> Self {
        Self {
            kind: 0xa0,
            value: u16::from(HUB_DESCRIPTOR) << 8,
            ..Self::describe(0, 0, 71)
        }
    }

    /// Asks a hub how it is (section 11.24.2.6 of USB 2.0).
    pub(crate) const fn hub_status() -> Self {
        Self {
            kind: 0xa0,
            number: 0,
            value: 0,
            index: 0,
            length: 4,
        }
    }

    /// Asks a hub how a port is (section 11.24.2.7 of USB 2.0).
    pub(crate) fn port_status(port: u8) -> Self {
        Self {
            kind: 0xa3,
            index: port.into(),
            ..Self::hub_status()
        }
    }

    /// Tells a hub that the driver knows of a change of the hub itself (section 11.24.2.1 of USB
    /// 2.0). `change` is the number of its bit, which is also that of
    /// the feature (table 11-17).
    pub(crate) fn clear_hub_change(change: u8) -> Self {
        Self::order(0x20, 1, change.into(), 0)
    }

    /// Tells a hub that the driver knows of a change at a port (section 11.24.2.2 of USB 2.0).
    pub(crate) fn clear_port_change(port: u8, change: u8) -> Self {
        Self::order(0x23, 1, FIRST_CHANGE + u16::from(change), port.into())
    }

    /// Switches a port of a hub off.
    pub(crate) fn disable_port(port: u8) -> Self {
        Self::order(0x23, 1, PORT_ENABLE, port.into())
    }

    /// Resets a port of a hub (section 11.24.2.13 of USB 2.0).
    pub(crate) fn reset_port(port: u8) -> Self {
        Self::order(0x23, 3, PORT_RESET, port.into())
    }

    /// Switches on the power of a port of a hub.
    pub(crate) fn power_port(port: u8) -> Self {
        Self::order(0x23, 3, PORT_POWER, port.into())
    }

    /// Frees the memory of a hub for a slow device, whose job has failed (section 11.24.2.3 of USB
    /// 2.0). `index` is the number of its endpoint for the controller: 1 for endpoint 0, and any
    /// other is one of a stick. The hub has one such memory for all ports, and then the port is 1.
    pub(crate) fn clear_buffer(address: u8, index: u8) -> Self {
        let device = u16::from(address & 0x7f) << 4;
        let endpoint = if index <= 1 {
            0
        } else {
            // The type 2 in bits 11 and 12, and the direction in bit 15.
            u16::from(index >> 1) | 2 << 11 | u16::from(index & 1) << 15
        };
        Self::order(0x23, 8, device | endpoint, 1)
    }

    /// Returns the 8 bytes that go to the device, as two numbers.
    pub(crate) fn words(self) -> [u32; 2] {
        [
            u32::from(self.kind) | u32::from(self.number) << 8 | u32::from(self.value) << 16,
            u32::from(self.index) | u32::from(self.length) << 16,
        ]
    }

    /// Returns how many bytes may come back. 0 if there is nothing to come.
    pub(crate) const fn length(self) -> u16 {
        self.length
    }
}
