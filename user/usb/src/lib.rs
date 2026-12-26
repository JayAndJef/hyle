//! The driver for USB controllers with xHCI, and for the keyboards behind them. It is the program
//! `usb`, as `docs/spec/usb.md` specifies it.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod calls;
pub mod clock;
mod controller;
mod descriptors;
mod device;
mod driver;
mod hardware;
mod hub;
mod keys;
mod layout;
mod log;
mod outcome;
mod path;
mod pipe;
mod place;
mod prepare;
mod ram;
mod registers;
mod request;
mod ring;
mod settings;
mod speed;
mod timer;
mod trouble;
mod typing;

pub use driver::{Usb, start};
pub use hardware::{Hardware, Page, Signals};
pub use outcome::End;
pub use settings::{Mistake, Settings};
