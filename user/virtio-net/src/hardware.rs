//! What the driver needs from outside. The program has the real things, and a test imitations,
//! which can lie.

use core::fmt;

use protocol::Failure;
use protocol::network_cards::{Answer, Request};

/// The card, the time, the log, and the server `net`.
///
/// The card itself is the trait [`virtio::Hardware`], with [`virtio::Page`] for its registers. RAM
/// that the card can use is not here: the driver gets it with
/// [`device_pages`](runtime::root::Root::device_pages), and an imitation finds it with the function
/// of the same name of the stand-in for the root program.
///
/// Only [`pause`](Self::pause) may take long.
pub trait Hardware: virtio::Hardware {
    /// Returns how much time has passed since some moment, in millionths of a second. It never
    /// goes back, and goes on without a clock too.
    ///
    /// On some computers, it stands still while the processor sleeps. Then it is late, but never
    /// early. When an alarm comes, it counts the whole time of the alarm.
    fn now(&mut self) -> u64;

    /// Lets at least so many thousandths of a second pass. The driver calls it only while it waits
    /// for a reset. It works without a clock too.
    fn pause(&mut self, milliseconds: u32);

    /// Sets the alarm of the program at the clock, in thousandths of a second from now. It replaces
    /// the one before, comes once as [`Signals::alarm`], and is never early.
    ///
    /// If the program is not connected to a clock, this connects it first. Returns `false` if there
    /// is no clock. Then no alarm is set.
    fn set_alarm(&mut self, milliseconds: u32) -> bool;

    /// Writes a line to the log, without a line break at its end.
    fn log(&mut self, line: fmt::Arguments<'_>);

    /// Connects to the server that offers `network-cards` now, and forgets the one before. Then
    /// asks to be told when it ends, calls [`listen`](Request::Listen), and asks for its buffer,
    /// which has at least [`BUFFER_PAGES`](protocol::network_cards::BUFFER_PAGES) Pages. From now on,
    /// [`Signals::net_signalled`] and [`Signals::net_ended`] can come.
    ///
    /// # Errors
    /// [`Error::NotFound`](protocol::Error::NotFound) if there is none, and others of the root
    /// program and of the server. Then the driver is connected to none.
    fn connect_net(&mut self) -> Result<(), Failure>;

    /// Asks the server. The driver uses only [`Request::Arrived`], [`Request::Gone`],
    /// [`Request::Cable`] and [`Request::Exchange`]. It never connects by itself.
    ///
    /// # Errors
    /// [`Error::Gone`](protocol::Error::Gone) if the server has ended or the driver has not
    /// connected to it. The others are those of the server, or [`Failure::Malformed`].
    fn ask_net(&mut self, request: Request) -> Result<Answer, Failure>;

    /// Copies bytes out of the buffer of the server, from byte `place` on. The driver names only
    /// places that exist, and only after a successful [`Request::Exchange`].
    fn read_buffer(&mut self, place: u64, copy: &mut [u8]);

    /// Copies bytes into this buffer, from byte `place` on. The driver names only places that exist.
    fn write_buffer(&mut self, place: u64, bytes: &[u8]);
}

/// Why the program was woken. Several reasons can come together. None of them is a signal without a
/// reason, which does no harm.
///
/// **An interrupt of the card is not here,** because the driver looks at the card each time. The
/// program allows the next interrupt before that, so that none is missed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Signals {
    /// The alarm has come.
    pub alarm: bool,
    /// The clock has ended at which the alarm was set. So the alarm does not come any more.
    pub clock_ended: bool,
    /// The server has signalled: perhaps there are packets to send.
    pub net_signalled: bool,
    /// The server has ended to which the driver was connected.
    pub net_ended: bool,
}
