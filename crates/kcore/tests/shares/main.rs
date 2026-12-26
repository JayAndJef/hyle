//! Tests of the shares of processor time against `docs/spec/processor-time.md` and what the
//! other pages say about them. They were written from these pages alone, without looking at the
//! code or its design.
//!
//! - `periods`, `running`, `requests`, `moving` and `calls` have one test for each statement.
//! - `examples` has the two examples of the page with all their numbers.
//! - `model` is the page as a program, and `sequences` compares random programs with it. It
//!   also checks that the comparison notices every rule in `model::Broken`.
//! - `promises` lets hostile random programs run against what the page promises.
//!
//! Every call goes through the registers of x86-64 and `kcore::calls::handle`, as a program
//! makes it. A test sees the kernel as programs and the timer do: by who runs, by the registers
//! of the Thread that runs, and by the deadline.
//!
//! `OPEN` in the model marks where the page leaves something open, and every answer is accepted.
//!
//! With the variable `KCORE_TEST_MODEL_ONLY`, only the stand-ins run, and not the core.
//! `KCORE_CASES` sets how many random sequences run, and `KCORE_SEED` repeats a single one.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a helper that fails must stop the test"
)]

#[path = "../common/machine.rs"]
#[expect(dead_code, reason = "only the format of x86-64 is needed here")]
mod machine;
#[path = "../common/mem.rs"]
#[expect(dead_code, reason = "nothing here looks into RAM")]
mod mem;

mod calls;
mod examples;
mod model;
mod moving;
mod numbers;
mod os;
mod periods;
mod promises;
mod real;
mod requests;
mod running;
mod sequences;
