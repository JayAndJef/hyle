//! Which slot of the root program holds what.
//!
//! | Slots | Hold |
//! |---|---|
//! | 1 to 355 | What the kernel puts there |
//! | 400 to 538 | The three large tables, and what the loop uses |
//! | 1,024 to 31,743 | 240 for each place for a program |
//! | After those | The Pages and PageTables of the notes |
//!
//! `docs/design/root.md` describes the three tables.

use abi::SlotName;
use root::machine::{Borrowed, Chunk, Frame, Place};
use root::program_machine::Connection;

/// The table with the Untyped of each chunk.
pub const CHUNKS: SlotName = SlotName::own(400);
/// The table with the Untyped of each block.
pub const BLOCKS: SlotName = SlotName::own(401);
/// The table with what has been made from each block, if it has no slot of its own.
pub const OBJECTS: SlotName = SlotName::own(402);
/// The Endpoint of the root program.
pub const ENDPOINT: SlotName = SlotName::own(403);
/// Where the capability that comes with a message arrives.
pub const ARRIVED: SlotName = SlotName::own(404);
/// For a capability that is needed only during one action.
pub const TEMPORARY: SlotName = SlotName::own(405);
/// The first of [`REPLIES`] Replies.
pub const FIRST_REPLY: u32 = 410;

/// One Reply for each program, and one that is always free.
pub const REPLIES: usize = 129;

/// Where the slots for the places start.
const PLACES: u32 = 1024;
/// How many slots each place has.
const PER_PLACE: u32 = 240;
/// The first slot after those for all places.
pub const FIRST_FREE: u32 = PLACES + PER_PLACE * 128;

/// How many slots the root program needs. The kernel gives it that many from 128 MiB of RAM
/// on.
pub const NEEDED: u64 = 32_767;

/// How many borrowed Pages one CapTable of 4 KiB has room for.
const PER_ROOM: u32 = 63;
/// How many such CapTables a borrowed range can have.
const ROOMS: u32 = 5;

/// What the root program holds for each place.
#[derive(Clone, Copy)]
pub enum Part {
    /// The Thread.
    Thread,
    /// The AddressSpace.
    Space,
    /// The CapTable.
    Table,
    /// The Endpoint of the program, with all rights.
    Endpoint,
    /// The same, with only the Read right.
    Receive,
    /// The Endpoint of the root program, with the number of the program.
    Root,
    /// The Notification that hears of the programs that have ended.
    Notification,
}

/// Where the objects of a place start.
const FIRST_OBJECT: u32 = 8;
/// Where its connections start.
const FIRST_CONNECTION: u32 = FIRST_OBJECT + 32;
/// Where its rooms for borrowed Pages start.
const FIRST_ROOM: u32 = FIRST_CONNECTION + 32;

/// Turns a small number into an index. A number that is too large leads to a slot that does
/// not exist, which the kernel refuses.
fn index(number: usize) -> u32 {
    u32::try_from(number).unwrap_or(u32::MAX)
}

/// Returns the index of a slot of a place.
fn of_place(place: Place, offset: u32) -> u32 {
    index(place.index())
        .saturating_mul(PER_PLACE)
        .saturating_add(PLACES)
        .saturating_add(offset)
}

/// Returns the slot with a part of a program.
pub fn part(place: Place, part: Part) -> SlotName {
    let offset = match part {
        Part::Thread => 0,
        Part::Space => 1,
        Part::Table => 2,
        Part::Endpoint => 3,
        Part::Receive => 4,
        Part::Root => 5,
        Part::Notification => 6,
    };
    SlotName::own(of_place(place, offset))
}

/// Returns the slot with one of the objects from `make`.
pub fn object(place: Place, number: usize) -> SlotName {
    SlotName::own(of_place(place, FIRST_OBJECT.saturating_add(index(number))))
}

/// Returns the slot with a connection.
pub fn connection(connection: Connection) -> SlotName {
    let offset = FIRST_CONNECTION.saturating_add(index(connection.index));
    SlotName::own(of_place(connection.client, offset))
}

/// Returns the index of the slot with a room for borrowed Pages.
fn room_index(place: Place, range: u8, number: u32) -> u32 {
    let rooms = u32::from(range)
        .saturating_mul(ROOMS)
        .saturating_add(number);
    of_place(place, FIRST_ROOM.saturating_add(rooms))
}

/// Returns the slot with a room for borrowed Pages.
pub fn room(place: Place, range: u8, number: u8) -> SlotName {
    SlotName::own(room_index(place, range, u32::from(number)))
}

/// Returns the slot for the capability of a borrowed Page. It lies in a room.
pub fn borrowed(page: Borrowed) -> SlotName {
    let number = u32::from(page.page);
    let table = room_index(page.place, page.range, number / PER_ROOM);
    SlotName::new(table, (number % PER_ROOM).saturating_add(1))
}

/// Returns a slot of one of the three large tables.
fn in_table(table: SlotName, number: u32) -> SlotName {
    let table = u32::try_from(table.index()).unwrap_or(u32::MAX);
    SlotName::new(table, number.saturating_add(1))
}

/// Returns the slot with the Untyped of a chunk.
pub fn chunk(chunk: Chunk) -> SlotName {
    in_table(CHUNKS, chunk.0)
}

/// Returns the slot with the Untyped of a block.
pub fn block(block: Frame) -> SlotName {
    in_table(BLOCKS, block.0)
}

/// Returns the slot with the Page or PageTable that has been made from a block.
pub fn made(block: Frame) -> SlotName {
    in_table(OBJECTS, block.0)
}
