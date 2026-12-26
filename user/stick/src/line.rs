//! The way to the device, as everything above it sees it.

/// How long the driver may take for one order, in thousandths of a second. Sticks can be busy for
/// that long while they tidy up.
pub const ORDER_LIMIT: u32 = 30_000;

/// One order for the driver.
#[derive(Debug)]
pub enum Order<'a> {
    /// Sends these bytes, from 1 to 65,536.
    Send(&'a [u8]),
    /// Receives at most so many bytes as there is room, from 1 to 65,536.
    Receive(&'a mut [u8]),
    /// Resets the part of the device that carries out commands, and clears both endpoints.
    Reset,
    /// Clears the endpoint for sending.
    ClearSending,
    /// Clears the endpoint for receiving.
    ClearReceiving,
}

/// How an order has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Done {
    /// Whether it has worked, as the driver says.
    pub ending: protocol::usb_devices::Ending,
    /// How many bytes have moved. Never more than ordered.
    pub bytes: usize,
}

/// Why there is no way to the device any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    /// Somebody has pulled it out, or its driver has ended.
    Gone,
    /// The driver has not said in time how an order has ended.
    Silent,
    /// The time for the work as a whole is over.
    Late,
    /// The server cannot receive anything any more, so the program must end.
    Stopped(abi::Error),
}

/// The way to one device, and the time.
///
/// **Whoever implements it takes messages in each of the functions that can fail.** So the clients
/// of the server never wait for a device.
///
/// After an error, every later call fails too, until there is another device.
pub trait Line {
    /// Gives an order to the driver, and waits for its end.
    ///
    /// # Errors
    /// Every reason in [`Lost`].
    fn order(&mut self, order: Order<'_>) -> Result<Done, Lost>;

    /// Waits so many thousandths of a second. Without a clock, it returns at once.
    ///
    /// # Errors
    /// Every reason in [`Lost`] but [`Lost::Silent`].
    fn pause(&mut self, milliseconds: u32) -> Result<(), Lost>;

    /// Takes the messages that have come. For work that needs no device for a while.
    ///
    /// # Errors
    /// As for [`pause`](Self::pause).
    fn take_messages(&mut self) -> Result<(), Lost>;

    /// Returns the time in thousandths of a second, since any moment.
    fn now(&mut self) -> u64;
}

/// Passes everything on.
impl<L: Line> Line for &mut L {
    fn order(&mut self, order: Order<'_>) -> Result<Done, Lost> {
        L::order(self, order)
    }

    fn pause(&mut self, milliseconds: u32) -> Result<(), Lost> {
        L::pause(self, milliseconds)
    }

    fn take_messages(&mut self) -> Result<(), Lost> {
        L::take_messages(self)
    }

    fn now(&mut self) -> u64 {
        L::now(self)
    }
}
