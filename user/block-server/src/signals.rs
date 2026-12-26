//! What can wake the server.

/// The bit for the end of a program that the server watches: its client, or `clock`.
pub const GONE: u64 = 1 << 0;

/// The bit for an interrupt of the disk.
pub const INTERRUPT: u64 = 1 << 1;

/// The bit for the alarm at `clock`.
pub const ALARM: u64 = 1 << 2;

/// The Notification of the server, and the counter of the processor. The program has the real
/// things, and a test has imitations.
pub trait Signals {
    /// Waits until somebody has signalled, and returns all bits: [`GONE`], [`INTERRUPT`] and
    /// [`ALARM`]. `None` if that is not possible any more.
    fn wait(&mut self) -> Option<u64>;

    /// Allows the next interrupt, after one has come.
    fn acknowledge(&mut self);

    /// Reads the counter. [`clock_rate`](runtime::root::Root::clock_rate) says how fast it runs.
    fn counter(&mut self) -> u64;

    /// Lets others run for a moment, if they can.
    fn rest(&mut self);
}
