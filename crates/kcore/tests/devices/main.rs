//! Tests of what devices can reach, against `docs/spec/device-spaces.md` and what the other
//! pages say about it. They were written from these pages, from AMD's manual 48882 (revision
//! 3.10) and from Intel's manual D51397 (revision 5.20), before their author had seen the code.
//!
//! - `paper` is an IOMMU of AMD on paper. `hand` has tables and commands for it, written by
//!   hand, and `manual` tests one with the other.
//! - `intel` has the same for IOMMUs of Intel, and tests for what is different there. `unit` is
//!   what the paper IOMMUs of both makers have in common.
//! - `model` is the specification as a program, without any table.
//! - `connecting`, `mapping`, `messages`, `areas` and `errors` have one test for each statement.
//!   `example` is the example of the page.
//! - `sequences` compares random programs with the model.
//! - `mistakes` leaves out steps, swaps them or changes bits, and shows that the paper IOMMU
//!   notices.
//!
//! **After every single step of the kernel, all devices try everything.** They may see only what
//! was right before the call or is right after it. When the call returns, only the second counts.
//!
//! `real` connects the tests with `kcore`. `pretend` is a stand-in for it with tables written by
//! hand. Each test runs on both, so if only the core fails, the test itself makes sense.
//! `KCORE_CASES` sets how many random sequences run, and `KCORE_SEED` repeats a single one.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    reason = "a helper that fails must stop the test"
)]

#[path = "../common/machine.rs"]
#[expect(dead_code, reason = "only the format of x86-64 is needed here")]
mod machine;
#[path = "../common/mem.rs"]
mod mem;

mod areas;
mod connecting;
mod errors;
mod example;
mod fault;
mod hand;
mod intel;
mod manual;
mod mapping;
mod messages;
mod mistakes;
mod model;
mod numbers;
mod os;
mod paper;
mod pretend;
mod real;
mod sequences;
mod unit;
