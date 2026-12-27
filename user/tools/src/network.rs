//! `net`, `ping` and `host`, and what they share with `fetch`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;
use core::net::Ipv4Addr;

use protocol::clock::Moment;
use protocol::network::{NO_ANSWER, NO_NETWORK, REFUSED, RESET, State, TIMED_OUT};
use protocol::{Error, Failure};
use runtime::command::Command;
use runtime::network::{ADDRESSES, Network};
use runtime::root::RootCalls;

use crate::time::{moment, pause};
use crate::tool::{self, Tool};

/// How messages name the server.
const SERVER: &str = "the network server";

/// What a tool says if the server does not run. If it has crashed, `init` starts it again after a
/// moment, but a tool that finds nobody cannot know that. The log says it in both cases.
const NO_SERVER: &str = "there is no network here, and log says why";

/// How many bytes `ping` sends, as on Linux.
const PING_BYTES: u64 = 56;

/// How many thousandths of a second lie between two starts of `ping`, and how long it waits for
/// an answer.
const SECOND: u64 = 1_000;

/// How often `ping` asks without `-c`.
const USUAL_PINGS: u32 = 4;

/// The highest number for `-c`.
const MAX_PINGS: u32 = 1_000;

/// Returns the network. Whether the server runs shows only at the first request. Returns `None`
/// after a message.
pub fn network<'a, C: RootCalls>(tool: &Tool<'a, C>) -> Option<Network<'a, C>> {
    Network::new(tool.command.links())
        .inspect_err(|failure| report_server(tool, *failure))
        .ok()
}

/// Says in words why a request to the network has failed. The errors of its own have the same
/// numbers there as others at the file server.
fn reason(failure: Failure) -> &'static str {
    match failure {
        Failure::Error(NO_NETWORK) => "there is no network",
        Failure::Error(REFUSED) => "the other computer refuses the connection",
        Failure::Error(TIMED_OUT) => "the other computer does not answer",
        Failure::Error(RESET) => "the other computer has broken the connection off",
        Failure::Error(NO_ANSWER) => "no name server could answer",
        Failure::Error(Error::InvalidArgument(_)) => "this names no other computer",
        Failure::Error(Error::LimitReached) => "too many programs or connections use the network",
        Failure::Error(Error::Gone) => "the server has ended, or has no random numbers",
        Failure::Error(Error::Other(_)) => "an unknown error",
        failure => tool::reason(failure),
    }
}

/// Prints what is wrong with the server.
fn report_server<C: RootCalls>(tool: &Tool<'_, C>, failure: Failure) {
    match failure {
        Failure::Error(Error::NotFound) => tool.complain(NO_SERVER),
        failure => tool.say(SERVER, reason(failure)),
    }
}

/// Prints why a request about another computer has failed.
pub fn report<C: RootCalls>(
    tool: &Tool<'_, C>,
    network: Network<'_, C>,
    computer: &str,
    failure: Failure,
) {
    match failure {
        // There is no server, or no such name. Only a server can answer a second request.
        Failure::Error(Error::NotFound) => match network.state() {
            Ok(_) => tool.say(computer, "there is no such name"),
            Err(failure) => report_server(tool, failure),
        },
        Failure::Error(
            NO_NETWORK | REFUSED | TIMED_OUT | RESET | NO_ANSWER | Error::InvalidArgument(_),
        ) => tool.say(computer, reason(failure)),
        failure => report_server(tool, failure),
    }
}

/// Returns the addresses of another computer, at least one. An address stands for itself.
/// Returns `None` after a message.
pub fn addresses<C: RootCalls>(
    tool: &Tool<'_, C>,
    network: Network<'_, C>,
    computer: &str,
) -> Option<Vec<Ipv4Addr>> {
    let mut places = [Ipv4Addr::UNSPECIFIED; ADDRESSES];
    match network.look_up(computer, &mut places) {
        Ok(found) => Some(found.to_vec()),
        Err(failure) => {
            report(tool, network, computer, failure);
            None
        }
    }
}

/// Returns the only argument of a tool. Returns `None` after a message if there are none or
/// several.
pub fn only_argument<'w, C: RootCalls>(
    tool: &Tool<'_, C>,
    values: &[&'w str],
    what: &str,
) -> Option<&'w str> {
    match values {
        [value] => Some(value),
        [] => {
            tool.complain(&format!("it needs {what}"));
            None
        }
        [_, second, ..] => {
            tool.say(second, &format!("it takes only {what}"));
            None
        }
    }
}

/// Shows whether there is a network, and the addresses that belong to it.
pub fn net<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("net", command);
    if !tool.is_alone(words) {
        return tool.result(false);
    }
    let Some(network) = network(&tool) else {
        return tool.result(false);
    };
    let state = match network.state() {
        Ok(state) => state,
        Err(failure) => {
            report_server(&tool, failure);
            return tool.result(false);
        }
    };
    let name = match state {
        State::NoCard => "no card",
        State::NoCable => "no cable",
        State::NoAddress => "no address",
        State::Ready(_) => "ready",
    };
    // Writing into a `String` never fails.
    let mut text = format!("state {name}\n");
    if let State::Ready(addresses) = state {
        let _ = writeln!(text, "address {}", addresses.own);
        for (name, address) in [
            ("router", addresses.router),
            ("names", addresses.name_server),
        ] {
            if let Some(address) = address {
                let _ = writeln!(text, "{name} {address}");
            }
        }
    }
    let mut failure = None;
    if state != State::NoCard {
        match network.card() {
            Ok(note) => {
                let _ = writeln!(text, "card {}", note.card);
                let _ = writeln!(text, "received {}\nsent {}", note.received, note.sent);
            }
            // Somebody has pulled it out since the first answer.
            Err(Failure::Error(NO_NETWORK)) => {}
            Err(other) => failure = Some(other),
        }
    }
    let is_printed = tool.print(&text);
    if let Some(failure) = failure {
        report_server(&tool, failure);
    }
    let is_ready = matches!(state, State::Ready(_));
    tool.result(is_printed && is_ready && failure.is_none())
}

/// Shows the addresses for a name.
pub fn host<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("host", command);
    let Some(arguments) = tool.read(words, "") else {
        return tool.result(false);
    };
    let found = only_argument(&tool, &arguments.values, "one name")
        .and_then(|name| addresses(&tool, network(&tool)?, name));
    let Some(found) = found else {
        return tool.result(false);
    };
    let lines: String = found.iter().map(|address| format!("{address}\n")).collect();
    tool.result(tool.print(&lines))
}

/// Asks another computer for answers, and shows how long they take.
pub fn ping<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("ping", command);
    let Some(arguments) = tool.read(words, "c:") else {
        return tool.result(false);
    };
    let mut count = USUAL_PINGS;
    for value in arguments.values_of('c') {
        let has_only_digits = value.bytes().all(|byte| byte.is_ascii_digit());
        let number = value.parse().ok().filter(|_| has_only_digits);
        let Some(number) = number.filter(|number| (1..=MAX_PINGS).contains(number)) else {
            let text = format!("{value}: this is no number from 1 to {MAX_PINGS}");
            tool.say("-c", &text);
            return tool.result(false);
        };
        count = number;
    }
    let Some(computer) = only_argument(&tool, &arguments.values, "one address or name") else {
        return tool.result(false);
    };
    tool.result(ping_often(&tool, computer, count).unwrap_or(false))
}

/// Asks so many times. Returns whether an answer has come, or `None` if something has failed.
/// Then a message has said it, or nothing more can be printed.
fn ping_often<C: RootCalls>(tool: &Tool<'_, C>, computer: &str, count: u32) -> Option<bool> {
    let network = network(tool)?;
    let address = *addresses(tool, network, computer)?.first()?;
    let clock = |failure| tool.report("the clock", failure);
    let mut has_answer = false;
    for number in 1..=count {
        let begun = moment(tool).map_err(clock).ok()?;
        let line = match network.ping(address, PING_BYTES, SECOND) {
            Ok(microseconds) => {
                has_answer = true;
                let (whole, part) = (microseconds / 1_000, microseconds % 1_000);
                format!("{PING_BYTES} bytes from {address}: {whole}.{part:03} ms\n")
            }
            Err(Failure::Error(TIMED_OUT)) => format!("no answer from {address}\n"),
            Err(failure) => {
                report(tool, network, computer, failure);
                return None;
            }
        };
        if !tool.print(&line) {
            return None;
        }
        if number < count {
            let now = moment(tool).map_err(clock).ok()?;
            let rest = SECOND.saturating_sub(milliseconds_between(begun, now));
            pause(tool, rest).map_err(clock).ok()?;
        }
    }
    Some(has_answer)
}

/// Returns how many whole thousandths of a second lie between two moments.
fn milliseconds_between(first: Moment, second: Moment) -> u64 {
    let nanoseconds = |moment: Moment| {
        let whole = moment.seconds().saturating_mul(1_000_000_000);
        whole.saturating_add(moment.nanoseconds().into())
    };
    nanoseconds(second).saturating_sub(nanoseconds(first)) / 1_000_000
}
