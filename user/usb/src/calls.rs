//! The calls to `pci` and `keyboard` whose operations are new in version 2 of their protocols.
//!
//! **This is a stand-in.** The crate `protocol` gets these operations in another change, as
//! `pci::Request::SwitchOn { address, value }` and `keyboard::Request::Key { usage, is_down }`. When
//! both are there, this file goes, and `src/bin/server.rs` uses those. The messages are the same.

use abi::SlotName;
use protocol::{
    Error, Failure, Message, Name, ProgramNumber, TypedAnswer, TypedRequest, keyboard, pci,
    programs,
};
use runtime::root::{Root, RootCalls};

/// The number of [`Key`].
const KEY: u16 = 18;

/// Tells the keyboard server that a key was pressed or let go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    /// The number of the key in the "HID Usage Tables" for USB, page 7.
    pub usage: u8,
    /// Whether it was pressed.
    pub is_down: bool,
}

/// Lets the controller use RAM, and send its interrupts as messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwitchOn {
    /// Where the one message goes (MSI). With 0, the driver writes its messages into a table
    /// itself (MSI-X).
    pub address: u64,
    /// The value of the message, or 0.
    pub value: u16,
}

/// The server has done it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Done<R>(core::marker::PhantomData<R>);

impl TypedRequest for Key {
    type Answer = Done<Self>;

    fn encode(&self) -> Message {
        let words = [self.usage.into(), self.is_down.into(), 0, 0];
        Message::request(keyboard::NUMBER, KEY, words)
    }

    fn decode(_: &Message) -> Result<Self, Error> {
        Err(Error::UnknownOperation)
    }
}

impl TypedRequest for SwitchOn {
    type Answer = Done<Self>;

    fn encode(&self) -> Message {
        let words = [self.address, self.value.into(), 0, 0];
        Message::request(pci::NUMBER, pci::SWITCH_ON, words)
    }

    fn decode(_: &Message) -> Result<Self, Error> {
        Err(Error::UnknownOperation)
    }
}

impl<R: TypedRequest<Answer = Self>> TypedAnswer for Done<R> {
    type Request = R;

    fn encode(&self) -> Message {
        Message::success([0; 4])
    }

    fn decode(_: &R, message: &Message) -> Result<Self, Failure> {
        let [] = message.results()?;
        Ok(Self(core::marker::PhantomData))
    }
}

/// Connects to the server that offers `service` now, and puts its capability into `slot`. The one
/// that was there goes.
///
/// # Errors
/// [`Error::NotFound`] if there is no such service, and others of the root program.
pub fn connect(
    root: &Root<impl RootCalls>,
    service: &str,
    slot: SlotName,
) -> Result<ProgramNumber, Failure> {
    // After the end of a server, the slot is empty already.
    { root.calls() }.delete(slot);
    let name = Name::new(service).ok_or(Error::NotFound)?;
    let request = programs::Request::Connect { name };
    match root.connection().ask_for_capability(&request, slot)? {
        programs::Answer::Connect { server, .. } => Ok(server),
        _ => Err(Failure::Malformed),
    }
}
