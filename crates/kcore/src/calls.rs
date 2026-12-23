//! System calls: from the numbers in a program's registers to an operation of
//! [`Core`], and from its result back to a number.
//!
//! `docs/spec/abi.md` fixes the numbers. `docs/spec/syscalls.md` fixes the order
//! in which errors are found: first those in the numbers, then those of finding
//! the slots, then those that the operation finds itself. So every function here
//! decodes its numbers before it looks for a slot.
//!
//! The two debug calls are about hardware, so the `kernel` crate handles them.

use abi::{Error, SlotName};

use crate::cap::{ObjectType, Rights};
use crate::ops::{Budget, Core, Count, Progress};

/// What the kernel does after a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Outcome {
    /// Put this into `rax`: 0, or the number of an error.
    Return(u64),
    /// Let interrupts in, then make the same call again.
    Again,
    /// The call destroyed the Thread that made it, so there is nothing to return
    /// to.
    CallerDied,
}

/// Carries out the call `number` for the current Thread. `arguments` are the
/// registers `rdi`, `rsi`, `rdx`, `r10` and `r8`, in this order.
///
/// If the call destroys the Thread, the outcome is [`Outcome::CallerDied`],
/// whether the call finished, failed or has to run again. The same goes for a
/// call without a current Thread.
///
/// An unknown number gives `InvalidCall`, and so do the two debug calls.
pub fn call(core: &mut Core, number: u64, arguments: [u64; 5], budget: &mut Budget) -> Outcome {
    let result = match number {
        abi::number::RETYPE => retype(core, arguments, budget),
        abi::number::COPY => copy(core, arguments),
        abi::number::MOVE => move_cap(core, arguments),
        abi::number::DELETE => delete(core, arguments),
        abi::number::REVOKE => revoke(core, arguments, budget),
        _ => Err(Error::InvalidCall),
    };
    if core.current().is_none() {
        return Outcome::CallerDied;
    }
    match result {
        Ok(Progress::Done) => Outcome::Return(0),
        Ok(Progress::Unfinished) => Outcome::Again,
        Err(error) => Outcome::Return(error.number()),
    }
}

/// `retype(source, type, size, count, target)`
fn retype(core: &mut Core, arguments: [u64; 5], budget: &mut Budget) -> Result<Progress, Error> {
    let [source, kind, size, count, target] = arguments;
    let kind = ObjectType::new(kind, size)?;
    let count = Count::new(count)?;
    let source = core.find(SlotName::from_raw(source))?;
    let target = SlotName::from_raw(target);
    let target = core.slots(core.find_table(target)?, target.index(), count)?;
    core.retype(source, kind, target, budget)
}

/// `copy(source, target, rights, badge)`
fn copy(core: &mut Core, arguments: [u64; 5]) -> Result<Progress, Error> {
    let [source, target, rights, badge, _] = arguments;
    let source = core.find(SlotName::from_raw(source))?;
    let target = core.find(SlotName::from_raw(target))?;
    core.copy(source, target, Rights::from_bits(rights), badge)?;
    Ok(Progress::Done)
}

/// `move(source, target)`
fn move_cap(core: &mut Core, arguments: [u64; 5]) -> Result<Progress, Error> {
    let [source, target, _, _, _] = arguments;
    let source = core.find(SlotName::from_raw(source))?;
    let target = core.find(SlotName::from_raw(target))?;
    core.move_cap(source, target)?;
    Ok(Progress::Done)
}

/// `delete(slot)`
fn delete(core: &mut Core, arguments: [u64; 5]) -> Result<Progress, Error> {
    let [slot, _, _, _, _] = arguments;
    let slot = core.find(SlotName::from_raw(slot))?;
    core.delete(slot);
    Ok(Progress::Done)
}

/// `revoke(slot)`
fn revoke(core: &mut Core, arguments: [u64; 5], budget: &mut Budget) -> Result<Progress, Error> {
    let [slot, _, _, _, _] = arguments;
    let slot = core.find(SlotName::from_raw(slot))?;
    core.revoke(slot, budget)
}
