//! The power server, as `docs/spec/power.md` specifies it: it restarts the computer
//! and switches it off.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call |
//! | `src/settings.rs` | What `init` tells it |
//! | `src/bin/server.rs` | The program around the server, with the real ports |
//! | `tests/server.rs`, `tests/switching_off.rs` | Its tests, for any system |
//!
//! While it waits for the computer to go off, it uses the processor without a pause. That takes
//! 100 ms at most for a restart, and 8 seconds for switching off. Others still
//! get their shares of the time meanwhile, but not what is left over.
#![no_std]
#![forbid(unsafe_code)]

mod settings;

pub use settings::{Mistake, Settings};

use protocol::Error;
use protocol::power::{Answer, Request, VERSION};
use protocol::programs::{ClockRate, PowerOff};
use runtime::server::{Call, Outcome, Server};

/// The devices that the server needs.
pub trait Device {
    /// Writes to the port 0xcf9.
    fn write(&mut self, value: u8);

    /// Reads 16 bits from a control port, which is one of those in [`PowerOff`].
    fn read_16(&mut self, port: u16) -> u16;

    /// Writes 16 bits to a control port.
    fn write_16(&mut self, port: u16, value: u16);

    /// Writes 8 bits to the command port.
    fn write_8(&mut self, port: u16, value: u8);

    /// Reads the counter of the processor.
    fn counter(&mut self) -> u64;
}

/// The bit that asks for a restart of the whole computer, and not only of the processor.
const WHOLE: u8 = 1 << 1;

/// The bit that begins the restart when it goes from 0 to 1.
const BEGIN: u8 = 1 << 2;

/// Which part of a second the server waits for the restart.
const PART: u64 = 10;

/// The bit of the first control port that says that the system has the control ports, and not
/// the firmware any more.
const IS_HANDED_OVER: u16 = 1 << 0;

/// Where the number for "off" starts in a control port.
const KIND_SHIFT: u16 = 10;

/// The bits of this number.
const KIND: u16 = 0b111 << KIND_SHIFT;

/// The bit that lets the computer change to the state with this number.
const CHANGE: u16 = 1 << 13;

/// How many seconds the firmware has to hand the ports over.
const HAND_OVER_SECONDS: u64 = 3;

/// How many seconds the computer has to switch itself off.
const OFF_SECONDS: u64 = 5;

/// The server. `D` has the ports and the counter, or is a stand-in for them.
#[derive(Debug)]
pub struct PowerServer<D> {
    /// The ports and the counter.
    device: D,
    /// How fast the counter counts.
    rate: ClockRate,
    /// How to switch the computer off, if anybody knows it.
    power_off: Option<PowerOff>,
}

impl<D: Device> PowerServer<D> {
    /// Does nothing before somebody asks.
    pub const fn new(device: D, rate: ClockRate, power_off: Option<PowerOff>) -> Self {
        Self {
            device,
            rate,
            power_off,
        }
    }

    /// Restarts the computer. Returns only if that has not worked.
    fn restart(&mut self) {
        self.device.write(WHOLE);
        self.device.write(WHOLE | BEGIN);
        self.wait(self.rate.per_second / PART, |_| false);
    }

    /// Switches the computer off, in the steps of the page. Returns only if that has not worked,
    /// or if nobody knows how.
    fn switch_off(&mut self) {
        // Without a first port, nobody knows how.
        let known = self.power_off.filter(|own| own.control_a != 0);
        let Some(power_off) = known else {
            return;
        };
        let first = power_off.control_a;
        let is_handed_over = move |device: &mut D| device.read_16(first) & IS_HANDED_OVER != 0;
        if power_off.command != 0 && !is_handed_over(&mut self.device) {
            self.device.write_8(power_off.command, power_off.enable);
            // Some computers never say so, and can be switched off all the same.
            self.wait(self.seconds(HAND_OVER_SECONDS), is_handed_over);
        }

        let second = (power_off.control_b != 0).then_some(power_off.control_b);
        let first = self.prepare(first, power_off.kind_a);
        let second = second.map(|port| self.prepare(port, power_off.kind_b));
        for (port, value) in [Some(first), second].into_iter().flatten() {
            self.device.write_16(port, value | CHANGE);
        }
        self.wait(self.seconds(OFF_SECONDS), |_| false);
    }

    /// Puts the number for "off" into a control port, but does not let the computer change its
    /// state yet. Returns the port with the value that it has now.
    fn prepare(&mut self, port: u16, kind: u8) -> (u16, u16) {
        let kept = self.device.read_16(port) & !(KIND | CHANGE);
        let value = kept | (u16::from(kind) << KIND_SHIFT);
        self.device.write_16(port, value);
        (port, value)
    }

    /// Returns how far the counter goes in so many seconds.
    const fn seconds(&self, seconds: u64) -> u64 {
        self.rate.per_second.saturating_mul(seconds)
    }

    /// Waits until this holds, or until the counter has gone so far.
    fn wait(&mut self, pause: u64, mut is_done: impl FnMut(&mut D) -> bool) {
        let start = self.device.counter();
        while !is_done(&mut self.device) && self.device.counter().wrapping_sub(start) < pause {
            core::hint::spin_loop();
        }
    }
}

impl<D: Device> Server for PowerServer<D> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        _call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        match request {
            Request::Describe => Ok(Outcome::Answer(Answer::Describe { version: VERSION })),
            Request::Restart => {
                self.restart();
                Err(Error::NotFound)
            }
            Request::SwitchOff => {
                self.switch_off();
                Err(Error::NotFound)
            }
        }
    }
}
