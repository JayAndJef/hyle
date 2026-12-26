//! The driver for NVMe disks. Together with the crate [`block_server`], it is the program `nvme`,
//! as `docs/spec/disk.md` specifies it. It uses one partition, as `docs/spec/partitions.md` says.
//!
//! | File | Has |
//! |---|---|
//! | `src/command.rs` | Every command that the disk can get. **Only here can one be built** |
//! | `src/borders.rs` | The partition, which no command for blocks may leave |
//! | `src/driver.rs` | [`Nvme`]: the reset, getting the disk ready, and the commands of the server |
//! | `src/queue.rs` | The RAM through which the driver and the disk talk about commands |
//! | `src/identify.rs` | What the disk says about itself, checked |
//! | `src/hardware.rs` | The traits [`Hardware`] and [`Page`]: what a test imitates of the device |
//! | `src/layout.rs` | Finding the registers, from the settings of the device |
//! | `src/registers.rs` | Reaching the registers, Page by Page |
//! | `src/trouble.rs` | [`Trouble`]: what can go wrong, for the log |
//! | `src/settings.rs` | The words of the start page |
//! | `src/outcome.rs` | [`start`]: what the program does first, and its code for the end |
//! | `src/bin/server.rs` | The program, with the real device |
//! | `tests/server/` | Tests of the driver and of the whole server, for any system |
//!
//! `docs/design/nvme.md` explains how a block gets from the disk into a program. Everything about
//! the disk comes from these specifications of NVM Express:
//!
//! - Base Specification, revision 1.4c. "Section 3.1.5" means this one.
//! - Base Specification, revision 2.1, and NVM Command Set Specification, revision 1.1. The
//!   driver keeps to what is the same in both, and the comments name the differences.
#![no_std]
#![forbid(unsafe_code)]

mod borders;
mod command;
mod driver;
mod hardware;
mod identify;
mod layout;
mod outcome;
mod queue;
mod registers;
mod settings;

mod trouble;

pub use driver::Nvme;
pub use hardware::{Hardware, Page};
pub use outcome::{Outcome, start};
pub use settings::{Mistake, Number, Settings};
pub use trouble::{Trouble, Unreadable};

/// The whole server for an NVMe disk. `H` is the device, `S` are the signals, and `C` is the
/// kernel, or their stand-ins in a test.
pub type NvmeServer<H, S, C = runtime::calls::SystemCalls> =
    block_server::BlockServer<Nvme<H, C>, S, C>;
