//! The kernel's logic: which objects exist, who may use them, and what each
//! system call changes.
//!
//! This crate decides and the `kernel` crate carries it out. There is no
//! assembly, hardware access, global state or heap here, so all of it runs and
//! is tested on an ordinary computer.
#![no_std]
#![deny(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::missing_docs_in_private_items
    )
)]

pub mod acpi;
pub mod addr;
pub mod boot;
mod bytes;
pub mod calls;
pub mod cap;
pub mod clock;
mod container;
pub mod device;
pub mod elf;
pub mod invariants;
pub mod iommu;
pub mod machine;
#[expect(
    unsafe_code,
    reason = "the one place that turns addresses into memory accesses"
)]
pub mod mem;
mod message;
pub mod ops;
mod paging;
#[cfg(test)]
mod paper;
pub mod processor;
mod queue;
mod request;
mod ring;
pub mod share;
pub mod slot;
#[cfg(test)]
mod testing;
pub mod text;
pub mod thread;
mod tree;
mod untyped;
