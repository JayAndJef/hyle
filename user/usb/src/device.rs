//! The devices that the driver knows, and in which state each one is.

use core::fmt;

use crate::descriptors::{Configuration, Endpoint, HubFacts, Names, Pair};
use crate::hardware::Service;
use crate::keys::Keys;
use crate::path::Path;
use crate::place::Side;
use crate::speed::Speed;
use crate::timer::Timer;

/// A device at a port. It is in the list as long as it is connected.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Device {
    /// Where it is.
    pub(crate) path: Path,
    /// When it came, or when it failed the last time. The lowest number is next.
    pub(crate) order: u64,
    /// How many attempts have failed.
    pub(crate) failures: u8,
    /// What happens with it.
    pub(crate) state: State,
    /// The number of its place, while it has one.
    pub(crate) place: Option<usize>,
    /// How fast it is. Only right after a reset of its port.
    pub(crate) speed: Speed,
    /// Which device it is, once it has said so.
    pub(crate) names: Names,
    /// Whether its port is on. While nobody uses it, it must be off, because the device could
    /// answer in the place of another one.
    ///
    /// Always `false` at a port of USB 3. There, each packet goes only to its port, so nobody can
    /// answer in the place of another one. And such a port says that nothing is connected while it
    /// is off, so nobody would hear when the device is pulled out.
    pub(crate) is_on: bool,
    /// Until when the port of the controller may take to go off, after the driver has said so.
    pub(crate) switching: Option<Timer>,
    /// Whether nobody has used it since it was connected. Then a port of USB 3 needs no reset.
    pub(crate) is_fresh: bool,
    /// Whether the log says when it is gone.
    pub(crate) is_known: bool,
    /// How often `usb-devices` has ended while it had this device.
    pub(crate) server_ends: u8,
    /// Whether `usb-disks` never gets it any more: it did not want the device or has passed it on,
    /// or `usb-devices` had it already.
    pub(crate) skips_disks: bool,
    /// Why it keeps the driver from calling [`looked`](crate::looked). `None` once it was offered, or
    /// has said that it is neither a hub nor a device with storage. The next attempts do not change
    /// that, unless it then says something else.
    pub(crate) doubt: Option<Doubt>,
    /// Whether an attempt has failed after the driver had asked for a further configuration, or one
    /// could not be read. The next attempts do not ask for them again.
    pub(crate) skips_rest: bool,
}

/// Why nobody knows yet whether the right stick is at this port. If there are several reasons, the
/// last one of this list counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Doubt {
    /// The device has not said what it is.
    Silent,
    /// It is a stick, and was not offered yet.
    Stick,
    /// A configuration is too long, or makes no sense from some place on.
    Unread,
    /// It has more configurations than the driver reads.
    Many,
    /// One of its further configurations could not be read.
    Failed,
    /// It is a hub, and perhaps not everything behind it is known.
    Hub,
    /// It is a hub with more ports than the driver can use.
    Ports,
    /// It has storage that the driver does not use.
    Storage,
}

impl fmt::Display for Doubt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Silent => "it has not said what it is",
            Self::Stick => "it is a stick that does not work yet",
            Self::Hub => "it is a hub, and something behind it can be missing",
            Self::Ports => "it is a hub with more than 15 ports, and Hyle does not see the others",
            Self::Storage => "it has storage that Hyle cannot use",
            Self::Unread => "its description is too long or wrong, and the rest can be storage",
            Self::Many => "it has more than 8 configurations, and the others can have storage",
            Self::Failed => "a further configuration was not readable, and can have storage",
        })
    }
}

/// What happens with a device.
#[derive(Clone, Copy, Debug)]
pub(crate) enum State {
    /// It is new, and must stay for a while.
    New(Timer),
    /// It has stayed, and waits for its turn.
    Waiting,
    /// It is being made ready.
    Preparing(Preparing),
    /// It is a keyboard that works.
    Keyboard(Keyboard),
    /// It is a hub that works.
    Hub(Hub),
    /// It is a stick that is ready.
    Stick(Stick),
    /// It is left alone until it is pulled out, or until there is room if the flag is set.
    Ignored(bool),
}

/// A device that is being made ready.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Preparing {
    /// The time for all of it.
    pub(crate) timer: Timer,
    /// What comes next, or is in progress.
    pub(crate) step: Step,
    /// How long a packet of endpoint 0 can be.
    pub(crate) packet: u16,
    /// What its first configuration says, while the driver reads the further ones.
    pub(crate) first: Option<Configuration>,
    /// Whether the attempt does not count if it fails, because a further configuration could not be
    /// read, or was too slow.
    pub(crate) is_forgiven: bool,
    /// How it will be used, once the driver knows.
    pub(crate) plan: Option<Plan>,
}

impl Preparing {
    /// Begins an attempt, with the time for it.
    pub(crate) const fn new(timer: Timer) -> Self {
        Self {
            timer,
            step: Step::LookAgain,
            packet: 0,
            first: None,
            is_forgiven: false,
            plan: None,
        }
    }
}

/// How a device will be used.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Plan {
    /// The number of its configuration.
    pub(crate) configuration: u8,
    /// What it is.
    pub(crate) kind: Kind,
}

/// What a device is that the driver can use.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Kind {
    /// A keyboard: the number of its interface, and where the reports come from.
    Keyboard(u8, Endpoint),
    /// A hub: where the reports come from, and what it says about itself, once it has.
    Hub(Endpoint, Option<HubFacts>),
    /// A stick.
    Stick(Pair),
}

/// The steps in which a device gets ready, in this order.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Step {
    /// The driver looks at its port once more: is it still there?
    LookAgain,
    /// Its port trains the connection by itself (only USB 3).
    Train(Timer),
    /// Its port must be reset.
    ResetPort,
    /// Its port is being reset.
    PortReset(Timer),
    /// It rests after that.
    RestAfterReset(Timer),
    /// The controller gives it a slot.
    TakeSlot,
    /// The controller gives it an address.
    SetAddress,
    /// It rests after that.
    RestAfterAddress(Timer),
    /// It sends the start of its description.
    ReadStart,
    /// The controller hears how long the packets can be.
    SetPacketSize,
    /// It sends the whole description.
    ReadDevice,
    /// It sends the start of the configuration with this number. The first one has the number 0.
    ReadHead(u8),
    /// It sends so many bytes of this configuration.
    ReadConfiguration(u8, u16),
    /// The controller begins to use the endpoints of a keyboard or a stick.
    AddEndpoints,
    /// The device begins to use its configuration.
    Choose,
    /// A hub describes itself.
    ReadHub,
    /// The controller begins to use the endpoint for reports of a hub.
    AddHub,
    /// A keyboard chooses the "boot" protocol.
    BootProtocol,
    /// A keyboard reports only changes from now on.
    OnlyChanges,
}

impl Step {
    /// Returns whether it reads a configuration behind the first one.
    pub(crate) const fn is_further(self) -> bool {
        matches!(self, Self::ReadHead(1..) | Self::ReadConfiguration(1.., _))
    }

    /// Returns the time of this step, if it has one of its own. Commands and requests have theirs
    /// elsewhere.
    pub(crate) const fn timer(&mut self) -> Option<&mut Timer> {
        match self {
            Self::Train(timer)
            | Self::PortReset(timer)
            | Self::RestAfterReset(timer)
            | Self::RestAfterAddress(timer) => Some(timer),
            _ => None,
        }
    }
}

/// A keyboard that works.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Keyboard {
    /// Where the reports come from.
    pub(crate) endpoint: Endpoint,
    /// The keys that are held down.
    pub(crate) keys: Keys,
    /// How many reports in a row have failed.
    pub(crate) errors: u8,
}

/// A stick that is ready. What happens with it is up to the server that has it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stick {
    /// The server that has it, and the number that this one knows. `None` if none has it.
    pub(crate) owner: Option<(Service, u64)>,
}

/// A hub that works.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Hub {
    /// Where the reports come from.
    pub(crate) endpoint: Endpoint,
    /// How long its ports need until their power is there, in thousandths of a second.
    pub(crate) power_time: u16,
    /// All ports that count. Bit 1 stands for port 1.
    pub(crate) ports: u16,
    /// The ports that need power.
    pub(crate) without_power: u16,
    /// The ports that are waiting for it.
    pub(crate) powered: u16,
    /// Until when they wait.
    pub(crate) power_timer: Option<Timer>,
    /// The ports to look at. Bit 0 stands for the hub itself.
    pub(crate) unseen: u16,
    /// What was seen last, while the hub hears that the driver knows of the changes.
    pub(crate) seen: Option<Seen>,
    /// The request that the hub has.
    pub(crate) question: Option<Question>,
    /// How many reports in a row have failed.
    pub(crate) errors: u8,
    /// How many requests in a row have failed.
    pub(crate) failures: u8,
}

impl Hub {
    /// Returns whether a port still waits for its power, or for a look. All looks that the driver
    /// has asked for are over if not.
    pub(crate) const fn is_busy(&self) -> bool {
        self.without_power != 0
            || self.powered != 0
            || self.power_timer.is_some()
            || self.unseen != 0
            || self.seen.is_some()
            || matches!(self.question, Some(Question::Look(_)))
    }

    /// Returns whether the driver is looking at this port.
    pub(crate) fn is_looking_at(&self, port: u8) -> bool {
        matches!(self.question, Some(Question::Look(other)) if other == port)
            || self.seen.is_some_and(|seen| seen.port == port)
    }
}

/// How a port of a hub is, or the hub itself.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Seen {
    /// The port, or 0 for the hub.
    pub(crate) port: u8,
    /// How it is.
    pub(crate) status: u16,
    /// What has changed since the driver has acted on it the last time.
    pub(crate) changes: u16,
    /// Those changes of which the hub has not heard yet that the driver knows them.
    pub(crate) to_clear: u16,
    /// How often the driver has looked, because something has changed each time.
    pub(crate) looks: u8,
}

/// A request to a hub that works.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Question {
    /// Forgets a job of the slow device with this place, at this endpoint.
    Forget(usize, Side),
    /// Switches a port off.
    Disable(u8),
    /// Resets a port.
    Reset(u8),
    /// Gives a port power.
    Power(u8),
    /// Says how a port is, or with 0 how the hub is.
    Look(u8),
    /// Hears that the driver knows of the change with this bit.
    Clear(u8),
}
