//! Descriptors: reading, writing, and waiting for several of them.

use alloc::vec::Vec;

use protocol::files::TOO_FAR;
use protocol::pipes::{self, NO_READER};
use protocol::programs::Signal;
use protocol::start_page::Use;
use protocol::streams::{Direction, MAX_STREAMS};
use protocol::terminal::{INPUT, OUTPUT};
use protocol::{Error, Failure, Name};
use runtime::files::Files;
use runtime::random::Random;
use runtime::root::RootCalls;
use runtime::streams::Stream;

use crate::caller::Caller;
use crate::errno::{About, Answer, Errno};
use crate::files;
use crate::layer::{Layer, Machine, Progress, Step};
use crate::numbers::{event, file, request};
use crate::signals;
use crate::table::{Description, MAX_DESCRIPTORS, Object, Open};
use crate::time::{MILLION, Timespec};

/// How often the layer asks again if the file server cannot remember one more request, because
/// too many others wait for a stick.
const TRIES: usize = 1_000;

/// One part of what `readv` and `writev` read or write.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Part {
    /// Where it is.
    start: u64,
    /// How many bytes it has.
    size: u64,
}

/// What `poll` gets for one descriptor.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Wanted {
    /// The descriptor. A negative one is ignored.
    number: i32,
    /// What to wait for.
    events: u16,
    /// What is there.
    found: u16,
}

/// Where a transfer begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    /// At the position, which moves on.
    Position,
    /// At this byte, and the position stays.
    Byte(u64),
}

/// Returns what a stream is asked for with these events. `None` if there is nothing to ask.
const fn direction(reads: bool, writes: bool) -> Option<Direction> {
    match (reads, writes) {
        (true, true) => Some(Direction::Both),
        (true, false) => Some(Direction::Read),
        (false, true) => Some(Direction::Write),
        (false, false) => None,
    }
}

/// Returns whether a direction has reading and writing in it.
const fn both(direction: Option<Direction>) -> (bool, bool) {
    match direction {
        Some(Direction::Both) => (true, true),
        Some(Direction::Read) => (true, false),
        Some(Direction::Write) => (false, true),
        None => (false, false),
    }
}

/// Turns a size into a number for the answer.
fn count(size: usize) -> u64 {
    u64::try_from(size).unwrap_or(u64::MAX)
}

/// Returns the parts of a list that have any bytes.
fn parts(caller: Caller, list: u64, length: u64) -> Result<Vec<Part>, Errno> {
    if length > 1_024 {
        return Err(Errno::EINVAL);
    }
    let mut parts = Vec::new();
    let mut sum = 0_u64;
    for number in 0..length {
        let part: Part = caller.read(list.saturating_add(number.saturating_mul(16)));
        sum = sum.checked_add(part.size).ok_or(Errno::EINVAL)?;
        if part.size != 0 {
            parts.push(part);
        }
    }
    i64::try_from(sum).map_err(|_| Errno::EINVAL)?;
    Ok(parts)
}

/// Returns the first part behind `done` bytes, cut to what is left of it.
fn next_part(parts: &[Part], done: u64) -> Option<Part> {
    let mut done = done;
    for part in parts {
        if let Some(size) = part.size.checked_sub(done)
            && size != 0
        {
            let start = part.start.saturating_add(done);
            return Some(Part { start, size });
        }
        done = done.saturating_sub(part.size);
    }
    None
}

impl<C: RootCalls, M: Machine> Layer<C, M> {
    /// Fills bytes with random ones.
    ///
    /// # Errors
    /// `ENOSYS` if the computer has no good source.
    pub(crate) fn fill_random(&self, bytes: &mut [u8]) -> Result<(), Errno> {
        let service = Name::new(protocol::random::SERVICE).ok_or(Errno::EIO)?;
        let filled = Random::new(self.link(service)?).fill(bytes);
        filled.map_err(|_| Errno::ENOSYS)
    }

    /// Returns whether a descriptor leads to a terminal.
    pub(crate) fn is_terminal(&self, number: u64) -> Result<bool, Errno> {
        Ok(match self.table.get(number)?.object {
            Object::Stream(open) => self.is_terminal_service(open.service),
            _ => false,
        })
    }

    /// Returns whether a service is a terminal.
    pub(crate) fn is_terminal_service(&self, service: Name) -> bool {
        self.terminal == Some(service) || files::terminal_number(service) != 0
    }

    /// Returns the stream for one direction. The terminal of the session has two, and each descriptor
    /// that leads to it can use both, as on Linux.
    fn side(&self, open: Open, writes: bool) -> Open {
        if self.terminal != Some(open.service) {
            return open;
        }
        let number = if writes { OUTPUT } else { INPUT };
        Open { number, ..open }
    }

    /// Closes a stream that no description of this program names any more.
    ///
    /// Those of the terminal stay open until the program ends. Another description can lead to the
    /// same one, and `/dev/tty` must work at any time.
    pub(crate) fn close_stream(&self, open: Open) -> Result<(), Failure> {
        if self.terminal == Some(open.service) {
            return Ok(());
        }
        self.try_stream(open, |stream| stream.close())
    }

    /// Does something with a stream, again and again if the file server is too busy.
    pub(crate) fn try_stream<T>(
        &self,
        open: Open,
        work: impl Fn(Stream<'_, C>) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let gone = Failure::Error(Error::Gone);
        let number = open.number().map_err(|_| gone)?;
        let stream = Stream::new(self.links.get(open.service)?, number);
        let is_file = files::service() == Ok(open.service);
        for _ in 0..TRIES {
            match work(stream) {
                Err(Failure::Error(Error::LimitReached)) if is_file => self.machine.pass_time(),
                result => return result,
            }
        }
        Err(Error::NotYet.into())
    }

    /// Makes sure that the server of an open stream signals when it is ready.
    ///
    /// # Errors
    /// `EIO` if that server has ended. A stream of the next one can have the same number.
    fn prepare_to_wait(&mut self, service: Name) -> Result<(), Errno> {
        if self.note_end(service) {
            return Err(Errno::EIO);
        }
        self.listen_to(service)
    }

    /// Returns how long to wait for a file server that is too busy. It signals nobody.
    fn wait_for_files(&mut self) -> Result<Step, Errno> {
        Ok(Step::Wait(Some(self.now()?.saturating_add(MILLION))))
    }

    /// Reads once from a stream. `None` means that there is nothing at the moment.
    fn read_stream(&mut self, open: Open, at: At, to: &mut [u8]) -> Result<Option<usize>, Errno> {
        let open = self.side(open, false);
        let is_file = open.service == files::service()?;
        if !is_file {
            if at != At::Position {
                return Err(Errno::ESPIPE);
            }
            self.prepare_to_wait(open.service)?;
            if self.is_terminal_service(open.service) {
                self.check_front(open.service)?;
            }
        }
        let to = core::cell::RefCell::new(to);
        let read = self.try_stream(open, |stream| {
            let mut to = to.borrow_mut();
            match at {
                At::Position => stream.read_now(&mut to),
                At::Byte(place) => {
                    let files = Files::new(self.links.get(open.service)?);
                    files.read_at(stream, place, &mut to)
                }
            }
        });
        match read {
            Ok(count) => Ok(Some(count)),
            Err(Failure::Error(Error::NotYet)) => Ok(None),
            Err(failure) => Err(About::Stream.errno(failure)),
        }
    }

    /// Writes once to a stream. `None` means that there is no room at the moment.
    fn write_stream(&mut self, open: Open, at: At, from: &[u8]) -> Result<Option<usize>, Errno> {
        let open = self.side(open, true);
        let is_file = open.service == files::service()?;
        if !is_file {
            if at != At::Position {
                return Err(Errno::ESPIPE);
            }
            self.prepare_to_wait(open.service)?;
        }
        let write = |layer: &Self| {
            layer.try_stream(open, |stream| match at {
                At::Position => stream.write_now(from),
                At::Byte(place) => {
                    let files = Files::new(layer.links.get(open.service)?);
                    files.write_at(stream, place, from)
                }
            })
        };
        let mut written = write(self);
        if is_file && written == Err(TOO_FAR.into()) {
            // The program writes far behind the end. The gap is filled with zeros first.
            let place = match at {
                At::Byte(place) => place,
                At::Position => {
                    let link = self.link(open.service)?;
                    let stream = Stream::new(link, open.number()?);
                    let here = protocol::files::Origin::Position;
                    let place = Files::new(link).seek(stream, 0, here);
                    place.map_err(|failure| About::Stream.errno(failure))?.0
                }
            };
            self.set_size(open, place)?;
            written = write(self);
        }
        match written {
            Ok(count) => Ok(Some(count)),
            Err(Failure::Error(Error::NotYet)) => Ok(None),
            Err(Failure::Error(error)) if error == NO_READER && !is_file => {
                if let Some(signal) = Signal::new(signals::PIPE) {
                    self.own_signals = self.own_signals.with(signal);
                }
                Err(Errno::EPIPE)
            }
            Err(failure) => Err(About::Stream.errno(failure)),
        }
    }

    /// Reads into these parts.
    fn read(
        &mut self,
        caller: Caller,
        number: u64,
        parts: &[Part],
        at: At,
        progress: &mut Progress,
    ) -> Step {
        let result = self.read_parts(caller, number, parts, at, progress);
        // What has arrived counts more than an error behind it.
        match result {
            Err(_) if progress.count > 0 => Step::Done(Ok(progress.count)),
            Err(errno) => Step::Done(Err(errno)),
            Ok(step) => step,
        }
    }

    /// Does the same, with the error of the last part.
    fn read_parts(
        &mut self,
        caller: Caller,
        number: u64,
        parts: &[Part],
        at: At,
        progress: &mut Progress,
    ) -> Result<Step, Errno> {
        let description = self.table.get(number)?;
        let usage = description.usage;
        if !usage.has(Use::READ) {
            return Err(Errno::EBADF);
        }
        let open = match &description.object {
            Object::Stream(open) => *open,
            Object::Folder(_) => return Err(Errno::EISDIR),
            Object::Null => return Ok(Step::Done(Ok(0))),
            Object::Zero | Object::Random => {
                let is_zero = description.object == Object::Zero;
                while let Some(part) = next_part(parts, progress.count) {
                    let bytes = caller.bytes(part.start, part.size);
                    if is_zero {
                        bytes.fill(0);
                    } else {
                        self.fill_random(bytes).map_err(|_| Errno::EIO)?;
                    }
                    progress.count = progress.count.saturating_add(part.size);
                }
                return Ok(Step::Done(Ok(progress.count)));
            }
        };
        let is_file = open.service == files::service()?;
        let is_terminal = self.is_terminal_service(open.service);
        if parts.is_empty() {
            return Ok(Step::Done(Ok(0)));
        }
        while let Some(part) = next_part(parts, progress.count) {
            let place = match at {
                At::Position => At::Position,
                At::Byte(first) => At::Byte(first.saturating_add(progress.count)),
            };
            let bytes = caller.bytes(part.start, part.size);
            match self.read_stream(open, place, bytes)? {
                None if is_file && progress.count == 0 => return self.wait_for_files(),
                None if usage.has(Use::NEVER_WAIT) && progress.count == 0 => {
                    return Err(Errno::EAGAIN);
                }
                None if is_terminal && !usage.has(Use::NEVER_WAIT) => {
                    return self.wait_for_keys(open.service, parts, progress);
                }
                None if progress.count > 0 => break,
                None => return Ok(Step::Wait(None)),
                Some(0) => break,
                Some(read) => {
                    progress.count = progress.count.saturating_add(count(read));
                    // `VTIME` counts from the last key.
                    progress.has_begun = false;
                }
            }
            if is_terminal {
                match self.wait_for_keys(open.service, parts, progress)? {
                    // The terminal signals only after it has said that it has no more keys.
                    Step::Wait(_) => continue,
                    done => return Ok(done),
                }
            }
            // A pipe gives what it has. A file gives all that was asked for.
            if !is_file {
                break;
            }
        }
        Ok(Step::Done(Ok(progress.count)))
    }

    /// Decides whether a `read` from a terminal has enough, after everything was taken that was
    /// there: `VMIN` and `VTIME` say so if it reads as bytes. By lines, one line is enough.
    fn wait_for_keys(
        &mut self,
        service: Name,
        parts: &[Part],
        progress: &mut Progress,
    ) -> Result<Step, Errno> {
        let done = Step::Done(Ok(progress.count));
        let Some((least, tenths)) = self.settings(service)?.patience() else {
            return Ok(if progress.count > 0 {
                done
            } else {
                Step::Wait(None)
            });
        };
        let room = parts
            .iter()
            .fold(0_u64, |sum, part| sum.saturating_add(part.size));
        if progress.count >= room.min(least.max(1).into()) || (least, tenths) == (0, 0) {
            return Ok(done);
        }
        // With both, the time begins with the first byte.
        if tenths == 0 || (least > 0 && progress.count == 0) {
            return Ok(Step::Wait(None));
        }
        let now = self.now()?;
        if !progress.has_begun {
            progress.has_begun = true;
            progress.deadline = Some(now.saturating_add(u64::from(tenths) * 100_000_000));
        }
        Ok(match progress.deadline {
            Some(deadline) if now < deadline => Step::Wait(Some(deadline)),
            _ => done,
        })
    }

    /// Writes these parts.
    fn write(
        &mut self,
        caller: Caller,
        number: u64,
        parts: &[Part],
        at: At,
        progress: &mut Progress,
    ) -> Step {
        match self.write_parts(caller, number, parts, at, progress) {
            Err(_) if progress.count > 0 => Step::Done(Ok(progress.count)),
            Err(errno) => Step::Done(Err(errno)),
            Ok(step) => step,
        }
    }

    /// Does the same, with the error of the last part.
    fn write_parts(
        &mut self,
        caller: Caller,
        number: u64,
        parts: &[Part],
        at: At,
        progress: &mut Progress,
    ) -> Result<Step, Errno> {
        let description = self.table.get(number)?;
        let usage = description.usage;
        if !usage.has(Use::WRITE) {
            return Err(Errno::EBADF);
        }
        let open = match description.object {
            Object::Stream(open) => open,
            _ => {
                let sizes = parts.iter().map(|part| part.size);
                return Ok(Step::Done(Ok(sizes.fold(0, u64::saturating_add))));
            }
        };
        // A short text in several parts must not be mixed with that of others, so it goes out as
        // one.
        let total = parts
            .iter()
            .fold(0_u64, |sum, part| sum.saturating_add(part.size));
        let joined: Vec<u8> = if parts.len() > 1 && total <= 65_536 {
            let texts = parts
                .iter()
                .map(|part| caller.constant_bytes(part.start, part.size));
            texts.flatten().copied().collect()
        } else {
            Vec::new()
        };
        while progress.count < total {
            let done = usize::try_from(progress.count).unwrap_or(usize::MAX);
            let bytes = match joined.get(done..) {
                Some(rest) if !rest.is_empty() => rest,
                _ => next_part(parts, progress.count)
                    .map_or(&[][..], |part| caller.constant_bytes(part.start, part.size)),
            };
            let place = match at {
                At::Position => At::Position,
                At::Byte(first) => At::Byte(first.saturating_add(progress.count)),
            };
            match self.write_stream(open, place, bytes)? {
                None if open.service == files::service()? => return self.wait_for_files(),
                None if !usage.has(Use::NEVER_WAIT) => return Ok(Step::Wait(None)),
                None if progress.count > 0 => break,
                None => return Err(Errno::EAGAIN),
                Some(written) => {
                    progress.count = progress.count.saturating_add(count(written));
                }
            }
        }
        Ok(Step::Done(Ok(progress.count)))
    }

    /// Closes what no descriptor leads to any more.
    pub(crate) fn end(&self, description: Option<Description>) -> Answer {
        if let Some(Description {
            object: Object::Stream(open),
            ..
        }) = description
        {
            let closed = self.close_stream(open);
            closed.map_err(|failure| match failure {
                // The stream is gone with its server, and there is nothing left to close.
                Failure::Error(Error::Gone | Error::NotFound) => Errno::EIO,
                failure => About::Stream.errno(failure),
            })?;
        }
        Ok(0)
    }

    /// `dup2` and `dup3`.
    fn duplicate(&mut self, old: u64, new: u64, flags: Option<u64>) -> Answer {
        self.table.get(old)?;
        let ends = match flags {
            None if old == new => return Ok(new),
            Some(_) if old == new => return Err(Errno::EINVAL),
            None | Some(0) => false,
            Some(file::CLOSE_AT_EXEC) => true,
            Some(_) => return Err(Errno::EINVAL),
        };
        let place = usize::try_from(new).map_err(|_| Errno::EBADF)?;
        let gone = self.table.duplicate(old, place, ends)?;
        // `dup2` does not tell of errors from closing the old one.
        let _ = self.end(gone);
        Ok(new)
    }

    /// `fcntl`.
    fn control(&mut self, caller: Caller, number: u64, command: u64, value: u64) -> Answer {
        let usage = self.table.get(number)?.usage;
        match command {
            file::F_DUPFD | file::F_DUPFD_CLOEXEC => {
                let first = usize::try_from(value).ok();
                let first = first.filter(|first| *first < MAX_DESCRIPTORS);
                let new = self.table.free_number(first.ok_or(Errno::EINVAL)?)?;
                let ends = command == file::F_DUPFD_CLOEXEC;
                self.table.duplicate(number, new, ends)?;
                Ok(count(new))
            }
            file::F_GETFD => self.table.ends_at_exec(number).map(u64::from),
            file::F_SETFD => {
                self.table.set_ends_at_exec(number, value & 1 != 0)?;
                Ok(0)
            }
            file::F_GETFL => {
                let part = |has, flag| if usage.has(has) { flag } else { 0 };
                let access = match (usage.has(Use::READ), usage.has(Use::WRITE)) {
                    (true, true) => file::READ_WRITE,
                    (false, true) => file::WRITE_ONLY,
                    _ => 0,
                };
                let append = part(Use::APPEND, file::APPEND);
                Ok(access | append | part(Use::NEVER_WAIT, file::NEVER_WAIT))
            }
            file::F_SETFL => {
                let appends = value & file::APPEND != 0;
                if appends != usage.has(Use::APPEND) {
                    return Err(Errno::EINVAL);
                }
                self.set_never_wait(number, value & file::NEVER_WAIT != 0)
            }
            file::F_GETLK | file::F_SETLK | file::F_SETLKW => Err(Errno::ENOLCK),
            // The library asks in the second way first. Nobody owns a descriptor here.
            file::F_GETOWN => Ok(0),
            file::F_GETOWN_EX => {
                caller.write(value, [0_u32; 2]);
                Ok(0)
            }
            _ => Err(Errno::EINVAL),
        }
    }

    /// Switches `O_NONBLOCK` on or off.
    pub(crate) fn set_never_wait(&mut self, number: u64, never: bool) -> Answer {
        let description = self.table.get_mut(number)?;
        let mut usage = Use::NONE;
        for part in [Use::READ, Use::WRITE, Use::APPEND] {
            if description.usage.has(part) {
                usage = usage.with(part);
            }
        }
        if never {
            usage = usage.with(Use::NEVER_WAIT);
        }
        description.usage = usage;
        Ok(0)
    }

    /// `pipe2`.
    fn make_pipe(&mut self, caller: Caller, to: u64, flags: u64) -> Answer {
        if flags & !(file::CLOSE_AT_EXEC | file::NEVER_WAIT) != 0 {
            return Err(Errno::EINVAL);
        }
        // Both numbers must be free before the pipe is made.
        let first = self.table.free_number(0)?;
        self.table.free_number(first.saturating_add(1))?;
        let service = Name::new(pipes::SERVICE).ok_or(Errno::EIO)?;
        self.note_end(service);
        let made = self.link(service)?.ask(&pipes::Request::Make);
        let made = made.map_err(|failure| match About::Pipe.errno(failure) {
            // The server has the same error for a program with too many streams and for too many
            // pipes of all programs.
            Errno::EMFILE if self.streams_at(service) <= MAX_STREAMS - 2 => Errno::ENFILE,
            errno => errno,
        })?;
        let pipes::Answer::Make {
            reading: read,
            writing: write,
        } = made
        else {
            return Err(Errno::EIO);
        };
        let ends = flags & file::CLOSE_AT_EXEC != 0;
        let more = if flags & file::NEVER_WAIT != 0 {
            Use::NEVER_WAIT
        } else {
            Use::NONE
        };
        let mut open = |number, usage: Use| {
            let object = Object::Stream(Open { service, number });
            let usage = usage.with(more);
            self.table.open(Description { object, usage }, ends)
        };
        let numbers = [open(read, Use::READ)?, open(write, Use::WRITE)?];
        caller.write(to, numbers.map(|number| u32::try_from(number).unwrap_or(0)));
        Ok(0)
    }

    /// Returns how many streams of a server this program has open.
    fn streams_at(&self, service: Name) -> usize {
        let open = self.table.streams().filter(|open| open.service == service);
        let mut numbers: Vec<u64> = open.map(|open| open.number).collect();
        numbers.sort_unstable();
        numbers.dedup();
        numbers.len()
    }

    /// Looks at one descriptor for `poll` and `select`. Returns what is there.
    fn events_of(&mut self, number: u64, events: u64) -> u64 {
        const READS: u64 = event::IN | event::IN_NORMAL;
        const WRITES: u64 = event::OUT | event::OUT_NORMAL;
        let Ok(description) = self.table.get(number) else {
            return event::INVALID;
        };
        let Object::Stream(open) = description.object else {
            return events & (READS | WRITES);
        };
        let usage = description.usage;
        if files::service() == Ok(open.service) {
            return events & (READS | WRITES);
        }
        // The program hears of the end also if it has asked for nothing.
        let reads = usage.has(Use::READ) && (events & READS != 0 || !usage.has(Use::WRITE));
        let writes = usage.has(Use::WRITE) && (events & WRITES != 0 || !usage.has(Use::READ));
        // Printing on the terminal never waits, and the stream for reading knows only its own side.
        let prints = self.terminal == Some(open.service) && writes;
        let mut found = if prints { events & WRITES } else { 0 };
        let open = self.side(open, false);
        let Some(direction) = direction(reads, writes && !prints) else {
            return found;
        };
        if self.prepare_to_wait(open.service).is_err() {
            return event::ERROR;
        }
        let Ok((ready, is_gone)) = self.try_stream(open, |stream| stream.ready(direction)) else {
            return event::ERROR;
        };
        let (can_read, can_write) = both(ready);
        if can_read {
            found |= events & READS;
        }
        if can_write && !is_gone {
            found |= events & WRITES;
        }
        if is_gone {
            found |= if usage.has(Use::READ) {
                event::GONE
            } else {
                event::ERROR
            };
        }
        found
    }

    /// Works out the end of a pause that `poll` or `select` has asked for. `None` means that it
    /// waits without end.
    fn begin_pause(&mut self, pause: Option<u64>, progress: &mut Progress) -> Result<(), Errno> {
        if !progress.has_begun {
            progress.has_begun = true;
            progress.deadline = match pause {
                None => None,
                // No time is needed for that.
                Some(0) => Some(0),
                Some(pause) => Some(self.now()?.saturating_add(pause)),
            };
        }
        Ok(())
    }

    /// Says what comes after `poll` or `select` has looked and found nothing: `None` if the time
    /// is over.
    fn wait_until(&mut self, progress: &Progress) -> Option<Step> {
        match progress.deadline {
            Some(0) => None,
            Some(deadline) if self.now().is_ok_and(|now| now >= deadline) => None,
            deadline => Some(Step::Wait(deadline)),
        }
    }

    /// `poll` and `ppoll`.
    fn poll(
        &mut self,
        caller: Caller,
        [list, length]: [u64; 2],
        pause: Option<u64>,
        progress: &mut Progress,
    ) -> Step {
        const SIZE: u64 = 8;
        if length > count(MAX_DESCRIPTORS) {
            return Step::Done(Err(Errno::EINVAL));
        }
        if let Err(errno) = self.begin_pause(pause, progress) {
            return Step::Done(Err(errno));
        }
        let mut ready = 0;
        for place in 0..length {
            let address = list.saturating_add(place.saturating_mul(SIZE));
            let mut wanted: Wanted = caller.read(address);
            let found = match u64::try_from(wanted.number) {
                Ok(number) => self.events_of(number, wanted.events.into()),
                Err(_) => 0,
            };
            wanted.found = u16::try_from(found).unwrap_or(0);
            caller.write(address, wanted);
            if found != 0 {
                ready += 1;
            }
        }
        if ready > 0 {
            return Step::Done(Ok(ready));
        }
        self.wait_until(progress).unwrap_or(Step::Done(Ok(0)))
    }

    /// `select` and `pselect`. A set has one bit for each descriptor, in words of 64 bits.
    fn select(
        &mut self,
        caller: Caller,
        [length, reads, writes, others]: [u64; 4],
        pause: Option<u64>,
        progress: &mut Progress,
    ) -> Step {
        /// Finds the word and the bit for a descriptor.
        const fn place(set: u64, number: u64) -> (u64, u64) {
            (set.saturating_add(number / 64 * 8), 1 << (number % 64))
        }
        if length > 1_024 {
            return Step::Done(Err(Errno::EINVAL));
        }
        if let Err(errno) = self.begin_pause(pause, progress) {
            return Step::Done(Err(errno));
        }
        let is_in = |set: u64, number: u64| {
            let (address, bit) = place(set, number);
            set != 0 && caller.read::<u64>(address) & bit != 0
        };
        // The sets are changed only at the end, because the next try needs them as they are.
        let mut found = [[0_u64; 16]; 3];
        let mut ready = 0;
        for number in 0..length {
            let wanted = [reads, writes, others].map(|set| is_in(set, number));
            if wanted == [false; 3] {
                continue;
            }
            let [reads, writes, _] = wanted;
            let events = if reads { event::IN } else { 0 } | if writes { event::OUT } else { 0 };
            let events = self.events_of(number, events);
            if events & event::INVALID != 0 {
                return Step::Done(Err(Errno::EBADF));
            }
            let can = [
                reads && events & (event::IN | event::GONE | event::ERROR) != 0,
                writes && events & (event::OUT | event::ERROR) != 0,
                false,
            ];
            for (set, can) in found.iter_mut().zip(can) {
                let word = usize::try_from(number / 64).ok();
                if let Some(word) = word.and_then(|word| set.get_mut(word))
                    && can
                {
                    *word |= 1 << (number % 64);
                    ready += 1;
                }
            }
        }
        if ready == 0
            && let Some(step) = self.wait_until(progress)
        {
            return step;
        }
        let words = usize::try_from(length.div_ceil(64)).unwrap_or(0);
        for (set, found) in [reads, writes, others].into_iter().zip(found) {
            for (place, word) in (0_u64..).zip(found.iter().take(words)) {
                if set != 0 {
                    caller.write(set.saturating_add(place.saturating_mul(8)), *word);
                }
            }
        }
        Step::Done(Ok(ready))
    }

    /// Carries out the requests of this part. `None` if the number belongs to another one.
    pub(crate) fn attempt_io(
        &mut self,
        caller: Caller,
        number: u64,
        [a, b, c, d, e, f]: [u64; 6],
        progress: &mut Progress,
    ) -> Option<Step> {
        let one = || {
            // A size above that of any memory is a mistake of the program.
            i64::try_from(c).map_err(|_| Errno::EINVAL)?;
            let part = Part { start: b, size: c };
            Ok(if c == 0 {
                Vec::new()
            } else {
                alloc::vec![part]
            })
        };
        let at = |place: u64| {
            let is_right = i64::try_from(place).is_ok();
            is_right.then_some(At::Byte(place)).ok_or(Errno::EINVAL)
        };
        let (parts, at) = match number {
            request::READ | request::WRITE => (one(), Ok(At::Position)),
            request::PREAD64 | request::PWRITE64 => (one(), at(d)),
            request::READV | request::WRITEV => (parts(caller, b, c), Ok(At::Position)),
            request::PREADV | request::PWRITEV => (parts(caller, b, c), at(d)),
            // `pwrite` in the library uses the second one for a file with `O_APPEND`. At a place, the
            // server never writes at the end anyway.
            request::PREADV2 | request::PWRITEV2 if f & !file::NO_APPEND != 0 => {
                (Err(Errno::ENOTSUP), Ok(At::Position))
            }
            request::PREADV2 | request::PWRITEV2 if d == u64::MAX => {
                (parts(caller, b, c), Ok(At::Position))
            }
            request::PREADV2 | request::PWRITEV2 => (parts(caller, b, c), at(d)),
            _ => return self.attempt_other_io(caller, number, [a, b, c, d, e, f], progress),
        };
        let reads = matches!(
            number,
            request::READ | request::PREAD64 | request::READV | request::PREADV | request::PREADV2
        );
        Some(match (parts, at) {
            (Ok(parts), Ok(at)) if reads => self.read(caller, a, &parts, at, progress),
            (Ok(parts), Ok(at)) => self.write(caller, a, &parts, at, progress),
            (Err(errno), _) | (_, Err(errno)) => Step::Done(Err(errno)),
        })
    }

    /// Carries out the requests for descriptors that neither read nor write.
    fn attempt_other_io(
        &mut self,
        caller: Caller,
        number: u64,
        [a, b, c, d, e, f]: [u64; 6],
        progress: &mut Progress,
    ) -> Option<Step> {
        Some(Step::Done(match number {
            request::CLOSE => self.table.close(a).and_then(|gone| self.end(gone)),
            request::DUP => match self.table.free_number(0) {
                Ok(new) => self.table.duplicate(a, new, false).map(|_| count(new)),
                Err(errno) => self.table.get(a).and(Err(errno)),
            },
            request::DUP2 => self.duplicate(a, b, None),
            request::DUP3 => self.duplicate(a, b, Some(c)),
            request::FCNTL => self.control(caller, a, b & 0xffff_ffff, c),
            request::PIPE => self.make_pipe(caller, a, 0),
            request::PIPE2 => self.make_pipe(caller, a, b),
            request::POLL => {
                // The library passes −1 for a pause without end, in 32 bits.
                let pause = u64::try_from((c & 0xffff_ffff).cast_signed() << 32 >> 32).ok();
                let pause = pause.map(|pause| pause.saturating_mul(1_000_000));
                return Some(self.poll(caller, [a, b], pause, progress));
            }
            request::PPOLL => {
                self.change_blocked(caller, d, progress);
                match pause(caller, c, 1) {
                    Ok(pause) => return Some(self.poll(caller, [a, b], pause, progress)),
                    Err(errno) => Err(errno),
                }
            }
            request::PSELECT6 => {
                return Some(self.pselect(caller, [a, b, c, d, e, f], progress));
            }
            request::SELECT => match pause(caller, e, 1_000) {
                Ok(pause) => return Some(self.select(caller, [a, b, c, d], pause, progress)),
                Err(errno) => Err(errno),
            },
            request::FSYNC | request::FDATASYNC | request::SYNCFS => match self.table.get(a) {
                Ok(Description {
                    object: Object::Folder(_),
                    ..
                }) => Ok(0),
                Ok(Description {
                    object: Object::Stream(open),
                    ..
                }) if files::service() == Ok(open.service) => Ok(0),
                Ok(_) => Err(Errno::EINVAL),
                Err(errno) => Err(errno),
            },
            request::FADVISE64 => match self.table.get(a) {
                Ok(Description {
                    object: Object::Stream(open),
                    ..
                }) if files::service() != Ok(open.service) => Err(Errno::ESPIPE),
                Ok(_) if d > 5 => Err(Errno::EINVAL),
                Ok(_) => Ok(0),
                Err(errno) => Err(errno),
            },
            request::FALLOCATE => self.table.get(a).and(Err(Errno::ENOTSUP)),
            request::FLOCK => self.table.get(a).and(Err(Errno::ENOLCK)),
            request::SYNC => Ok(0),
            _ => return None,
        }))
    }

    /// Carries out `pselect6`, whose last argument leads to two more words.
    pub(crate) fn pselect(
        &mut self,
        caller: Caller,
        [a, b, c, d, e, f]: [u64; 6],
        progress: &mut Progress,
    ) -> Step {
        if let Some([mask, _]) = caller.read_some::<[u64; 2]>(f) {
            self.change_blocked(caller, mask, progress);
        }
        match pause(caller, e, 1) {
            Ok(pause) => self.select(caller, [a, b, c, d], pause, progress),
            Err(errno) => Step::Done(Err(errno)),
        }
    }
}

/// Reads a pause. `unit` is how many nanoseconds the second number counts.
fn pause(caller: Caller, address: u64, unit: i64) -> Result<Option<u64>, Errno> {
    let Some(mut time) = caller.read_some::<Timespec>(address) else {
        return Ok(None);
    };
    time.nanoseconds = time.nanoseconds.saturating_mul(unit);
    time.whole().map(Some)
}
