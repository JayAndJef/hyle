//! The driver for USB controllers with xHCI, and for the keyboards behind them. It is the program
//! `usb`, as `docs/spec/usb.md` specifies it.
#![no_std]
#![forbid(unsafe_code)]

mod driver;
mod hardware;
mod outcome;
mod settings;

pub use driver::{Usb, start};
pub use hardware::{Hardware, Page, Signals};
pub use outcome::End;
pub use settings::{Mistake, Settings};
