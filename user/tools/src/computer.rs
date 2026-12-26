//! `clear`, `reboot`, `shutdown`, `crash` and `spin`.

use alloc::format;

use protocol::memory::{self, Access, Pages, Range};
use protocol::power::{Request, SERVICE};
use protocol::{Error, Failure};
use runtime::command::Command;
use runtime::root::{Root, RootCalls};

use crate::tool::{Tool, reason};

/// Moves the cursor to the first place, clears the screen, and forgets the lines for scrolling
/// back. `clear` on Linux prints the same.
const CLEAR: &str = "\x1b[H\x1b[2J\x1b[3J";

/// Clears the terminal.
pub fn clear<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("clear", command);
    tool.result(tool.is_alone(words) && tool.print(CLEAR))
}

/// Restarts the computer. If that works, it never returns.
pub fn reboot<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("reboot", command);
    if !tool.is_alone(words) {
        return tool.result(false);
    }
    let power = tool.link(SERVICE);
    match power.and_then(|power| power.ask(&Request::Restart)) {
        Err(Failure::Error(Error::NotFound)) => {
            tool.complain("this computer cannot be restarted by a program");
        }
        Err(failure) => tool.report("the power server", failure),
        // The server never says that it has worked.
        Ok(_) => tool.report("the power server", Failure::Malformed),
    }
    tool.result(false)
}

/// Switches the computer off. If that works, it never returns.
pub fn shutdown<'w, C: RootCalls>(
    command: &Command<C>,
    words: impl Iterator<Item = &'w str>,
) -> u64 {
    let tool = Tool::new("shutdown", command);
    if !tool.is_alone(words) {
        return tool.result(false);
    }
    let failure = match tool.link(SERVICE) {
        Ok(power) => match power.ask(&Request::SwitchOff) {
            // The root program answers the same if there is no such server.
            Err(failure) if failure == Error::NotFound.into() => match power.connect_again() {
                Ok(()) => {
                    tool.complain(
                        "this computer does not switch off by itself. Hold the power button.",
                    );
                    return tool.result(false);
                }
                Err(failure) => failure,
            },
            Err(failure) => failure,
            // The server never says that it has worked.
            Ok(_) => Failure::Malformed,
        },
        Err(failure) => failure,
    };
    let why = format!("{}. Hold the power button.", reason(failure));
    tool.say("the power server", &why);
    tool.result(false)
}

/// Reads memory that it does not have, which ends the program. The shell then says why.
pub fn crash<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("crash", command);
    if !tool.is_alone(words) {
        return tool.result(false);
    }
    match read_after_the_end(command.root()) {
        Ok(()) => tool.complain("it could read memory that it does not have"),
        Err(failure) => tool.report("the memory", failure),
    }
    tool.result(false)
}

/// Gives a Page back, and reads it all the same.
fn read_after_the_end<C: RootCalls>(root: &Root<C>) -> Result<(), Failure> {
    let page = root.map(1, Access::Read)?;
    let range = Pages::new(page.pages()).and_then(|pages| Range::new(page.address(), pages));
    let range = range.ok_or(Failure::Malformed)?;
    // Not with `Root::unmap`: that takes the `Mapping`, so that nobody can do this by mistake.
    root.connection().ask(&memory::Request::Unmap { range })?;
    page.read(0, &mut [0]).map_err(|_| Failure::Malformed)
}

/// Computes for ever. Somebody has to end it with Ctrl+C.
pub fn spin<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("spin", command);
    if !tool.is_alone(words) {
        return tool.result(false);
    }
    loop {
        core::hint::spin_loop();
    }
}
