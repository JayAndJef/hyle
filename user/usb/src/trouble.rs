//! What can go wrong: with the controller, which ends the program, and with one device, which does
//! not.

use core::fmt;

use protocol::Failure;

use crate::outcome::End;

/// Why the program has to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trouble {
    /// `init` has not said which interrupt it has.
    NoNumber,
    /// `pci` does not let the driver read the settings of the controller.
    NoSettings,
    /// The registers lie where the driver may not use them.
    Outside,
    /// The root program gives the driver no RAM for the controller.
    NoMemory(Failure),
    /// The root program does not say how to send the interrupt.
    NoMessage(Failure),
    /// `pci` does not switch the controller on.
    NotSwitchedOn(Failure),
    /// The kernel does not let the driver use its interrupt.
    NoInterrupt(abi::Error),
    /// The firmware has given the registers no address.
    NoRegisters,
    /// The controller says something about itself that cannot be.
    Senseless,
    /// It cannot send interrupts as messages.
    NoMessages,
    /// Its Pages do not have 4,096 bytes.
    OtherPages,
    /// It wants more Pages for itself than the driver can get.
    ManyPages(u32),
    /// It takes only addresses with 32 bits, and some RAM of the driver lies above.
    HighMemory,
    /// All bits of a register are ones: the controller is not there any more, or sleeps.
    Gone,
    /// It has not stopped, not finished the reset, or not become ready in time.
    NotReset,
    /// It does not start to run.
    NotStarted,
    /// It has stopped by itself.
    Stopped,
    /// It says that it is broken. The number has the bits of its register for the status.
    Broken(u32),
    /// It does not give up a command.
    Hangs,
    /// It does not forget a device.
    NotForgotten,
    /// It does not stop an endpoint.
    NotStopped,
    /// It has given two devices the same number, or one that does not exist.
    WrongSlot(u8),
}

impl Trouble {
    /// Returns how the program ends.
    pub(crate) const fn end(self) -> End {
        match self {
            Self::NoNumber
            | Self::NoSettings
            | Self::Outside
            | Self::NoMemory(_)
            | Self::NoMessage(_)
            | Self::NotSwitchedOn(_)
            | Self::NoInterrupt(_) => End::CannotStart,
            Self::NoRegisters
            | Self::Senseless
            | Self::NoMessages
            | Self::OtherPages
            | Self::ManyPages(_)
            | Self::HighMemory => End::Unusable,
            Self::Gone
            | Self::NotReset
            | Self::NotStarted
            | Self::Stopped
            | Self::Broken(_)
            | Self::Hangs
            | Self::NotForgotten
            | Self::NotStopped
            | Self::WrongSlot(_) => End::Broken,
        }
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoNumber => "it needs the setting `interrupt`",
            Self::NoSettings => "`pci` does not let it read the settings of the controller",
            Self::Outside => "it may not use the registers of the controller",
            Self::NoMemory(failure) => {
                return write!(f, "it gets no RAM for the controller: {failure:?}");
            }
            Self::NoMessage(failure) => {
                return write!(f, "nobody says how to send its interrupt: {failure:?}");
            }
            Self::NotSwitchedOn(failure) => {
                return write!(f, "`pci` does not switch the controller on: {failure:?}");
            }
            Self::NoInterrupt(error) => {
                return write!(f, "it cannot use its interrupt: {error:?}");
            }
            Self::NoRegisters => "the registers of the controller have no address",
            Self::Senseless => "what the controller says about itself makes no sense",
            Self::NoMessages => "the controller cannot send interrupts as messages",
            Self::OtherPages => "the controller cannot use Pages of 4,096 bytes",
            Self::ManyPages(pages) => {
                return write!(f, "the controller wants {pages} Pages, and 128 are allowed");
            }
            Self::HighMemory => "the controller cannot use RAM above 4 GiB",
            Self::Gone => "the controller is gone",
            Self::NotReset => "the controller has not finished a reset in time",
            Self::NotStarted => "the controller does not start",
            Self::Stopped => "the controller has stopped by itself",
            Self::Broken(status) => {
                return write!(f, "the controller is broken, with the status {status:#x}");
            }
            Self::Hangs => "the controller does not give up a command",
            Self::NotForgotten => "the controller does not forget a device",
            Self::NotStopped => "the controller does not stop an endpoint",
            Self::WrongSlot(slot) => {
                return write!(
                    f,
                    "the controller has given a device the wrong number {slot}"
                );
            }
        })
    }
}

/// Why something with a device has failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    /// Its port does not switch on after a reset.
    Port,
    /// Nobody knows how fast it is.
    Speed,
    /// It has not answered in time.
    Late,
    /// It has refused a request (a "stall").
    Refused,
    /// What it says about itself makes no sense.
    Senseless,
    /// The controller has ended a request or a command with this code (section 6.4.5 of xHCI
    /// 1.2).
    Code(u8),
    /// The hub to which it is connected does not reset its port.
    Hub,
    /// The controller cannot go on with it after an error.
    Stuck,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Port => "its port stays off after a reset",
            Self::Speed => "its speed is unknown",
            Self::Late => "it does not answer in time",
            Self::Refused => "it refuses a request that it must know",
            Self::Senseless => "what it says about itself makes no sense",
            Self::Code(code) => return write!(f, "the controller reports the error {code}"),
            Self::Hub => "its hub does not reset the port",
            Self::Stuck => "the controller cannot go on after an error",
        })
    }
}
