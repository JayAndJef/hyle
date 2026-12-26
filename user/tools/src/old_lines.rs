//! `log`.

use alloc::vec;

use protocol::Failure;
use protocol::log::{Answer, BUFFER_PAGES, NUMBER, Request, SERVICE};
use protocol::memory::PAGE_SIZE;
use runtime::command::Command;
use runtime::links::Link;
use runtime::root::{Mapping, RootCalls};

use crate::ends::{Kept, number_of_lines};
use crate::output::{Output, Stop};
use crate::tool::Tool;

/// How messages name the server.
const SERVER: &str = "the log server";

/// Prints what the servers have reported.
pub fn log<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("log", command);
    let Some(arguments) = tool.read(words, "n:") else {
        return tool.result(false);
    };
    if let Some(value) = arguments.values.first() {
        tool.say(value, "there is only the option -n");
        return tool.result(false);
    }
    let Some(most) = number_of_lines(&tool, &arguments) else {
        return tool.result(false);
    };
    let mut out = Output::new(&tool);
    let printed = match most {
        None => for_each_piece(&tool, &mut out, |bytes, out| out.add(bytes)),
        Some(most) => print_last(&tool, &mut out, most),
    };
    out.end(printed.is_ok())
}

/// Prints the last lines.
fn print_last<'a, C: RootCalls>(
    tool: &Tool<'a, C>,
    out: &mut Output<'_, 'a, C>,
    most: usize,
) -> Result<(), Stop> {
    let mut kept = Kept::default();
    for_each_piece(tool, out, |bytes, out| {
        kept.add(bytes, most)
            .map_err(|_| out.say(SERVER, "the last lines do not fit into the memory"))
    })?;
    kept.print(most, out)
}

/// Calls `take` for each piece of the text, up to the end that the first answer names. Says it
/// if the server drops lines meanwhile.
fn for_each_piece<'t, 'a, C: RootCalls>(
    tool: &Tool<'a, C>,
    out: &mut Output<'t, 'a, C>,
    mut take: impl FnMut(&[u8], &mut Output<'t, 'a, C>) -> Result<(), Stop>,
) -> Result<(), Stop> {
    let (link, buffer) = connect(tool).map_err(|failure| out.report(SERVER, failure))?;
    let mut room = vec![0; buffer_size()];
    let mut place = 0;
    // The end that the first answer names.
    let mut last = None;
    let mut is_in_line = false;
    loop {
        let answer = read(link, buffer, place, &mut room);
        let (start, bytes, end) = answer.map_err(|failure| out.report(SERVER, failure))?;
        // Whatever was dropped before the first answer is not missing.
        if last.is_some() && start != place {
            if is_in_line {
                take(b"\n", out)?;
            }
            out.send()?;
            tool.complain("some lines are missing");
        }
        let last = *last.get_or_insert(end);
        let left = usize::try_from(last.saturating_sub(start)).unwrap_or(usize::MAX);
        let bytes = bytes.get(..left).unwrap_or(bytes);
        let Some(byte) = bytes.last() else {
            return Ok(());
        };
        is_in_line = *byte != b'\n';
        take(bytes, out)?;
        // Decoding has checked that this does not overflow.
        place = start.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        if place >= last {
            return Ok(());
        }
    }
}

/// Returns how many bytes one answer can have.
fn buffer_size() -> usize {
    usize::try_from(BUFFER_PAGES.saturating_mul(PAGE_SIZE)).unwrap_or(0)
}

/// Returns the link to the server, and the buffer there.
fn connect<'a, C: RootCalls>(tool: &Tool<'a, C>) -> Result<(&'a Link<C>, &'a Mapping), Failure> {
    let link = tool.link(SERVICE)?;
    Ok((link, link.buffer(NUMBER)?))
}

/// Reads from this place on. Returns the place of the first byte, the bytes, and the end.
fn read<'r, C: RootCalls>(
    link: &Link<C>,
    buffer: &Mapping,
    place: u64,
    room: &'r mut [u8],
) -> Result<(u64, &'r [u8], u64), Failure> {
    let Answer::Read { start, length, end } = link.ask(&Request::Read { place })? else {
        return Err(Failure::Malformed);
    };
    let length = usize::try_from(length).map_err(|_| Failure::Malformed)?;
    let bytes = room.get_mut(..length).ok_or(Failure::Malformed)?;
    buffer.read(0, bytes).map_err(|_| Failure::Malformed)?;
    Ok((start, bytes, end))
}
