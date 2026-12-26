//! One attempt to carry out a command: 31 bytes with the command, the data, and 13 bytes with the
//! status, as "USB Mass Storage, Bulk-Only Transport 1.0" says. "Section 6.3" means that text.

use protocol::usb_devices::Ending;

use crate::command::{Command, Moves};
use crate::line::{Done, Line, Lost, Order};
use crate::number::{narrow, number_32};
use crate::trouble::Trouble;

/// How many bytes the status has.
const STATUS: usize = 13;

/// The bytes that move with a command.
#[derive(Debug)]
pub enum Data<'a> {
    /// None.
    None,
    /// Room for what comes from the device.
    In(&'a mut [u8]),
    /// What goes to the device.
    Out(&'a [u8]),
}

/// How a command has ended, if both sides are still in step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The device says that it has worked.
    Passed {
        /// How many bytes have moved.
        moved: usize,
        /// How many bytes less than ordered count, as the device says.
        missing: u32,
    },
    /// The device says that it has failed. Only another command says why.
    Failed,
}

/// Why nobody knows how a command has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Broken {
    /// The device is not there any more.
    Lost(Lost),
    /// The device has to be reset before the next command.
    OutOfStep(Trouble),
}

impl From<Lost> for Broken {
    fn from(lost: Lost) -> Self {
        Self::Lost(lost)
    }
}

/// Counts the commands.
#[derive(Debug, Default)]
pub struct Transport {
    /// The number of the last command.
    number: u32,
}

impl Transport {
    /// Carries out a command. `data` has the direction and size that the command says.
    ///
    /// # Errors
    /// Every reason in [`Broken`]. If `data` does not fit, both sides have lost step.
    pub fn carry_out(
        &mut self,
        line: &mut impl Line,
        command: &Command,
        data: &mut Data<'_>,
    ) -> Result<Status, Broken> {
        self.number = self.number.wrapping_add(1);
        let wrapped = command.wrap(self.number);
        let done = line.order(Order::Send(&wrapped))?;
        // Refusing the command means "reset me" (section 6.6.1).
        check(done.ending)?;
        if done.bytes != wrapped.len() {
            return Err(Broken::OutOfStep(Trouble::LostStep));
        }
        let moved = move_data(line, command, data)?;
        self.receive_status(line, moved)
    }

    /// Receives and checks the status.
    fn receive_status(&self, line: &mut impl Line, moved: usize) -> Result<Status, Broken> {
        let mut status = [0; STATUS];
        let mut done = line.order(Order::Receive(&mut status))?;
        if done.ending == Ending::Refused {
            // The device may do that once (section 6.7.2).
            clear(line, Order::ClearReceiving)?;
            status = [0; STATUS];
            done = line.order(Order::Receive(&mut status))?;
        }
        check(done.ending)?;
        let is_valid = done.bytes == STATUS
            && status.starts_with(b"USBS")
            && number_32(&status, 4) == Some(self.number);
        if !is_valid {
            return Err(Broken::OutOfStep(Trouble::WrongStatus));
        }
        match status.last() {
            Some(0) => Ok(Status::Passed {
                moved,
                missing: number_32(&status, 8).unwrap_or(0),
            }),
            Some(1) => Ok(Status::Failed),
            // 2 means that, and everything above means nothing.
            _ => Err(Broken::OutOfStep(Trouble::LostStep)),
        }
    }
}

/// Returns how many bytes a command moves.
fn size(command: &Command) -> usize {
    match command.moves() {
        Moves::Nothing => 0,
        Moves::In(bytes) | Moves::Out(bytes) => narrow(bytes.into()),
    }
}

/// Moves the data of a command. Returns how many bytes have moved.
fn move_data(
    line: &mut impl Line,
    command: &Command,
    data: &mut Data<'_>,
) -> Result<usize, Broken> {
    let (done, clearing) = match (command.moves(), data) {
        (Moves::In(_), Data::In(room)) if room.len() == size(command) => {
            (line.order(Order::Receive(room))?, Order::ClearReceiving)
        }
        (Moves::Out(_), Data::Out(bytes)) if bytes.len() == size(command) => {
            (line.order(Order::Send(bytes))?, Order::ClearSending)
        }
        // Nothing moves. If command and data did not fit together, the device would wait for the
        // data. The answer to that is a reset.
        (Moves::Nothing, _) => return Ok(0),
        _ => return Err(Broken::OutOfStep(Trouble::LostStep)),
    };
    let Done { ending, bytes } = done;
    if ending == Ending::Refused {
        // The device has less data, or wants no more (section 6.7). The status says the rest.
        clear(line, clearing)?;
    } else {
        check(ending)?;
    }
    Ok(bytes)
}

/// Clears an endpoint that stands still.
fn clear(line: &mut impl Line, order: Order<'_>) -> Result<(), Broken> {
    check(line.order(order)?.ending)
}

/// Returns why an order has not worked.
const fn check(ending: Ending) -> Result<(), Broken> {
    Err(Broken::OutOfStep(match ending {
        Ending::Worked => return Ok(()),
        Ending::Refused => Trouble::Stalls,
        Ending::LineFailed => Trouble::Line,
        Ending::TookTooLong => Trouble::NoAnswer,
    }))
}
