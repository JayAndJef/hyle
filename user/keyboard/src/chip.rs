//! The controller chip between the computer and a PS/2 keyboard, known as the 8042.
//!
//! It has two ports. At the one for commands, the chip also says how far it is. Through the one
//! for data come the bytes of the keyboard, those of a mouse, and the answers of the chip.

use core::fmt;

/// How often the server asks the chip whether it is ready, before it gives up.
///
/// Asking takes the kernel and the chip about one millionth of a second, so this is about a
/// tenth of a second. A chip needs far less.
pub const TRIES: u32 = 100_000;

/// How many bytes the server reads for one interrupt. A key has at most six, and the next one
/// takes about a thousandth of a second to arrive. So only a broken chip has more.
pub const MAX_BYTES: usize = 64;

/// The status: there is a byte to read.
const HAS_BYTE: u8 = 1;
/// The status: the chip has not used the last byte or command yet.
const IS_BUSY: u8 = 1 << 1;
/// The status: the byte to read comes from the mouse.
const IS_MOUSE: u8 = 1 << 5;
/// What a port returns behind which there is no chip.
const NOTHING: u8 = 0xff;

/// The command that reads the configuration.
const READ_CONFIGURATION: u8 = 0x20;
/// The command that changes the configuration to the next byte.
const WRITE_CONFIGURATION: u8 = 0x60;
/// The command that turns the port of the mouse off.
const MOUSE_OFF: u8 = 0xa7;
/// The command that turns the port of the keyboard off.
const KEYBOARD_OFF: u8 = 0xad;
/// The command that turns the port of the keyboard on.
const KEYBOARD_ON: u8 = 0xae;
/// A byte for the keyboard itself: it shall send its keys.
const SEND_KEYS: u8 = 0xf4;

/// The configuration: the keyboard interrupts.
const KEYBOARD_INTERRUPTS: u8 = 1;
/// The configuration: the mouse interrupts.
const MOUSE_INTERRUPTS: u8 = 1 << 1;
/// The configuration: the port of the keyboard is off.
const KEYBOARD_IS_OFF: u8 = 1 << 4;
/// The configuration: the port of the mouse is off.
const MOUSE_IS_OFF: u8 = 1 << 5;
/// The configuration: the chip translates scancode set 2 into set 1.
const TRANSLATES: u8 = 1 << 6;

/// The chip with its two ports and its interrupt. The binary has the real one, and tests have
/// imitations.
pub trait Chip {
    /// Reads how far the chip is, from port 0x64.
    fn status(&mut self) -> u8;

    /// Reads a byte from port 0x60, which takes it out of the chip.
    fn read(&mut self) -> u8;

    /// Sends a command to port 0x64.
    fn command(&mut self, command: u8);

    /// Sends a byte to port 0x60.
    fn write(&mut self, byte: u8);

    /// Tells the kernel that the interrupt has been served.
    fn acknowledge(&mut self);
}

/// Why the chip could not be set up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// There is no such chip.
    Missing,
    /// It never took a command.
    Busy,
    /// It always had another byte to read.
    Full,
    /// It did not say how it is configured.
    Silent,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "this computer has no PS/2 controller",
            Self::Busy => "the PS/2 controller takes no commands",
            Self::Full => "the PS/2 controller sends bytes without end",
            Self::Silent => "the PS/2 controller does not answer",
        })
    }
}

/// Prepares the chip, whatever the firmware has left: the mouse is off, and the keyboard is on,
/// interrupts, and arrives in scancode set 1. Bytes that were waiting in the chip are lost.
///
/// It waits at most for [`TRIES`] questions at a time, and gives up after the first wait that
/// was too long. Then it turns the keyboard on again, in the hope that the firmware has done
/// the rest. So a server can go on after an error. It may never hear of a key, though.
///
/// # Errors
/// [`Problem`] says what the chip did not do.
pub fn set_up(chip: &mut impl Chip) -> Result<(), Problem> {
    if chip.status() == NOTHING {
        return Err(Problem::Missing);
    }
    let result = configure(chip);
    if result.is_err() {
        // If this does not work either, there is nothing left to try.
        let _ = command(chip, KEYBOARD_ON);
    }
    result
}

/// Does the work of [`set_up`].
fn configure(chip: &mut impl Chip) -> Result<(), Problem> {
    // Both are off meanwhile. Otherwise a key could be taken for the configuration.
    command(chip, KEYBOARD_OFF)?;
    command(chip, MOUSE_OFF)?;
    let mut waiting = 0..MAX_BYTES;
    while next_byte(chip).is_some() {
        waiting.next().ok_or(Problem::Full)?;
    }

    command(chip, READ_CONFIGURATION)?;
    if !wait(chip, |status| status & HAS_BYTE != 0) {
        return Err(Problem::Silent);
    }
    let old = chip.read();
    // The other bits are of no interest, so they stay.
    let new = (old | KEYBOARD_INTERRUPTS | MOUSE_IS_OFF | TRANSLATES)
        & !(MOUSE_INTERRUPTS | KEYBOARD_IS_OFF);
    command(chip, WRITE_CONFIGURATION)?;
    write(chip, new)?;
    command(chip, KEYBOARD_ON)?;
    // Some firmware leaves the keyboard silent. Its answer arrives like a key, and stands for
    // none.
    write(chip, SEND_KEYS)
}

/// Asks the chip until its status is right. Returns `false` if that takes too long.
fn wait(chip: &mut impl Chip, is_right: impl Fn(u8) -> bool) -> bool {
    (0..TRIES).any(|_| is_right(chip.status()))
}

/// Sends a command as soon as the chip can take one.
fn command(chip: &mut impl Chip, command: u8) -> Result<(), Problem> {
    if !wait(chip, |status| status & IS_BUSY == 0) {
        return Err(Problem::Busy);
    }
    chip.command(command);
    Ok(())
}

/// Sends a byte as soon as the chip can take one.
fn write(chip: &mut impl Chip, byte: u8) -> Result<(), Problem> {
    if !wait(chip, |status| status & IS_BUSY == 0) {
        return Err(Problem::Busy);
    }
    chip.write(byte);
    Ok(())
}

/// Reads the next byte, without waiting for one. Returns `None` if there is none, and
/// `Some(None)` for a byte of the mouse, which nobody wants.
pub(crate) fn next_byte(chip: &mut impl Chip) -> Option<Option<u8>> {
    let status = chip.status();
    if status & HAS_BYTE == 0 {
        return None;
    }
    // It must be read in any case, because the chip sends no other before.
    let byte = chip.read();
    Some((status & IS_MOUSE == 0).then_some(byte))
}
