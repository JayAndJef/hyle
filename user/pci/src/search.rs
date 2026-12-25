//! The search for all devices.

use alloc::vec::Vec;
use core::fmt;

use protocol::pci::{Device, Place};

use crate::area::Area;
use crate::function::Function;

/// How many places a bus has: 32 devices with 8 functions.
const PLACES: u16 = 256;

/// Which buses have settings in the area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buses {
    /// The number of the first one, where the search begins.
    pub first: u8,
    /// How many there are, 1 to 256.
    pub count: u16,
}

impl Buses {
    /// Returns whether a bus is one of them.
    fn contains(self, bus: u8) -> bool {
        let place = u16::from(bus).checked_sub(self.first.into());
        place.is_some_and(|place| place < self.count)
    }
}

/// Why devices can be missing in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The settings of this bus are not reachable.
    Unreachable(u8),
    /// There is no memory for more devices, from this place on.
    NoMemory(Place),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(bus) => write!(f, "it cannot reach the settings of bus {bus:02x}"),
            Self::NoMemory(place) => {
                write!(f, "there is no memory for the devices from {place} on")
            }
        }
    }
}

/// A device in the list.
#[derive(Clone, Copy, Debug)]
pub struct Found {
    /// What `init` hears of it.
    pub device: Device,
    /// Whether it is a bridge, which nobody can have.
    pub is_bridge: bool,
}

/// A set of buses.
#[derive(Debug, Default)]
struct Set([u128; 2]);

impl Set {
    /// Adds a bus, or does nothing if it is there already.
    fn add(&mut self, bus: u8) {
        let [low, high] = &mut self.0;
        let half = if bus < 128 { low } else { high };
        *half |= 1 << (bus % 128);
    }

    /// Takes the bus with the lowest number out.
    fn take_first(&mut self) -> Option<u8> {
        for (half, first) in self.0.iter_mut().zip([0, 128]) {
            if *half != 0 {
                let bus = half.trailing_zeros();
                *half &= *half - 1;
                // It is below 128.
                return u8::try_from(bus).ok().map(|bus| bus + first);
            }
        }
        None
    }
}

/// Returns all devices, sorted by their places. `report` hears why some can be missing.
///
/// It always takes the bus with the lowest number that a bridge has named. The bus behind a
/// bridge counts only if its number is above that of the bridge's own bus. So the numbers only go
/// up, no bus comes twice, and the list is sorted.
pub fn search<A: Area>(area: &mut A, buses: Buses, mut report: impl FnMut(Problem)) -> Vec<Found> {
    let mut devices = Vec::new();
    let mut waiting = Set::default();
    waiting.add(buses.first);
    while let Some(bus) = waiting.take_first() {
        let Some(settings) = area.open(Place(u16::from(bus) * PLACES), PLACES) else {
            report(Problem::Unreachable(bus));
            continue;
        };
        let result = search_bus(&settings, bus, &mut devices, |behind| {
            if behind > bus && buses.contains(behind) {
                waiting.add(behind);
            }
        });
        area.close(settings);
        if let Err(problem) = result {
            report(problem);
            break;
        }
    }
    devices
}

/// Adds the devices of one bus. `behind` hears of the buses behind its bridges.
///
/// # Errors
/// [`Problem::NoMemory`].
fn search_bus(
    settings: &impl crate::Registers,
    bus: u8,
    devices: &mut Vec<Found>,
    mut behind: impl FnMut(u8),
) -> Result<(), Problem> {
    let mut has_more = false;
    for number in 0..=u8::MAX {
        let is_first = number % 8 == 0;
        if !is_first && !has_more {
            continue;
        }
        let function = Function::at(settings, number);
        let kind = function.kind();
        if is_first {
            // Without its first function, there is no device.
            has_more = kind.is_some() && function.has_more();
        }
        let Some((maker, model)) = kind else {
            continue;
        };
        let place = Place(u16::from_be_bytes([bus, number]));
        devices
            .try_reserve(1)
            .map_err(|_| Problem::NoMemory(place))?;
        devices.push(Found {
            device: Device {
                place,
                maker,
                model,
                class: function.class(),
            },
            is_bridge: function.is_bridge(),
        });
        if let Some(bus) = function.bus_behind() {
            behind(bus);
        }
    }
    Ok(())
}
