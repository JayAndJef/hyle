//! Starting programs, and waiting for them: `fork`, `exec`, `posix_spawn` and `wait`.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use protocol::files::{Place, Rights, Thing};
use protocol::memory::PAGE_SIZE;
use protocol::programs::{Ending, Permission, Priority, Recipients, Signal, SignalSet};
use protocol::start_page::{self, Descriptor, Nowhere, Streams, UnixStart, Use};
use protocol::{Error, Failure, Name, ProgramNumber, clock, network, pipes, random};
use runtime::files::Files;
use runtime::root::{Loaded, MarkError, Root, RootCalls, StartError, is_unix};
use runtime::streams::Stream;

use crate::caller::Caller;
use crate::errno::{About, Answer, Errno, word};
use crate::files;
use crate::layer::{Layer, Machine, Progress, Step};
use crate::numbers::{file, request};
use crate::path::{self, Own, Target};
use crate::signals::{Info, Signals};
use crate::table::{Object, Open, Table};

/// The priority of every program that a shell starts.
const PRIORITY: u64 = 20;

/// The highest number that a program can have in C.
const LAST: u64 = 0x7fff_ffff;

/// The most bytes in the first line of a script, with `#!`.
const SCRIPT_LINE: usize = 255;

/// What has come back from [`Machine::fork`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forked {
    /// This is the original, with what the work has returned.
    Original(i64),
    /// This is the copy, which has this number.
    Copy(ProgramNumber),
}

/// A program that has ended, and whose result nobody has asked for yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended {
    /// Its number.
    pub program: ProgramNumber,
    /// The group in which it was.
    pub group: u64,
    /// How it has ended, in the form of `wait`.
    pub status: u32,
}

/// For whom a program waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Who {
    /// For any of its children.
    Any,
    /// For this one.
    One(ProgramNumber),
    /// For one of this group.
    Group(u64),
}

/// The file of a program, ready to be loaded.
struct Image {
    /// Its bytes.
    file: Vec<u8>,
    /// Whether it lies in `/bin` or `/usr`.
    is_trusted: bool,
    /// Its path, for lists of programs.
    path: Vec<u8>,
    /// The words that it gets.
    words: Vec<Vec<u8>>,
}

/// What `posix_spawn` passes. The C part of it is in `ports/musl.patch`, in the same order.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Spawn {
    /// The path, or a name to look for.
    path: u64,
    /// Where to look for a name, or 0.
    search: u64,
    /// The words.
    words: u64,
    /// The environment.
    environment: u64,
    /// The first of the actions with descriptors, or 0.
    actions: u64,
    /// The sum of the flags.
    flags: u64,
    /// The group.
    group: u64,
    /// The signals that go back to their usual effect. Only the first word counts.
    usual: [u64; 16],
    /// The signals that are blocked.
    blocked: [u64; 16],
}

/// One action of `posix_spawn`, with its path directly behind it.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Action {
    /// The one before in the list, which comes later in time.
    next: u64,
    /// The one that is carried out next.
    after: u64,
    /// What to do.
    command: u32,
    /// The descriptor.
    number: u32,
    /// The descriptor to copy.
    source: u32,
    /// The flags for `open`.
    flags: u32,
    /// Its rights, which have no meaning here.
    mode: u32,
}

/// Where the path of an [`Action`] begins.
const PATH_AT: u64 = 36;

/// Returns the word of `wait` for an ending.
#[must_use]
pub fn status_of(ending: Ending) -> u32 {
    /// `SIGFPE`, `SIGTRAP`, `SIGILL`, `SIGBUS` and `SIGSEGV`.
    const NUMBER: u32 = 8;
    const TRAP: u32 = 5;
    const INSTRUCTION: u32 = 4;
    const BUS: u32 = 7;
    const ACCESS: u32 = 11;
    match ending {
        Ending::Exited { code } => u32::try_from(code & 0xff).unwrap_or(0) << 8,
        Ending::Stopped => u32::try_from(Signal::KILL.get()).unwrap_or(9),
        Ending::Signalled(signal) => u32::try_from(signal.get()).unwrap_or(9),
        Ending::Crashed(crash) => match crash.fault() {
            0 | 16 | 19 => NUMBER,
            1 | 3 => TRAP,
            6 => INSTRUCTION,
            11 | 12 | 17 => BUS,
            _ => ACCESS,
        },
    }
}

/// The program in the first line of a script, and its argument.
type Line<'a> = (&'a [u8], Option<&'a [u8]>);

/// Splits the first line of a script into the program and its one argument. `None` if the file is
/// no script.
fn script(file: &[u8]) -> Option<Result<Line<'_>, Errno>> {
    let rest = file.strip_prefix(b"#!")?;
    let end = rest
        .iter()
        .position(|byte| *byte == b'\n')
        .unwrap_or(rest.len());
    let line = rest.get(..end).unwrap_or_default();
    if line.len().saturating_add(2) > SCRIPT_LINE {
        return Some(Err(Errno::ENOEXEC));
    }
    let line = line.trim_ascii();
    let end = line.iter().position(u8::is_ascii_whitespace);
    let (program, argument) = match end {
        Some(end) => line.split_at_checked(end).unwrap_or_default(),
        None => (line, &[][..]),
    };
    let argument = argument.trim_ascii();
    if program.is_empty() {
        return Some(Err(Errno::ENOEXEC));
    }
    Some(Ok((program, (!argument.is_empty()).then_some(argument))))
}

/// Returns the name of a program for lists: the last part of its path, as the shell does it.
fn name_for_lists(path: &[u8]) -> Option<Name> {
    let mut parts = path.rsplit(|byte| *byte == b'/');
    let last = parts.find(|part| !part.is_empty())?;
    let last = String::from_utf8_lossy(last);
    let allowed = |character: char| {
        if character.is_ascii_graphic() {
            character
        } else {
            '_'
        }
    };
    let name: String = last.chars().take(Name::MAX_LENGTH).map(allowed).collect();
    Name::new(&name)
}

/// Turns what has stopped a file from becoming a program into an error.
fn start_error(error: StartError) -> Errno {
    match error {
        StartError::Failed(failure) => About::NewProgram.errno(failure),
        StartError::Damaged(_) | StartError::TooManyEntries | StartError::OutsideMemory => {
            Errno::ENOEXEC
        }
    }
}

/// Ends a program that is not finished, and forgets it.
fn give_up<C: RootCalls>(root: Root<C>, program: ProgramNumber) {
    // Both fail only if the root program has forgotten it already.
    let _ = root.stop(program);
    let _ = root.wait(program);
}

/// `fork`. Everything happens without a borrow of the layer, as long as its memory is copied:
/// otherwise the copy would find it in use for ever.
pub(crate) fn fork<C: RootCalls, M: Machine>(layer: &RefCell<Layer<C, M>>) -> i64 {
    let machine = { layer.borrow().machine };
    match machine.fork(&mut || word(copy(layer))) {
        Forked::Original(answer) => answer,
        Forked::Copy(number) => {
            if { layer.borrow_mut() }.begin_copy(number).is_err() {
                machine.exit(127);
            }
            0
        }
    }
}

/// Makes a copy of this program, and lets it run.
fn copy<C: RootCalls, M: Machine>(layer: &RefCell<Layer<C, M>>) -> Answer {
    let (root, machine) = {
        let layer = layer.borrow();
        (layer.root, layer.machine)
    };
    let error = |failure| About::NewProgram.errno(failure);
    { layer.borrow_mut() }.look_for_unknown()?;
    // From here on, no memory may be mapped or given back until the copy is complete.
    let (program, mut next) = root.copy(None).map_err(error)?;
    while let Some(address) = next {
        next = match root.copy(Some((program, address))) {
            Ok((_, next)) => next,
            Err(failure) => {
                give_up(root, program);
                return Err(error(failure));
            }
        };
    }
    let mut layer = layer.borrow_mut();
    let begin = |layer: &Layer<C, M>| {
        if program.get() > LAST {
            return Err(Errno::EAGAIN);
        }
        layer.let_in(program, ".")?;
        let start = machine.start_of_copies().ok_or(Errno::ENOSYS)?;
        root.begin(program, start, program.get()).map_err(error)
    };
    if let Err(errno) = begin(&layer) {
        give_up(root, program);
        layer.take_back(program);
        return Err(errno);
    }
    layer.children.push(program);
    Ok(program.get())
}

impl<C: RootCalls, M: Machine> Layer<C, M> {
    /// Admits a new program to all streams of the table, to the terminal and to the folders.
    fn let_in(&self, program: ProgramNumber, folder: &str) -> Result<(), Errno> {
        let error = |failure| match About::NewProgram.errno(failure) {
            Errno::EAGAIN => Err(Errno::EAGAIN),
            // The server has ended. The program finds out itself.
            _ => Ok(()),
        };
        for open in self.table.streams().filter(|open| open.number != 0) {
            let stream = Stream::new(self.link(open.service)?, open.number);
            stream.let_in(program).or_else(error)?;
        }
        if let Some(terminal) = self.terminal {
            for number in [1, 2] {
                let stream = Stream::new(self.link(terminal)?, number);
                stream.let_in(program).or_else(error)?;
            }
        }
        let files = Files::new(self.link(files::service()?)?);
        let mut result = files.let_into(program, "/", folder, Rights::ReadWrite);
        if result == Err(Error::NotAllowed.into()) {
            result = files.let_into(program, "/", folder, Rights::Read);
        }
        result.or_else(error)
    }

    /// Ends all admissions for a program that has never run.
    fn take_back(&self, program: ProgramNumber) {
        let streams = self.table.streams().map(|open| open.service);
        let services = streams.chain(self.terminal).chain(files::service());
        for service in services {
            if let Ok(link) = self.link(service) {
                // It fails only if the server has ended, and with it all admissions.
                let _ = link.take_back(program);
            }
        }
    }

    /// Reads the file of a program. Also returns whether its place is trusted.
    fn read_program(&mut self, path: &[u8]) -> Result<(Vec<u8>, bool), Errno> {
        let descriptor = path::descriptor_link(path);
        let target = match descriptor {
            Some(number) => Target::Own(Own::Descriptor(number)),
            None => self.target(file::AT_FOLDER, path)?,
        };
        let service = files::service()?;
        let (open, is_own) = match target {
            Target::Nothing => return Err(Errno::ENOENT),
            Target::Own(Own::Descriptor(number)) => match self.table.get(number.into())?.object {
                Object::Stream(open) if open.service == service => (open, false),
                _ => return Err(Errno::EACCES),
            },
            Target::Own(_) => return Err(Errno::EACCES),
            Target::File(path) => match self.open_file(&path, 0, true, Use::READ) {
                Ok(number) => (Open { service, number }, true),
                Err(Errno::EISDIR) => return Err(Errno::EACCES),
                Err(errno) => return Err(errno),
            },
        };
        let result = self.read_whole(open);
        if is_own && let Ok(link) = self.link(service) {
            let _ = Stream::new(link, open.number).close();
        }
        result
    }

    /// Reads an open file from its start, and leaves its position alone.
    fn read_whole(&self, open: Open) -> Result<(Vec<u8>, bool), Errno> {
        let error = |failure| About::Stream.errno(failure);
        let link = self.link(open.service)?;
        let stream = Stream::new(link, open.number()?);
        let files = Files::new(link);
        // All about this stream, so that nobody can exchange the file in between.
        let details = files.look_at_stream(stream).map_err(error)?;
        if details.thing != Thing::File {
            return Err(Errno::EACCES);
        }
        // Without this, a large file would end the program instead of failing here.
        let usage = self.root.usage().map_err(error)?;
        let left = usage.limit.get().saturating_sub(usage.used);
        if details.size.div_ceil(PAGE_SIZE) > left / 2 {
            return Err(Errno::ENOMEM);
        }
        let size = usize::try_from(details.size).map_err(|_| Errno::ENOMEM)?;
        let mut contents = alloc::vec![0; size];
        let mut done = 0;
        while let Some(rest) = contents.get_mut(done..).filter(|rest| !rest.is_empty()) {
            let place = u64::try_from(done).unwrap_or(u64::MAX);
            match files.read_at(stream, place, rest).map_err(error)? {
                0 => break,
                count => done = done.saturating_add(count),
            }
        }
        contents.truncate(done);
        Ok((contents, matches!(details.place, Place::Bin | Place::Usr)))
    }

    /// Finds the program for a path. For a script, that is the one in its first line.
    fn image(&mut self, path: &[u8], words: &[&[u8]]) -> Result<Image, Errno> {
        let (file, is_trusted) = self.read_program(path)?;
        // The start page has the exact limit, but the copy of the words comes before it. Without
        // memory for that, the program would end instead of getting an error.
        let size = words.iter().fold(0_usize, |size, word| {
            size.saturating_add(word.len()).saturating_add(1)
        });
        if size > start_page::MAX_SIZE {
            return Err(Errno::E2BIG);
        }
        let mut all: Vec<Vec<u8>> = words.iter().map(|word| word.to_vec()).collect();
        if all.is_empty() {
            // Linux does so too, because many programs expect a first word.
            all.push(Vec::new());
        }
        let Some(line) = script(&file) else {
            return Ok(Image {
                file,
                is_trusted,
                path: path.into(),
                words: all,
            });
        };
        let (program, argument) = line?;
        let mut new = Vec::from([program.to_vec()]);
        new.extend(argument.map(<[u8]>::to_vec));
        new.push(path.into());
        new.extend(all.into_iter().skip(1));
        let (file, is_trusted) = self.read_program(program)?;
        if script(&file).is_some() {
            return Err(Errno::ENOEXEC);
        }
        let path = new.first().cloned().unwrap_or_default();
        Ok(Image {
            file,
            is_trusted,
            path,
            words: new,
        })
    }

    /// Makes a new program from its file, with the mark if it needs one.
    fn load(&self, image: &Image) -> Result<Loaded, Errno> {
        let priority = Priority::new(PRIORITY).ok_or(Errno::EIO)?;
        let loaded = self.root.load_here(&image.file, priority);
        let loaded = loaded.map_err(start_error)?;
        let finish = || {
            if !image.is_trusted {
                let marked = self.root.mark_untrusted(loaded.program);
                marked.map_err(|error| match error {
                    MarkError::NoProtection => Errno::EACCES,
                    MarkError::Failed(failure) => About::NewProgram.errno(failure),
                })?;
            }
            if let Some(name) = name_for_lists(&image.path) {
                // Only lists show it.
                let _ = self.root.set_name(loaded.program, name);
            }
            Ok(())
        };
        finish().inspect_err(|_| give_up(self.root, loaded.program))?;
        Ok(loaded)
    }

    /// Writes the start page of a new program. Returns its argument.
    fn give_start(
        &self,
        loaded: &Loaded,
        image: &Image,
        environment: &[&[u8]],
        table: &Table,
        start: UnixStart,
    ) -> Result<u64, Errno> {
        if !is_unix(&image.file) && image.words.iter().any(|word| str::from_utf8(word).is_err()) {
            return Err(Errno::EINVAL);
        }
        let mut start = start;
        for (number, description, _) in table.all() {
            let stream = match description.object {
                Object::Stream(open) => open.page_stream(),
                _ => None,
            };
            let is_nowhere = description.object == Object::Null;
            let Streams {
                stdin,
                stdout,
                stderr,
            } = &mut start.streams;
            let nowhere = &mut start.nowhere;
            let (place, flag) = match number {
                0 => (stdin, &mut nowhere.stdin),
                1 => (stdout, &mut nowhere.stdout),
                2 => (stderr, &mut nowhere.stderr),
                _ => continue,
            };
            (*place, *flag) = (stream, is_nowhere);
        }
        let descriptors = table.all().filter_map(|(number, description, same_as)| {
            let object = match &description.object {
                Object::Stream(open) => start_page::Object::Stream(open.page_stream()?),
                Object::Folder(folder) => start_page::Object::Folder(folder.path.as_bytes()),
                Object::Null => start_page::Object::Null,
                Object::Zero => start_page::Object::Zero,
                Object::Random => start_page::Object::Random,
            };
            Some(Descriptor {
                number,
                object,
                usage: description.usage,
                same_as,
            })
        });
        let words = image.words.iter().map(Vec::as_slice);
        let environment = environment.iter().copied();
        let argument = self
            .root
            .give_unix_start(loaded, &start, words, environment, descriptors);
        argument.map_err(|failure| match failure {
            Failure::Error(Error::LimitReached) => Errno::E2BIG,
            failure => About::NewProgram.errno(failure),
        })
    }

    /// `execve`. Returns only if it fails.
    fn exec(&mut self, caller: Caller, [path, words, environment]: [u64; 3]) -> Errno {
        match self.try_exec(caller, [path, words, environment]) {
            Ok(never) => match never {},
            Err(errno) => errno,
        }
    }

    /// Does the same, with the error where `?` wants it.
    fn try_exec(
        &mut self,
        caller: Caller,
        [path, words, environment]: [u64; 3],
    ) -> Result<core::convert::Infallible, Errno> {
        let image = self.image(caller.text(path), &caller.texts(words))?;
        let loaded = self.load(&image)?;
        let mut table = self.table.clone();
        let gone = table.end_for_exec();
        let (alarm, interval) = self.alarm_for_exec();
        let ignored = self.signals.ignored();
        let blocked = self.signals.blocked();
        let start = UnixStart {
            streams: Streams::default(),
            nowhere: Nowhere::default(),
            terminal: self.terminal,
            program: self.program,
            creator: self.creator,
            ignored,
            blocked,
            alarm,
            interval,
            umask: self.umask,
        };
        let environment = caller.texts(environment);
        let argument = self
            .give_start(&loaded, &image, &environment, &table, start)
            .inspect_err(|_| give_up(self.root, loaded.program))?;
        // From here on, nothing can fail any more, apart from a root program that breaks its
        // rules.
        for description in gone {
            let _ = self.end(Some(description));
        }
        self.links.clear_buffers();
        let known = self.signals.known_after_exec();
        // Signals that only the layer knows, and that are blocked, wait at the root program now.
        let mut kept = self.own_signals.common(blocked).common(known);
        while let Some(signal) = kept.lowest() {
            let own = Recipients::Program(self.program.get());
            let _ = self.root.send_signal(own, Some(signal));
            kept = kept.without(signal);
        }
        let failure = self
            .root
            .become_program(loaded.program, loaded.start, argument, known);
        give_up(self.root, loaded.program);
        Err(About::NewProgram.errno(failure))
    }

    /// `posix_spawn`.
    fn spawn(&mut self, caller: Caller, address: u64) -> Answer {
        /// `POSIX_SPAWN_SETSCHEDPARAM` and `POSIX_SPAWN_SETSCHEDULER`.
        const SCHEDULE: u64 = 16 | 32;
        /// `POSIX_SPAWN_SETSID`.
        const SESSION: u64 = 128;
        let wish: Spawn = caller.read(address);
        if wish.flags & SESSION != 0 {
            return Err(Errno::EPERM);
        }
        if wish.flags & SCHEDULE != 0 {
            return Err(Errno::ENOSYS);
        }
        self.look_for_unknown()?;
        // While the new program is prepared, the table and the folder are those of it.
        let own = self.table.clone();
        let result = self.prepare(caller, &wish);
        let new = core::mem::replace(&mut self.table, own);
        self.elsewhere = None;
        // The program itself never wanted what was opened for the new one.
        let mut opened: Vec<Open> = new.streams().chain(self.opened.drain(..)).collect();
        opened.retain(|open| !self.table.streams().any(|other| other == *open));
        opened.sort_unstable_by_key(|open| open.number);
        opened.dedup();
        for open in opened {
            let _ = self.close_stream(open);
        }
        let program = result?;
        self.children.push(program);
        Ok(program.get())
    }

    /// Makes the program for `posix_spawn`, and lets it run.
    fn prepare(&mut self, caller: Caller, wish: &Spawn) -> Result<ProgramNumber, Errno> {
        let mut action = wish.actions;
        while action != 0 {
            let one: Action = caller.read(action);
            self.act(caller, one, action.saturating_add(PATH_AT))?;
            action = one.after;
        }
        self.table.end_for_exec();
        let words = caller.texts(wish.words);
        let image = self.find_image(caller, wish, &words)?;
        let loaded = self.load(&image)?;
        let program = loaded.program;
        self.finish(caller, wish, &image, &loaded)
            .inspect_err(|_| {
                give_up(self.root, program);
                self.take_back(program);
            })?;
        Ok(program)
    }

    /// Carries out one action of `posix_spawn`.
    fn act(&mut self, caller: Caller, action: Action, path: u64) -> Result<(), Errno> {
        const CLOSE: u32 = 1;
        const DUPLICATE: u32 = 2;
        const OPEN: u32 = 3;
        const FOLDER: u32 = 4;
        const OPEN_FOLDER: u32 = 5;
        let number = u64::from(action.number);
        match action.command {
            CLOSE => {
                // Those that are not open are no mistake, as in other systems.
                let _ = self.table.close(number);
            }
            DUPLICATE => self.place(action.source.into(), number)?,
            OPEN => {
                let _ = self.table.close(number);
                let new = self.open(caller, [file::AT_FOLDER, path, action.flags.into()])?;
                if let Object::Stream(open) = self.table.get(new)?.object {
                    // A later action can close it for the new program.
                    self.opened.push(open);
                }
                if new != number {
                    let ends = self.table.ends_at_exec(new)?;
                    self.place(new, number)?;
                    self.table.set_ends_at_exec(number, ends)?;
                    let _ = self.table.close(new);
                }
            }
            FOLDER | OPEN_FOLDER => {
                let target = if action.command == FOLDER {
                    self.target(file::AT_FOLDER, caller.text(path))?
                } else {
                    self.target(number, b".")?
                };
                let Target::File(path) = target else {
                    return Err(Errno::ENOTDIR);
                };
                if self.details(&path, true)?.thing != Thing::Folder {
                    return Err(Errno::ENOTDIR);
                }
                self.elsewhere = Some(self.whole_path(&path)?);
            }
            _ => return Err(Errno::EINVAL),
        }
        Ok(())
    }

    /// Makes a descriptor lead to the same as another one, and keeps it open for `exec`.
    fn place(&mut self, old: u64, new: u64) -> Result<(), Errno> {
        if old == new {
            return self.table.set_ends_at_exec(new, false);
        }
        let place = usize::try_from(new).map_err(|_| Errno::EBADF)?;
        // What was there stays open for this program.
        self.table.duplicate(old, place, false).map(drop)
    }

    /// Finds the file for `posix_spawn`, or for `posix_spawnp`, which looks in several folders
    /// and lets the shell run what is no program.
    fn find_image(
        &mut self,
        caller: Caller,
        wish: &Spawn,
        words: &[&[u8]],
    ) -> Result<Image, Errno> {
        let name = caller.text(wish.path);
        if wish.search == 0 {
            return self.image(name, words);
        }
        if name.is_empty() {
            return Err(Errno::ENOENT);
        }
        if name.contains(&b'/') {
            return self.image_or_script(name, words);
        }
        let mut last = Errno::ENOENT;
        for folder in caller.text(wish.search).split(|byte| *byte == b':') {
            let folder = if folder.is_empty() { b"." } else { folder };
            let path = [folder, b"/", name].concat();
            match self.image_or_script(&path, words) {
                Err(Errno::EACCES) => last = Errno::EACCES,
                Err(Errno::ENOENT | Errno::ENOTDIR | Errno::ENAMETOOLONG) => {}
                result => return result,
            }
        }
        Err(last)
    }

    /// Finds the file at a path, or the shell if this is no program.
    fn image_or_script(&mut self, path: &[u8], words: &[&[u8]]) -> Result<Image, Errno> {
        let image = self.image(path, words)?;
        // The checks of `load` come later. This one tells a text from a program.
        if image.file.starts_with(b"\x7fELF") {
            return Ok(image);
        }
        let mut all = Vec::from([words.first().copied().unwrap_or(b"sh"), path]);
        all.extend(words.iter().skip(1));
        self.image(b"/bin/sh", &all)
    }

    /// Gives a new program everything besides its file, and lets it run.
    fn finish(
        &mut self,
        caller: Caller,
        wish: &Spawn,
        image: &Image,
        loaded: &Loaded,
    ) -> Result<(), Errno> {
        /// `POSIX_SPAWN_SETPGROUP`, `POSIX_SPAWN_SETSIGDEF` and `POSIX_SPAWN_SETSIGMASK`.
        const GROUP: u64 = 2;
        const USUAL: u64 = 4;
        const BLOCKED: u64 = 8;
        let error = |failure| About::NewProgram.errno(failure);
        let program = loaded.program;
        if program.get() > LAST {
            return Err(Errno::EAGAIN);
        }
        self.allow(program, is_unix(&image.file))?;
        let group = if wish.flags & GROUP == 0 {
            Some(self.root.group_of(None).map_err(error)?.0)
        } else {
            ProgramNumber::new(wish.group)
        };
        self.root.set_group(Some(program), group).map_err(error)?;

        let mut ignored = self.signals.ignored();
        if wish.flags & USUAL != 0 {
            ignored = ignored.minus(SignalSet(wish.usual[0]));
        }
        let blocked = if wish.flags & BLOCKED != 0 {
            SignalSet(wish.blocked[0])
        } else {
            self.signals.blocked()
        };
        let signals = Signals::new(ignored, blocked);
        let handled = self.root.handle(signals.known_to_root(), Some(program));
        handled.map_err(error)?;

        let start = UnixStart {
            streams: Streams::default(),
            nowhere: Nowhere::default(),
            terminal: self.terminal,
            program,
            creator: self.program,
            ignored: signals.ignored(),
            blocked: signals.blocked(),
            alarm: None,
            interval: 0,
            umask: self.umask,
        };
        let environment = caller.texts(wish.environment);
        let argument = self.give_start(loaded, image, &environment, &self.table, start)?;
        self.let_in(program, self.elsewhere.as_deref().unwrap_or("."))?;
        self.root
            .begin(program, loaded.start, argument)
            .map_err(error)
    }

    /// Allows a new program all names that this one may use, as far as the layer knows them.
    fn allow(&self, program: ProgramNumber, copies: bool) -> Result<(), Errno> {
        let names = [
            protocol::files::SERVICE,
            clock::SERVICE,
            pipes::SERVICE,
            random::SERVICE,
            protocol::log::SERVICE,
            network::SERVICE,
            network::LISTEN_SERVICE,
        ];
        let names = names.into_iter().filter_map(Name::new);
        for name in names.chain(self.terminal) {
            match self.root.allow(program, Permission::Connect, name) {
                // Nobody can give what they do not have.
                Ok(()) | Err(Failure::Error(Error::NotAllowed)) => {}
                Err(failure) => return Err(About::NewProgram.errno(failure)),
            }
        }
        if copies {
            let allowed = self.root.allow_copies(program);
            allowed.map_err(|failure| About::NewProgram.errno(failure))?;
        }
        Ok(())
    }

    /// Finds out whether there are children of which the layer does not know, before the first one
    /// of which it does. It has them only after `exec`.
    fn look_for_unknown(&mut self) -> Result<(), Errno> {
        if self.has_unknown && self.children.is_empty() {
            let found = self.root.wait_now(None, true);
            if found == Err(Error::NotFound.into()) {
                self.has_unknown = false;
            } else {
                found.map_err(|failure| About::Program.errno(failure))?;
            }
        }
        Ok(())
    }

    /// Asks for the results of all programs that have ended. Returns whether others still run.
    fn gather(&mut self) -> Result<bool, Errno> {
        loop {
            let (program, ending) = match self.root.wait_now(None, true) {
                Ok(Some(ended)) => ended,
                Ok(None) => return Ok(true),
                Err(Failure::Error(Error::NotFound)) => return Ok(false),
                Err(failure) => return Err(About::Program.errno(failure)),
            };
            let group = self.root.group_of(Some(program));
            let group = group.map_or(0, |(group, _)| group.get());
            let taken = self.root.wait_now(Some(program), false);
            taken.map_err(|failure| About::Program.errno(failure))?;
            self.children.retain(|child| *child != program);
            self.ended.push(Ended {
                program,
                group,
                status: status_of(ending),
            });
        }
    }

    /// Forgets all programs that have ended, because this one does not want to hear of them.
    pub(crate) fn drop_ended(&mut self) -> Result<bool, Errno> {
        let others = self.gather()?;
        self.ended.clear();
        Ok(others)
    }

    /// Looks for a program that has ended. `Ok(None)` if there are some, but none has ended yet.
    fn find_ended(&mut self, who: Who, keep: bool) -> Result<Option<(u64, u32)>, Errno> {
        if self.signals.ignores_children() {
            return if self.drop_ended()? {
                Ok(None)
            } else {
                Err(Errno::ECHILD)
            };
        }
        if matches!(who, Who::Group(_)) {
            let others = self.gather()?;
            // After `exec`, the layer does not know all children.
            self.has_unknown &= others;
        }
        let is_meant = |one: &Ended| match who {
            Who::Any => true,
            Who::One(program) => one.program == program,
            Who::Group(group) => one.group == group,
        };
        if let Some(place) = self.ended.iter().position(is_meant) {
            let one = self.ended.get(place).copied().ok_or(Errno::ECHILD)?;
            if !keep {
                self.ended.remove(place);
            }
            return Ok(Some((one.program.get(), one.status)));
        }
        let program = match who {
            Who::Any => None,
            Who::One(program) => Some(program),
            Who::Group(group) => {
                let is_in = |child: &ProgramNumber| {
                    let found = self.root.group_of(Some(*child));
                    found.is_ok_and(|(found, _)| found.get() == group)
                };
                let is_there = self.has_unknown || self.children.iter().any(is_in);
                return if is_there {
                    Ok(None)
                } else {
                    Err(Errno::ECHILD)
                };
            }
        };
        match self.root.wait_now(program, keep) {
            Ok(None) => Ok(None),
            Ok(Some((program, ending))) => {
                if !keep {
                    self.children.retain(|child| *child != program);
                }
                Ok(Some((program.get(), status_of(ending))))
            }
            Err(Failure::Error(Error::NotFound | Error::NotAllowed)) => Err(Errno::ECHILD),
            Err(failure) => Err(About::Program.errno(failure)),
        }
    }

    /// `wait4`.
    fn wait(&mut self, caller: Caller, [who, status, options, usage]: [u64; 4]) -> Step {
        /// `WNOHANG`.
        const NO_WAIT: u64 = 1;
        // `WUNTRACED` and `WCONTINUED` never find anything.
        if options & !(NO_WAIT | 2 | 8) != 0 {
            return Step::Done(Err(Errno::EINVAL));
        }
        let number = (who & 0xffff_ffff) << 32;
        let number = number.cast_signed() >> 32;
        let who = match number {
            -1 => Ok(Who::Any),
            0 => self.own_group().map(Who::Group),
            1.. => ProgramNumber::new(number.unsigned_abs())
                .map(Who::One)
                .ok_or(Errno::ECHILD),
            _ => Ok(Who::Group(number.unsigned_abs())),
        };
        match who.and_then(|who| self.find_ended(who, false)) {
            Err(errno) => Step::Done(Err(errno)),
            Ok(None) if options & NO_WAIT != 0 => Step::Done(Ok(0)),
            Ok(None) => Step::Wait(None),
            Ok(Some((program, how))) => {
                caller.write_some(status, how);
                caller.write_some(usage, [0_u64; 18]);
                Step::Done(Ok(program))
            }
        }
    }

    /// `waitid`.
    fn wait_for_id(&mut self, caller: Caller, [kind, id, info, options]: [u64; 4]) -> Step {
        const NO_WAIT: u64 = 1;
        const ENDED: u64 = 4;
        const KEEP: u64 = 0x0100_0000;
        if options & !(NO_WAIT | 2 | ENDED | 8 | KEEP) != 0 || options & (2 | ENDED | 8) == 0 {
            return Step::Done(Err(Errno::EINVAL));
        }
        let who = match (kind, ProgramNumber::new(id)) {
            (0, _) => Ok(Who::Any),
            (1, Some(program)) => Ok(Who::One(program)),
            (2, None) => self.own_group().map(Who::Group),
            (2, Some(group)) => Ok(Who::Group(group.get())),
            _ => Err(Errno::EINVAL),
        };
        // Somebody who only asks for stopped programs must not take the result of others.
        let keep = options & KEEP != 0 || options & ENDED == 0;
        let found = who.and_then(|who| self.find_ended(who, keep));
        match found.map(|found| found.filter(|_| options & ENDED != 0)) {
            Err(errno) => Step::Done(Err(errno)),
            Ok(None) if options & NO_WAIT != 0 => {
                caller.write_some(info, Info::default());
                Step::Done(Ok(0))
            }
            Ok(None) => Step::Wait(None),
            Ok(Some((program, status))) => {
                caller.write_some(info, Info::of_child(program, status));
                Step::Done(Ok(0))
            }
        }
    }

    /// Returns the group of this program.
    pub(crate) fn own_group(&self) -> Result<u64, Errno> {
        let group = self.root.group_of(None);
        let (group, _) = group.map_err(|failure| About::Program.errno(failure))?;
        Ok(group.get())
    }

    /// Returns the group and the session of a program. 0 means this one.
    fn group_of(&self, program: u64) -> Result<(u64, u64), Errno> {
        let program = match program & 0xffff_ffff {
            0 => None,
            number => Some(ProgramNumber::new(number).ok_or(Errno::ESRCH)?),
        };
        let found = self.root.group_of(program);
        let (group, session) = found.map_err(|failure| About::Program.errno(failure))?;
        Ok((group.get(), session.get()))
    }

    /// `setpgid`.
    fn set_group(&self, program: u64, group: u64) -> Answer {
        let number = |word: u64| {
            let is_negative = word & 0x8000_0000 != 0;
            (!is_negative)
                .then_some(word & 0xffff_ffff)
                .ok_or(Errno::EINVAL)
        };
        let (group, program) = (number(group)?, number(program)?);
        let set = self
            .root
            .set_group(ProgramNumber::new(program), ProgramNumber::new(group));
        set.map_err(|failure| About::Program.errno(failure))?;
        Ok(0)
    }

    /// Carries out the requests of this part. `None` if the number belongs to another one.
    pub(crate) fn attempt_programs(
        &mut self,
        caller: Caller,
        number: u64,
        [a, b, c, d, ..]: [u64; 6],
        _progress: &mut Progress,
    ) -> Option<Step> {
        Some(Step::Done(match number {
            request::EXECVE => Err(self.exec(caller, [a, b, c])),
            request::HYLE_SPAWN => self.spawn(caller, a),
            request::WAIT4 => return Some(self.wait(caller, [a, b, c, d])),
            request::WAITID => return Some(self.wait_for_id(caller, [a, b, c, d])),
            request::GETPID | request::GETTID | request::SET_TID_ADDRESS => Ok(self.program.get()),
            request::GETPPID => Ok(self.creator.get()),
            request::GETPGID => self.group_of(a).map(|(group, _)| group),
            request::GETSID => self.group_of(a).map(|(_, session)| session),
            request::SETPGID => self.set_group(a, b),
            request::SETSID => Err(Errno::EPERM),
            _ => return None,
        }))
    }
}
