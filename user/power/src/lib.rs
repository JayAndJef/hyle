//! The power server, as `docs/spec/power.md` specifies it: it restarts the computer.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call |
//! | `src/bin/server.rs` | The program around the server, with the real port |
//! | `tests/server.rs` | Its tests, for any system |
//!
//! While it waits for the restart, it uses the processor without a pause. That takes 100 ms at
//! most, and nobody has anything important to do in this time.
#![no_std]
#![forbid(unsafe_code)]

use protocol::Error;
use protocol::power::{Answer, Request, VERSION};
use protocol::programs::ClockRate;
use runtime::server::{Call, Outcome, Server};

/// The devices that the server needs.
pub trait Device {
    /// Writes to the port 0xcf9.
    fn write(&mut self, value: u8);

    /// Reads the counter of the processor.
    fn counter(&mut self) -> u64;
}

/// The bit that asks for a restart of the whole computer, and not only of the processor.
const WHOLE: u8 = 1 << 1;

/// The bit that begins the restart when it goes from 0 to 1.
const BEGIN: u8 = 1 << 2;

/// Which part of a second the server waits for the restart.
const PART: u64 = 10;

/// The server. `D` is the port with the counter, or a stand-in for them.
#[derive(Debug)]
pub struct PowerServer<D> {
    /// The port and the counter.
    device: D,
    /// For how long to wait, as the counter counts.
    pause: u64,
}

impl<D: Device> PowerServer<D> {
    /// Does nothing before somebody asks.
    pub const fn new(device: D, rate: ClockRate) -> Self {
        Self {
            device,
            pause: rate.per_second / PART,
        }
    }

    /// Restarts the computer. Returns only if that has not worked.
    fn restart(&mut self) {
        self.device.write(WHOLE);
        self.device.write(WHOLE | BEGIN);
        let start = self.device.counter();
        while self.device.counter().wrapping_sub(start) < self.pause {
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
        }
    }
}
