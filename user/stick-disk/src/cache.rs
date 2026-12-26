//! Whether a stick knows SYNCHRONIZE CACHE, the command that stores everything.
//!
//! **This is found out before anybody can write,** so nothing can be lost by it. Afterwards, a
//! `flush` that does not work is always an error, and never a sign that the command is unknown.
//! The table is under "Which stick" in `docs/spec/stick-disk.md`.

use alloc::vec::Vec;

use stick_common::{Failed, Line, NotDone, Trouble};

use crate::home::{Failure, Found};

/// How long the stick may take for one attempt, in thousandths of a second.
const CACHE_LIMIT: u64 = 3_000;

/// A failure that alone proves nothing. Each of them gets a second attempt of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Doubt {
    /// The stick has not answered in time.
    Silence,
    /// It has refused the command in a way that needs a reset.
    Refusal,
    /// The command or the answer was damaged on the way.
    Damage,
    /// The stick has started again.
    Reset,
    /// Something else has happened to it.
    Event,
    /// It was busy with the failure of an earlier command.
    Earlier,
    /// It has reported a failure, but not said which one.
    Unexplained,
}

impl Doubt {
    /// Returns what it means if this occurs twice. Only a stick that does not deal with the command
    /// itself can be one that does not know it.
    const fn again(self) -> Result<bool, Failure> {
        match self {
            Self::Silence | Self::Refusal => Ok(false),
            Self::Damage | Self::Reset | Self::Event | Self::Earlier | Self::Unexplained => {
                Err(Failure::Request)
            }
        }
    }
}

/// Returns whether the stick knows the command. `set_limit` says until when its next orders may run.
/// Any error means that nobody knows it.
pub(crate) fn knows_cache<L: Line>(
    stick: &mut Found<L>,
    set_limit: impl Fn(&mut L, Option<u64>),
) -> Result<bool, Failure> {
    let mut doubts = Vec::new();
    loop {
        stick.check_table()?;
        let line = stick.line();
        let until = line.now().saturating_add(CACHE_LIMIT);
        set_limit(line, Some(until));
        let result = stick.store_cache();
        // The reset and the table have more time.
        set_limit(stick.line(), None);
        let doubt = match result {
            // A stick that refuses only because it is protected knows the command too.
            Ok(()) | Err(NotDone::Failed(Failed::Protected)) => return Ok(true),
            Err(NotDone::Failed(Failed::Unknown)) => return Ok(false),
            Err(NotDone::Reset) => Doubt::Reset,
            Err(NotDone::Event) => Doubt::Event,
            Err(NotDone::Earlier(_)) => Doubt::Earlier,
            Err(NotDone::Unexplained(failed)) => {
                if let Failed::Broken(_) = failed {
                    stick.recover()?;
                }
                Doubt::Unexplained
            }
            Err(NotDone::Failed(Failed::Broken(trouble))) => {
                stick.recover()?;
                match trouble {
                    Trouble::NoAnswer => Doubt::Silence,
                    trouble if trouble.is_refusal() => Doubt::Refusal,
                    _ => Doubt::Damage,
                }
            }
            Err(NotDone::GettingReady) => return Err(Failure::Request),
            Err(NotDone::Failed(failed)) => return Err(failed.into()),
        };
        if doubts.contains(&doubt) {
            return doubt.again();
        }
        doubts.push(doubt);
    }
}
