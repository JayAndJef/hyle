//! Where a device is connected.

use core::fmt;

/// How many hubs can be one behind the other (section 4.1.1 of USB 2.0).
const DEEPEST: u32 = 5;
/// How many bits the port of each hub has in a route.
const PORT_BITS: u32 = 4;
/// The last port of a hub that a route can name.
pub(crate) const LAST_PORT: u8 = 15;

/// A port of the controller, and the ports of all hubs between it and the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Path {
    /// The port of the controller. The first one is 1.
    root: u8,
    /// The ports of the hubs, as the controller wants them: the hub next to the controller has
    /// the lowest 4 bits (the "Route String" in section 6.2.2 of xHCI 1.2).
    route: u32,
    /// How many hubs there are.
    depth: u32,
}

impl Path {
    /// A port of the controller itself.
    pub(crate) const fn new(root: u8) -> Self {
        Self {
            root,
            route: 0,
            depth: 0,
        }
    }

    /// Returns the port of the controller.
    pub(crate) const fn root(self) -> u8 {
        self.root
    }

    /// Returns the ports of the hubs.
    pub(crate) const fn route(self) -> u32 {
        self.route
    }

    /// Returns the port of the hub that is here. `None` if there are too many hubs already, or if
    /// a route cannot name the port.
    pub(crate) fn behind(self, port: u8) -> Option<Self> {
        if self.depth == DEEPEST || !(1..=LAST_PORT).contains(&port) {
            return None;
        }
        Some(Self {
            route: self.route | u32::from(port) << (PORT_BITS * self.depth),
            depth: self.depth + 1,
            ..self
        })
    }

    /// Returns whether another hub fits behind this place, with devices behind it.
    pub(crate) const fn has_room_behind(self) -> bool {
        self.depth < DEEPEST
    }

    /// Returns where the hub is to which this port belongs, and the number of the port. `None`
    /// for a port of the controller.
    pub(crate) fn hub(self) -> Option<(Self, u8)> {
        let depth = self.depth.checked_sub(1)?;
        let shift = PORT_BITS * depth;
        let [port, ..] = (self.route >> shift).to_le_bytes();
        let hub = Self {
            route: self.route & !(u32::MAX << shift),
            depth,
            ..self
        };
        Some((hub, port))
    }

    /// Returns whether this is the same place, or one behind it.
    pub(crate) fn is_at_or_behind(self, other: Self) -> bool {
        let mask = !(u32::MAX << (PORT_BITS * other.depth));
        self.root == other.root && self.depth >= other.depth && self.route & mask == other.route
    }
}

/// Such as `3.2` for port 2 of the hub at port 3.
impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.root)?;
        for hub in 0..self.depth {
            write!(f, ".{}", self.route >> (PORT_BITS * hub) & 0xf)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Path;

    #[test]
    fn a_path_names_each_port() {
        let hub = Path::new(3);
        let device = hub
            .behind(2)
            .and_then(|path| path.behind(15))
            .and_then(|path| path.behind(1));
        let device = device.map(|path| (path.to_string(), path.route()));
        assert_eq!(device, Some(("3.2.15.1".into(), 0x1f2)));
    }

    #[test]
    fn five_hubs_fit_and_no_port_above_15() {
        let mut path = Path::new(1);
        for _ in 0..5 {
            assert!(path.has_room_behind());
            assert_eq!((path.behind(0), path.behind(16)), (None, None));
            path = path.behind(15).unwrap_or(path);
        }
        assert_eq!(path.route(), 0xf_ffff);
        assert!(!path.has_room_behind());
        assert_eq!(path.behind(1), None);
    }

    #[test]
    fn a_path_knows_its_hub_and_what_is_behind() {
        let hub = Path::new(3).behind(2).unwrap_or(Path::new(0));
        let device = hub.behind(7).unwrap_or(hub);
        assert_eq!(device.hub(), Some((hub, 7)));
        assert_eq!(Path::new(3).hub(), None);
        assert!(device.is_at_or_behind(hub) && device.is_at_or_behind(Path::new(3)));
        assert!(hub.is_at_or_behind(hub));
        assert!(!hub.is_at_or_behind(device));
        assert!(!device.is_at_or_behind(Path::new(4)));
        let other = Path::new(3).behind(1).unwrap_or(hub);
        assert!(!device.is_at_or_behind(other) && !other.is_at_or_behind(hub));
    }
}
