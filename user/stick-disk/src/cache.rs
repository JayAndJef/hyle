//! Whether a stick knows SYNCHRONIZE CACHE, the command that stores everything.
//!
//! **This is found out before anybody can write,** so nothing can be lost by it. Afterwards, a
//! `flush` that does not work is always an error, and never a sign that the command is unknown.
//! The table is under "Which stick" in `docs/spec/stick-disk.md`.

use core::mem;

use stick_common::{Failed, Line, NotDone, Trouble};

use crate::home::{Failure, Found};

/// How long the stick may take for one attempt, in thousandths of a second.
const CACHE_LIMIT: u64 = 3_000;

/// Which failures have occurred. Each kind gets one more attempt.
#[derive(Debug, Default)]
struct Occurred {
    /// The stick has not answered in time.
    silence: bool,
    /// Another error on the line.
    line: bool,
    /// Something has happened to the stick, or an earlier command has failed.
    event: bool,
}

/// Returns whether the stick knows the command. `set_limit` says until when its next orders may run.
/// Any error means that nobody knows it.
pub(crate) fn knows_cache<L: Line>(
    stick: &mut Found<L>,
    set_limit: impl Fn(&mut L, Option<u64>),
) -> Result<bool, Failure> {
    let mut occurred = Occurred::default();
    loop {
        stick.check_table()?;
        let line = stick.line();
        let until = line.now().saturating_add(CACHE_LIMIT);
        set_limit(line, Some(until));
        let result = stick.store_cache();
        // The reset and the table have more time.
        set_limit(stick.line(), None);
        let has_occurred = match result {
            // A stick that refuses only because it is protected knows the command too.
            Ok(()) | Err(NotDone::Failed(Failed::Protected)) => return Ok(true),
            Err(NotDone::Failed(Failed::Unknown)) => return Ok(false),
            Err(NotDone::Reset | NotDone::Event | NotDone::Earlier(_)) => &mut occurred.event,
            Err(NotDone::Failed(Failed::Broken(trouble))) => {
                stick.recover()?;
                let is_silent = trouble == Trouble::NoAnswer;
                if trouble.is_refusal() || (is_silent && occurred.silence) {
                    return Ok(false);
                }
                if is_silent {
                    &mut occurred.silence
                } else {
                    &mut occurred.line
                }
            }
            Err(NotDone::GettingReady) => return Err(Failure::Request),
            Err(NotDone::Failed(failed)) => return Err(failed.into()),
        };
        if mem::replace(has_occurred, true) {
            return Err(Failure::Request);
        }
    }
}
