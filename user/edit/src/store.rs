//! Opening and saving the file.
//!
//! # Saving
//! | Step | Request | If it fails |
//! |---|---|---|
//! | 1 | `look_up(NAME)`: is it the file that was opened or saved here? Not after a question | Nothing has happened |
//! | 2 | `read_link(NAME)`, again as long as it is a link. `NAME` is the last one from here on | The same |
//! | 3 | `open(NAME.new)`, which must make it. After a question, it may also be there already | The same |
//! | 4 | `write`, 64 KiB at a time | `NAME.new` is removed |
//! | 5 | `close` | The same |
//! | 6 | `look_up(NAME.new)`, to know the file again next time | The same |
//! | 7 | `rename(NAME.new, NAME)`, which changes neither number, size nor time | The same |
//!
//! So the old file is there until the last step replaces it. If removing `NAME.new` fails too, as
//! on a disk that does not work, it stays, and the next try asks about it.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use protocol::files::{
    Create, DISK_FAILED, EntryKind, FULL, How, IS_A_FOLDER, MAX_NAME, MAX_PATH, NOT_A_FOLDER,
    OTHER_PLACE, PATH_TOO_LONG, TOO_MANY_LINKS,
};
use protocol::{Error, Failure};
use runtime::files::{Files, Found};
use runtime::root::RootCalls;
use runtime::streams::Stream;

use crate::editor::MAX_SIZE;
use crate::session::{NEW, Save, Saved};
use crate::text::Text;

/// How many bytes go into one request. So many fit into every buffer of the file server. On a disk,
/// each request is stored by itself, so there should be few.
const PART: usize = 1 << 16;

/// The most bytes in a path to which [`NEW`] can still be added.
const MAX_REACHED: usize = MAX_PATH - NEW.len();

/// Says why there is no memory for the text.
const NO_MEMORY: &str = "there is not enough memory for it";

/// Says in words why a request has failed.
pub fn reason(failure: Failure) -> &'static str {
    let error = match failure {
        Failure::Error(error) => error,
        Failure::Malformed => return "the server has sent a wrong answer",
    };
    match error {
        Error::UnknownOperation => "the server does not know this request",
        // Everything else in the requests comes from here, and is right.
        Error::InvalidArgument(_) => "no valid path",
        Error::NotFound => "not found",
        Error::NotAllowed => "not allowed",
        Error::AlreadyExists => "exists already",
        Error::LimitReached => "too many programs or files are in use",
        Error::OutOfMemory => "no RAM is left",
        Error::Gone => "the server has ended",
        Error::NotYet => "there is nothing yet",
        NOT_A_FOLDER => "not a folder",
        IS_A_FOLDER => "is a folder",
        FULL => "no room is left",
        PATH_TOO_LONG => "the path is too long",
        DISK_FAILED => "the disk does not work",
        OTHER_PLACE => "it is at another place, and must be copied",
        TOO_MANY_LINKS => "too many links lead to each other",
        Error::Other(_) => "an unknown error",
    }
}

/// Returns a path that leads to the same place and is short enough for every request here.
///
/// Folders can lie deeper than one request can say. Then this changes the current folder of the
/// program. So it must be called at most once, before all other requests.
///
/// # Errors
/// Those of `set_folder`.
pub fn reach<C: RootCalls>(files: Files<'_, C>, path: &str) -> Result<String, Failure> {
    let mut rest = path;
    while rest.len() > MAX_REACHED {
        let start = rest.as_bytes().get(..=MAX_REACHED).unwrap_or_default();
        let end = start.iter().rposition(|byte| *byte == b'/');
        let end = end.filter(|end| *end > 0).ok_or(PATH_TOO_LONG)?;
        let (folder, name) = rest.split_at_checked(end).ok_or(PATH_TOO_LONG)?;
        let name = name.trim_start_matches('/');
        if name.is_empty() {
            return Err(IS_A_FOLDER.into());
        }
        files.set_folder(folder)?;
        rest = name;
    }
    Ok(rest.into())
}

/// Reads a file, and says which one it was. Returns `None` if there is none.
///
/// # Errors
/// In words, why it cannot be opened. Nothing has happened to it.
pub fn load<C: RootCalls>(
    files: Files<'_, C>,
    path: &str,
) -> Result<Option<(Text, Found)>, &'static str> {
    // Before the text is read. If somebody changes the file in between, `edit` asks once too
    // often, and not once too seldom.
    let found = match files.look_up(path) {
        Ok(found) if found.kind == EntryKind::File => found,
        Ok(_) => return Err(reason(IS_A_FOLDER.into())),
        Err(Failure::Error(Error::NotFound)) => return Ok(None),
        Err(failure) => return Err(reason(failure)),
    };
    let opened = match files.open(path, How::Read) {
        Ok(opened) => opened,
        Err(Failure::Error(Error::NotFound)) => return Ok(None),
        Err(failure) => return Err(reason(failure)),
    };
    let text = read(opened.stream, opened.size);
    // The text is there already, and the stream ends with the program at the latest.
    let _ = opened.stream.close();
    text.map(|text| Some((text, found)))
}

/// Reads all of a stream. The server says how much there should be, but only what arrives counts.
fn read<C: RootCalls>(stream: Stream<'_, C>, size: u64) -> Result<Text, &'static str> {
    const TOO_LARGE: &str = "larger than 16 MiB";
    const OTHER: &str = "not a text in UTF-8";
    if usize::try_from(size).map_or(true, |size| size > MAX_SIZE) {
        return Err(TOO_LARGE);
    }
    let mut text = Text::default();
    let mut part = vec![0; PART];
    // How many bytes at the start of `part` belong to a character that is not complete.
    let mut kept = 0;
    loop {
        let place = part.get_mut(kept..).unwrap_or_default();
        let count = stream.read(place).map_err(reason)?;
        if count == 0 {
            return if kept == 0 { Ok(text) } else { Err(OTHER) };
        }
        let end = kept + count;
        let bytes = part.get(..end).unwrap_or_default();
        let valid = match str::from_utf8(bytes) {
            Ok(_) => end,
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(_) => return Err(OTHER),
        };
        let valid_text = bytes.get(..valid).map(str::from_utf8);
        let valid_text = valid_text.and_then(Result::ok).ok_or(OTHER)?;
        if text.size() + end > MAX_SIZE {
            return Err(TOO_LARGE);
        }
        text.push(valid_text).map_err(|_| NO_MEMORY)?;
        part.copy_within(valid..end, 0);
        kept = end - valid;
    }
}

/// Stores the text, as the start of this file describes. `path` is where `save.path` leads.
pub fn save<C: RootCalls>(files: Files<'_, C>, text: &Text, save: &Save, path: &str) -> Saved {
    try_to_save(files, text, save, path).unwrap_or_else(|result| result)
}

/// Does that. Every way out but the last is an `Err`.
fn try_to_save<C: RootCalls>(
    files: Files<'_, C>,
    text: &Text,
    save: &Save,
    path: &str,
) -> Result<Saved, Saved> {
    let name = path.rsplit('/').next().unwrap_or_default();
    if matches!(name, "" | "." | "..") {
        return Err(Saved::Failed("this is the name of a folder"));
    }
    if name.len() > MAX_NAME - NEW.len() {
        return Err(Saved::Failed("the name has more than 248 bytes"));
    }
    // The text replaces the file behind a link, and not the link. If somebody makes a link after this,
    // it does not count.
    let path = files.behind_links(path, NEW.len());
    let path = path.map_err(|failure| Saved::Failed(reason(failure)))?;
    if !save.may_replace {
        match files.look_up(&path) {
            Ok(found) if found.kind == EntryKind::File => match save.known {
                Some(known) if known == found => {}
                Some(_) => return Err(Saved::Changed),
                None => return Err(Saved::Exists),
            },
            Ok(_) => return Err(Saved::Failed(reason(IS_A_FOLDER.into()))),
            Err(Failure::Error(Error::NotFound)) => {}
            Err(failure) => return Err(Saved::Failed(reason(failure))),
        }
    }
    let mut part = Vec::new();
    let has_room = part.try_reserve_exact(PART).is_ok();
    if !has_room {
        return Err(Saved::Failed(NO_MEMORY));
    }

    let new = format!("{path}{NEW}");
    let how = How::Write {
        also_read: false,
        append: false,
        create: if save.may_replace_new {
            Create::IfMissing
        } else {
            Create::MustBeNew
        },
        empty: true,
    };
    let mut opened = files.open_or_refuse(&new, how, false);
    if matches!(opened, Err(Failure::Error(TOO_MANY_LINKS))) {
        // This is a link, which may be replaced too. What is behind it stays as it is.
        opened = files
            .remove(&new, EntryKind::File)
            .and_then(|()| files.open_or_refuse(&new, how, false));
    }
    let stream = match opened {
        Ok(opened) => opened.stream,
        Err(Failure::Error(Error::AlreadyExists)) => return Err(Saved::NewExists),
        Err(Failure::Error(Error::NotFound)) => {
            return Err(Saved::Failed("its folder does not exist"));
        }
        Err(Failure::Error(IS_A_FOLDER)) => {
            return Err(Saved::Failed("there is a folder with .new behind its name"));
        }
        Err(failure) => return Err(Saved::Failed(reason(failure))),
    };
    let written = write(stream, text, &mut part);
    // Also after an error, because a program can have only 32 streams.
    let closed = stream.close();
    let result = written.and(closed).and_then(|()| {
        let found = files.look_up(&new)?;
        files.rename(&new, &path)?;
        Ok(found)
    });
    match result {
        Ok(found) => Ok(Saved::Done(found)),
        Err(failure) => {
            // If this fails too, the next try asks about it.
            let _ = files.remove(&new, EntryKind::File);
            Err(Saved::Failed(reason(failure)))
        }
    }
}

/// Writes all of the text. `part` is empty and has room for [`PART`] bytes.
fn write<C: RootCalls>(
    stream: Stream<'_, C>,
    text: &Text,
    part: &mut Vec<u8>,
) -> Result<(), Failure> {
    for mut piece in text.parts(0..text.size()).map(str::as_bytes) {
        while !piece.is_empty() {
            let (now, rest) = piece.split_at(piece.len().min(PART - part.len()));
            part.extend_from_slice(now);
            piece = rest;
            if part.len() == PART {
                stream.write(part)?;
                part.clear();
            }
        }
    }
    stream.write(part)
}
