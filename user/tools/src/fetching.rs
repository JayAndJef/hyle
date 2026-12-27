//! `fetch`.
//!
//! With `-o`, the page goes into `NAME.new`. Only when all of it is there, this file gets the
//! name `NAME`. After every failure, it is removed. So nobody ever sees half a page under the
//! name, and an old file stays.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use protocol::files::{Create, EntryKind, How, IS_A_FOLDER, MAX_NAME, MAX_PATH, PATH_TOO_LONG};
use protocol::network::{REFUSED, TIMED_OUT};
use protocol::{Error, Failure};
use runtime::command::Command;
use runtime::network::Network;
use runtime::root::RootCalls;
use runtime::streams::Stream;

use crate::address::{Address, Wrong};
use crate::answer::{Answer, Fault};
use crate::input::LARGE_PIECE;
use crate::network::{addresses, network, only_argument, report};
use crate::output::{Output, Stop};
use crate::path::has_no_name;
use crate::tool::{Tool, reason};
use crate::tree::Tree;

/// How many answers can name another address, one after the other.
const MAX_LINKS: usize = 5;

/// What the name of a file has at its end until it is complete, as with `edit`.
const NEW: &str = ".new";

/// The most characters of the words behind a status that are printed.
const MAX_WORDS: usize = 200;

/// Gets a page or a file over HTTP.
pub fn fetch<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("fetch", command);
    let Some(arguments) = tool.read(words, "o:") else {
        return tool.result(false);
    };
    let Some(text) = only_argument(&tool, &arguments.values, "one address") else {
        return tool.result(false);
    };
    let address = Address::read(text).map_err(|wrong| say_wrong(&tool, text, wrong));
    let path = arguments.values_of('o').last();
    let is_done = address.and_then(|address| {
        // Before anybody is asked. Otherwise a long page could be for nothing.
        let target = path.map(|path| Target::check(&tool, path)).transpose()?;
        get(&tool, address, target)
    });
    tool.result(is_done.is_ok())
}

/// Something has failed. A message has said it, or nothing more can be printed.
struct Failed;

/// Says why an address is wrong.
fn say_wrong<C: RootCalls>(tool: &Tool<'_, C>, text: &str, wrong: Wrong) -> Failed {
    match wrong {
        Wrong::Encrypted => tool.complain("https is not possible yet"),
        Wrong::OtherProtocol => tool.say(text, "only http is possible"),
        Wrong::Invalid => tool.say(text, "no valid address"),
    }
    Failed
}

/// Gets the page, also if it is at another address.
fn get<C: RootCalls>(
    tool: &Tool<'_, C>,
    mut address: Address,
    target: Option<Target<'_, '_, C>>,
) -> Result<(), Failed> {
    let network = network(tool).ok_or(Failed)?;
    for _ in 0..=MAX_LINKS {
        let stream = connect(tool, network, &address)?;
        let link = ask(tool, network, stream, &address, target.as_ref());
        // The page is there, or nobody wants the rest of it. So an error changes nothing.
        let _ = stream.close();
        match link? {
            Some(link) => address = link,
            None => return Ok(()),
        }
    }
    tool.complain(&format!(
        "more than {MAX_LINKS} answers have named another address"
    ));
    Err(Failed)
}

/// Opens a connection to the first address that takes it.
fn connect<'a, C: RootCalls>(
    tool: &Tool<'a, C>,
    network: Network<'a, C>,
    address: &Address,
) -> Result<Stream<'a, C>, Failed> {
    let mut last = Failure::Malformed;
    for place in addresses(tool, network, &address.host).ok_or(Failed)? {
        match network.connect(place, address.port) {
            Ok(stream) => return Ok(stream),
            Err(failure) => last = failure,
        }
        let is_about_this_one = matches!(
            last,
            Failure::Error(REFUSED | TIMED_OUT | Error::InvalidArgument(_))
        );
        if !is_about_this_one {
            break;
        }
    }
    report(tool, network, &address.computer(), last);
    Err(Failed)
}

/// Asks for the page, and prints or stores it. Returns the other address if the answer names
/// one.
fn ask<'a, C: RootCalls>(
    tool: &Tool<'a, C>,
    network: Network<'a, C>,
    stream: Stream<'a, C>,
    address: &Address,
    target: Option<&Target<'_, 'a, C>>,
) -> Result<Option<Address>, Failed> {
    let computer = address.computer();
    let failed = |fault| {
        match fault {
            Fault::Failed(failure) => report(tool, network, &computer, failure),
            Fault::Ended => tool.say(&computer, "the connection has ended before the answer"),
            Fault::Wrong(why) => tool.say(&computer, why),
        }
        Failed
    };
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {computer}\r\nConnection: close\r\n\r\n",
        address.path
    );
    let sent = stream.write(request.as_bytes());
    sent.map_err(|failure| failed(Fault::Failed(failure)))?;
    let mut answer = Answer::read(stream).map_err(failed)?;
    let header = &answer.header;
    match (header.status, &header.link) {
        (200, _) => {}
        (301 | 302 | 303 | 307 | 308, Some(link)) => {
            let text = String::from_utf8_lossy(link);
            let next = str::from_utf8(link).map_err(|_| Wrong::Invalid);
            let next = next.and_then(|link| address.follow(link));
            return next
                .map(Some)
                .map_err(|wrong| say_wrong(tool, &shortened(&text), wrong));
        }
        (status, _) => {
            let text = format!("{status} {}", shortened(&header.words));
            tool.complain(text.trim_end());
            return Err(Failed);
        }
    }
    answer.check_length().map_err(failed)?;
    match target {
        None => print(tool, &mut answer, failed),
        Some(target) => target.store(&mut answer, failed),
    }
    .map(|()| None)
}

/// Cuts off the end of a very long text from outside, for a message.
fn shortened(text: &str) -> String {
    text.chars().take(MAX_WORDS).collect()
}

/// Prints a page as it is.
fn print<C: RootCalls>(
    tool: &Tool<'_, C>,
    answer: &mut Answer<'_, C>,
    failed: impl Fn(Fault) -> Failed,
) -> Result<(), Failed> {
    let mut out = Output::new(tool);
    let no_output = |_: Stop| Failed;
    loop {
        // Whoever looks at it sees at once what has come.
        if answer.waits() {
            out.send().map_err(no_output)?;
        }
        match answer.next() {
            Ok(Some(bytes)) => out.add(bytes).map_err(no_output)?,
            Ok(None) => return out.send().map_err(no_output),
            Err(fault) => {
                out.send().map_err(no_output)?;
                return Err(failed(fault));
            }
        }
    }
}

/// The file for `-o`.
struct Target<'t, 'a, C> {
    /// Prints messages.
    tool: &'t Tool<'a, C>,
    /// The files.
    tree: Tree<'a, C>,
    /// Its path.
    path: String,
    /// The path that it has until it is complete.
    new: String,
}

impl<'t, 'a, C: RootCalls> Target<'t, 'a, C> {
    /// Checks everything that can be known before the page is there.
    fn check(tool: &'t Tool<'a, C>, path: &str) -> Result<Self, Failed> {
        let failed = |why| {
            tool.say(path, why);
            Failed
        };
        let name = path.rsplit('/').next().unwrap_or_default();
        if name.is_empty() || has_no_name(path) {
            return Err(failed("this is no name of a file"));
        }
        if name.len() > MAX_NAME.saturating_sub(NEW.len()) {
            return Err(failed("the name has more than 248 bytes"));
        }
        let is_too_long = |path: &str| path.len().saturating_add(NEW.len()) > MAX_PATH;
        if is_too_long(path) {
            return Err(failed(reason(PATH_TOO_LONG.into())));
        }
        let files = tool.files().map_err(|failure| failed(reason(failure)))?;
        // The page replaces the file behind a link, and not the link.
        let path = files.behind_links(path, NEW.len());
        let path = path.map_err(|failure| failed(reason(failure)))?;
        let new = format!("{path}{NEW}");
        if is_too_long(&path) {
            return Err(failed(reason(PATH_TOO_LONG.into())));
        }
        let tree = Tree::new(files);
        match tree.look_up(&path) {
            Ok(found) if found.kind == EntryKind::Folder => {
                return Err(failed(reason(IS_A_FOLDER.into())));
            }
            Ok(_) | Err(Failure::Error(Error::NotFound)) => {}
            Err(failure) => return Err(failed(reason(failure))),
        }
        Ok(Self {
            tool,
            tree,
            path,
            new,
        })
    }

    /// Prints why something with the files has failed.
    fn report(&self, path: &str, failure: Failure) -> Failed {
        self.tool.report(path, failure);
        Failed
    }

    /// Stores a page.
    fn store(
        &self,
        answer: &mut Answer<'_, C>,
        failed: impl Fn(Fault) -> Failed,
    ) -> Result<(), Failed> {
        let how = How::Write {
            also_read: false,
            append: false,
            create: Create::MustBeNew,
            empty: true,
        };
        let stream = match self.tree.open(&self.new, how) {
            Ok(opened) => opened.stream,
            Err(Failure::Error(Error::AlreadyExists)) => {
                let why = "exists already. Remove it, or choose another name";
                self.tool.say(&self.new, why);
                return Err(Failed);
            }
            Err(failure) => return Err(self.report(&self.new, failure)),
        };
        let written = self.write(stream, answer, failed);
        // Also after an error, because a program can have only 32 streams.
        let closed = stream.close();
        let result = written.and_then(|()| {
            closed
                .and_then(|()| self.tree.rename(&self.new, &self.path))
                .map_err(|failure| self.report(&self.path, failure))
        });
        if result.is_err()
            && let Err(failure) = self.tree.remove(&self.new, EntryKind::File)
        {
            self.tool.report(&self.new, failure);
        }
        result
    }

    /// Writes all of a page into the new file. On a disk, each request is stored by itself, so
    /// there should be few.
    fn write(
        &self,
        stream: Stream<'_, C>,
        answer: &mut Answer<'_, C>,
        failed: impl Fn(Fault) -> Failed,
    ) -> Result<(), Failed> {
        let send = |bytes: &[u8]| {
            let written = stream.write(bytes);
            written.map_err(|failure| self.report(&self.path, failure))
        };
        let mut collected = Vec::with_capacity(LARGE_PIECE);
        while let Some(mut bytes) = answer.next().map_err(&failed)? {
            while !bytes.is_empty() {
                let room = LARGE_PIECE.saturating_sub(collected.len());
                let (now, rest) = bytes.split_at(room.min(bytes.len()));
                collected.extend_from_slice(now);
                bytes = rest;
                if collected.len() >= LARGE_PIECE {
                    send(&collected)?;
                    collected.clear();
                }
            }
        }
        send(&collected)
    }
}
