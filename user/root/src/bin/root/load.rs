//! Starts `init`, the only program that the root program reads from the archive itself.

use archive::Archive;
use kcore::elf::{Program, Segment};
use protocol::memory::Place as Target;
use protocol::memory::{
    ARCHIVE_START, Access, Address, DeviceRange, Limit, MAX_PAGES, Pages, Range, Request,
};
use protocol::programs::{FillRange, INIT_NAME, MAX_FILL_PAGES, SourceAddress, StartAddress};
use protocol::{Error, Message, ProgramNumber};
use root::machine::Place;
use root::memory::{Fill, Others};
use root::program_machine::Capability;
use root::programs::{Answers, Outside};

use crate::service::Service;
use root::slots;
use runtime::root::MAX_ENTRIES;

use crate::window;

/// The size of a Page.
const PAGE: u64 = 4096;

/// Where the header of a file holds the number of entries in its segment table, in 2 bytes.
const ENTRIES_AT: usize = 56;

/// Nobody waits for an answer, shares memory or uses a device.
struct Nobody;

impl Answers for Nobody {
    fn answer(&mut self, _: ProgramNumber, _: Message, _: Option<Capability>) {}

    fn resume(&mut self, _: ProgramNumber) {}
}

impl Others for Nobody {
    fn find(&self, _: Place, _: u64) -> Option<Place> {
        None
    }

    fn may_use(&self, _: Place, _: DeviceRange) -> bool {
        false
    }
}

/// Reads `init` from the archive and starts it with this limit.
///
/// # Errors
/// What is wrong, as a text.
pub fn start_init(
    service: &mut Service,
    limit: Limit,
    bytes: &'static [u8],
) -> Result<(), &'static str> {
    let archive = Archive::new(bytes).map_err(|_| "there is no archive, or it is damaged")?;
    let file = archive.file(INIT_NAME).ok_or("the archive has no init")?;
    let entries = file.get(ENTRIES_AT..).and_then(|rest| rest.first_chunk());
    // The time for the next check grows with the square of this number. A file without it is
    // too short, which that check reports.
    if entries.is_some_and(|entries| u16::from_le_bytes(*entries) > MAX_ENTRIES) {
        return Err("init has more than 64 entries in its segment table");
    }
    let program = Program::new(file).map_err(|_| "init is not a program that can be loaded")?;
    let start = StartAddress::new(program.entry()).ok_or("init starts at a wrong address")?;
    let size = number(bytes.len());

    let mut nobody = Nobody;
    let mut outside = Outside {
        memory: &mut service.memory,
        machine: &mut service.machine,
        answers: &mut nobody,
    };
    let place = service.programs.create_init(&mut outside, limit, size);
    let place = place.map_err(|_| "there is not enough RAM for init")?;
    let mut index = 0_usize;
    while let Some(segment) = program.segment(index) {
        let loaded = load(service, place, bytes, &segment);
        loaded.map_err(|_| "init does not fit into its memory")?;
        index = index.saturating_add(1);
    }
    let mut outside = Outside {
        memory: &mut service.memory,
        machine: &mut service.machine,
        answers: &mut nobody,
    };
    let begun = service.programs.begin_init(&mut outside, start, size);
    begun.map_err(|_| "init cannot begin")
}

/// Turns a size into 64 bits.
fn number(size: usize) -> u64 {
    u64::try_from(size).unwrap_or(u64::MAX)
}

/// Returns the range of `count` Pages at an address.
///
/// # Errors
/// [`Error::NotAllowed`] if a program cannot have it.
fn range(address: u64, count: u64) -> Result<Range, Error> {
    let address = Address::new(address).ok_or(Error::NotAllowed)?;
    let pages = Pages::new(count).ok_or(Error::NotAllowed)?;
    Range::new(address, pages).ok_or(Error::NotAllowed)
}

/// Copies a segment from the archive, which `init` has in its memory already.
///
/// # Errors
/// Whatever the memory server says, or [`Error::NotAllowed`] if a program cannot have such
/// addresses.
fn load(
    service: &mut Service,
    place: Place,
    archive: &[u8],
    segment: &Segment<'_>,
) -> Result<(), Error> {
    let access = match (segment.writable, segment.executable) {
        (_, true) => Access::ReadExecute,
        (true, false) => Access::ReadWrite,
        (false, false) => Access::Read,
    };
    let (memory, machine) = (&mut service.memory, &mut service.machine);
    // The segment is a part of the archive.
    let start = segment.bytes.as_ptr().addr();
    let offset = number(start.saturating_sub(archive.as_ptr().addr()));
    let size = number(segment.bytes.len());
    let copied = size.div_ceil(PAGE);

    let mut done = 0;
    while done < copied {
        let count = copied.saturating_sub(done).min(MAX_FILL_PAGES);
        let behind = done.saturating_mul(PAGE);
        let target = range(segment.address.saturating_add(behind), count)?;
        let source = ARCHIVE_START.saturating_add(offset).saturating_add(behind);
        let fill = Fill {
            target: FillRange::new(target).ok_or(Error::NotAllowed)?,
            // This also refuses a segment that does not start with a Page of the archive.
            source: SourceAddress::new(source).ok_or(Error::NotAllowed)?,
            access,
        };
        memory.fill(machine, place, place, fill)?;
        done = done.saturating_add(count);
    }
    // The last Page also has what follows in the file. For the program, that must be 0.
    let rest = size % PAGE;
    if rest != 0 {
        let last = segment.address.saturating_add(size.saturating_sub(rest));
        let page = memory.page(place, last).ok_or(Error::NotFound)?;
        window::clear_rest(slots::made(page), usize::try_from(rest).unwrap_or(0));
    }
    let all = segment.size.div_ceil(PAGE);
    while done < all {
        let count = all.saturating_sub(done).min(MAX_PAGES);
        let address = segment.address.saturating_add(done.saturating_mul(PAGE));
        let new = range(address, count)?;
        let request = Request::Map {
            place: Target::At(new),
            access,
        };
        memory.request(machine, place, request, &Nobody)?;
        done = done.saturating_add(count);
    }
    Ok(())
}
