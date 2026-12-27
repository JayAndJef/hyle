//! Memory for the program: `mmap` and its relatives.

use protocol::Failure;
use protocol::files::Thing;
use protocol::memory::{
    Access, Address, MAX_PAGES, PAGE_SIZE, Pages, Place, Range as Pieces, Request,
};
use protocol::start_page::Use;
use runtime::files::Files;
use runtime::root::RootCalls;
use runtime::streams::Stream;

use crate::caller::Caller;
use crate::errno::{About, Answer, Errno};
use crate::files;
use crate::layer::{Layer, Machine};
use crate::memory::{END, Kind, Range, START, whole_pages};
use crate::numbers::{memory, request};
use crate::table::{Object, Open};

/// The most bytes of one request.
const PIECE: u64 = MAX_PAGES * PAGE_SIZE;

/// Returns what the pages are for.
fn kind(protection: u64) -> Result<Kind, Errno> {
    let has = |flag| protection & flag != 0;
    if protection & !(memory::READ | memory::WRITE | memory::EXECUTE) != 0 {
        return Err(Errno::EINVAL);
    }
    match (has(memory::READ), has(memory::WRITE), has(memory::EXECUTE)) {
        (_, true, true) => Err(Errno::ENOTSUP),
        (_, true, false) => Ok(Kind::Write),
        (_, false, true) => Ok(Kind::Execute),
        (true, false, false) => Ok(Kind::Read),
        (false, false, false) => Ok(Kind::Kept),
    }
}

/// Returns the range from an address on. It must begin at a Page.
fn range(start: u64, size: u64) -> Result<(u64, u64), Errno> {
    if !start.is_multiple_of(PAGE_SIZE) {
        return Err(Errno::EINVAL);
    }
    let size = whole_pages(size).ok_or(Errno::EINVAL)?;
    let end = start.checked_add(size).ok_or(Errno::EINVAL)?;
    Ok((start, end))
}

impl<C: RootCalls, M: Machine> Layer<C, M> {
    /// Carries out something for each piece of a range that fits into one request.
    fn for_pieces(
        &self,
        start: u64,
        end: u64,
        request: impl Fn(Pieces) -> Request,
    ) -> Result<(), (u64, Errno)> {
        let mut place = start;
        while place < end {
            let size = end.saturating_sub(place).min(PIECE);
            let pages = Pages::new(size / PAGE_SIZE);
            let piece = Address::new(place)
                .zip(pages)
                .and_then(|(address, pages)| Pieces::new(address, pages));
            let piece = piece.ok_or((place, Errno::EINVAL))?;
            let done = self.root.connection().ask(&request(piece));
            done.map_err(|failure| (place, About::Memory.errno(failure)))?;
            place = place.saturating_add(size);
        }
        Ok(())
    }

    /// Gets new memory at these addresses, which are free.
    fn get_pages(&self, start: u64, end: u64, kind: Kind) -> Result<(), Errno> {
        let access = match kind {
            Kind::Kept => return Ok(()),
            Kind::Read => Access::Read,
            Kind::Write | Kind::Filled => Access::ReadWrite,
            Kind::Execute => Access::ReadExecute,
        };
        let map = |range| Request::Map {
            place: Place::At(range),
            access,
        };
        self.for_pieces(start, end, map)
            .map_err(|(reached, errno)| {
                // It was not there a moment ago, so giving it back changes nothing for others.
                let _ = self.for_pieces(start, reached, |range| Request::Unmap { range });
                errno
            })
    }

    /// Gives everything back that lies between these addresses.
    fn free_pages(&mut self, start: u64, end: u64) -> Result<(), Errno> {
        for part in self.ranges.inside(start, end) {
            if part.kind != Kind::Kept {
                self.for_pieces(part.start, part.end, |range| Request::Unmap { range })
                    .map_err(|(_, errno)| errno)?;
            }
            self.ranges.remove(part.start, part.end);
        }
        Ok(())
    }

    /// Finds the file for `mmap`.
    fn mapped_file(&self, number: u64) -> Result<Open, Errno> {
        let description = self.table.get(number)?;
        if !description.usage.has(Use::READ) {
            return Err(Errno::EACCES);
        }
        match description.object {
            Object::Stream(open) if open.service == files::service()? => Ok(open),
            _ => Err(Errno::ENODEV),
        }
    }

    /// Reads a part of a file into new memory. What lies behind its end stays 0.
    fn read_into(&self, caller: Caller, open: Open, place: u64, to: [u64; 2]) -> Result<(), Errno> {
        let error = |failure: Failure| About::Stream.errno(failure);
        let link = self.link(open.service)?;
        let stream = Stream::new(link, open.number()?);
        let files = Files::new(link);
        if files.look_at_stream(stream).map_err(error)?.thing != Thing::File {
            return Err(Errno::ENODEV);
        }
        let [start, size] = to;
        let mut done = 0;
        while done < size {
            let left = size.saturating_sub(done);
            let bytes = caller.bytes(start.saturating_add(done), left);
            let count = files.read_at(stream, place.saturating_add(done), bytes);
            match count.map_err(error)? {
                0 => break,
                count => done = done.saturating_add(u64::try_from(count).unwrap_or(left)),
            }
        }
        Ok(())
    }

    /// `mmap`.
    fn map(
        &mut self,
        caller: Caller,
        [start, size, protection, flags, file, place]: [u64; 6],
    ) -> Answer {
        let has = |flag| flags & flag != 0;
        if size == 0 || !place.is_multiple_of(PAGE_SIZE) {
            return Err(Errno::EINVAL);
        }
        let whole = whole_pages(size).ok_or(Errno::ENOMEM)?;
        let kind = kind(protection)?;
        let is_shared = match flags & memory::KIND {
            memory::PRIVATE => false,
            // The third is `MAP_SHARED_VALIDATE`.
            memory::SHARED | 3 => true,
            _ => return Err(Errno::EINVAL),
        };
        let open = if has(memory::ANONYMOUS) {
            None
        } else {
            Some(self.mapped_file(file)?)
        };
        // Sharing would need one server that knows the Pages of both programs.
        if is_shared && (open.is_none() || kind == Kind::Write) {
            return Err(Errno::ENOTSUP);
        }
        // Code can only come into a program when it starts.
        if kind == Kind::Execute {
            return Err(Errno::ENOTSUP);
        }
        let start = if has(memory::FIXED) || has(memory::FIXED_NO_REPLACE) {
            let (start, end) = range(start, size)?;
            // Outside of this part, there can be things of which the layer does not know.
            if start < START || end > END {
                return Err(Errno::ENOMEM);
            }
            if has(memory::FIXED_NO_REPLACE) && !self.ranges.inside(start, end).is_empty() {
                return Err(Errno::EEXIST);
            }
            self.free_pages(start, end)?;
            start
        } else {
            self.ranges.find(whole).ok_or(Errno::ENOMEM)?
        };
        let end = start.saturating_add(whole);
        // To fill it, the layer must be able to write, and nobody can take that away later.
        let kind = if open.is_some() && kind == Kind::Read {
            Kind::Filled
        } else {
            kind
        };
        self.get_pages(start, end, kind)?;
        self.ranges.set(Range { start, end, kind });
        if let Some(open) = open.filter(|_| kind != Kind::Kept)
            && let Err(errno) = self.read_into(caller, open, place, [start, whole])
        {
            self.free_pages(start, end)?;
            return Err(errno);
        }
        Ok(start)
    }

    /// `munmap`.
    fn unmap(&mut self, start: u64, size: u64) -> Answer {
        let (start, end) = range(start, size)?;
        self.free_pages(start, end)?;
        Ok(0)
    }

    /// `mprotect`.
    fn protect(&mut self, start: u64, size: u64, protection: u64) -> Answer {
        if size == 0 {
            return Ok(0);
        }
        let (start, end) = range(start, size)?;
        let new = kind(protection)?;
        if !self.ranges.is_full(start, end) {
            return Err(Errno::ENOMEM);
        }
        let parts = self.ranges.inside(start, end);
        let is_possible = |part: &Range| match part.kind {
            Kind::Kept => true,
            Kind::Filled => matches!(new, Kind::Read | Kind::Write),
            kind => kind == new,
        };
        if !parts.iter().all(is_possible) || new == Kind::Execute {
            return Err(Errno::ENOTSUP);
        }
        for Range { start, end, kind } in parts {
            if kind == Kind::Kept && new != Kind::Kept {
                self.get_pages(start, end, new)?;
                self.ranges.set(Range {
                    start,
                    end,
                    kind: new,
                });
            }
        }
        Ok(0)
    }

    /// Makes sure that all addresses of a range are in use, for requests that have nothing to do.
    fn check_range(&self, start: u64, size: u64) -> Answer {
        if size == 0 {
            return Ok(0);
        }
        let (start, end) = range(start, size)?;
        // The rest of the program lies outside of this part, and the layer does not know what
        // is there.
        let is_known = start >= START && end <= END;
        if is_known && !self.ranges.is_full(start, end) {
            return Err(Errno::ENOMEM);
        }
        Ok(0)
    }

    /// Carries out the requests of this part. `None` if the number belongs to another one.
    pub(crate) fn attempt_memory(
        &mut self,
        caller: Caller,
        number: u64,
        arguments: [u64; 6],
    ) -> Option<Answer> {
        let [a, b, c, ..] = arguments;
        // `mlock` can begin anywhere in a Page.
        let page = a & !(PAGE_SIZE - 1);
        let more = b.saturating_add(a.saturating_sub(page));
        Some(match number {
            request::MMAP => self.map(caller, arguments),
            request::MUNMAP => self.unmap(a, b),
            request::MPROTECT => self.protect(a, b, c),
            request::MADVISE if c == memory::DONT_NEED => Err(Errno::EINVAL),
            request::MADVISE => self.check_range(a, b),
            request::MSYNC if c & !7 != 0 || c & 5 == 5 => Err(Errno::EINVAL),
            request::MSYNC => self.check_range(a, b),
            request::MLOCK | request::MLOCK2 | request::MUNLOCK => self.check_range(page, more),
            request::MLOCKALL if a == 0 || a > 7 => Err(Errno::EINVAL),
            request::MLOCKALL | request::MUNLOCKALL => Ok(0),
            _ => return None,
        })
    }
}
