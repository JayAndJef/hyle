//! Which slot of the root program holds what.
//!
//! Its own CapTable comes from the kernel, and has about one slot for each Page of RAM:
//!
//! | Slots | Hold |
//! |---|---|
//! | 1 to 357 | What the kernel puts there, also the Untypeds of device memory |
//! | 400 to 412 | The tables below, and what the root program needs for itself |
//! | From 416 on | The kept table of each place for a program |
//! | After those | The rooms for borrowed Pages, one for each block of 8 KiB. A chunk of 16 KiB with the capabilities for a device has the slot of its first block |
//!
//! A slot can also lie in a table whose capability is in one of these slots. `docs/design/root.md`
//! describes all tables.
//!
//! Only the program itself uses this module. It is here because it needs no system call, so its
//! numbers can be tested on any system.

use crate::machine::{Borrowed, Chunk, DeviceCopy, DeviceNode, DevicePage, Frame, Place};
use crate::program_machine::Connection;
use abi::{BootInfo, SlotName};
use protocol::memory::{MAX_PIECES, PIECE_PAGES};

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
/// For a second one.
pub const SECOND: SlotName = SlotName::own(406);
/// The table with all Replies.
pub const REPLIES: SlotName = SlotName::own(407);
/// The table with the Pages and PageTables of the notes.
pub const NOTES: SlotName = SlotName::own(408);
/// The Thread of the cleaner.
pub const CLEANER: SlotName = SlotName::own(409);
/// The Endpoint of the root program with the badge of the cleaner, and only the Write right.
pub const CLEANER_CALL: SlotName = SlotName::own(410);
/// The same for its faults.
pub const CLEANER_FAULT: SlotName = SlotName::own(411);
/// The table with the Pages of device memory, and the halves of its Untypeds.
pub const DEVICES: SlotName = SlotName::own(412);

/// How many slots [`DEVICES`] needs. A CapTable of 1 MiB has exactly so many.
pub const DEVICE_SLOTS: usize = 16_383;
/// How many Pages a piece of device memory has.
const PIECE: u32 = PIECE_PAGES as u32;
/// How many slots of [`DEVICES`] are for Pages. Those for halves follow.
const DEVICE_PAGES: u32 = MAX_PIECES as u32 * PIECE;

/// Where the slots for the kept tables start.
const PLACES: u32 = 416;

/// The last slot that one kept table or one room has.
const LAST: u32 = 127;
/// How many borrowed Pages one room has slots for.
const PER_ROOM: u32 = LAST;

/// What the root program holds for each place, in the kept table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    /// The ports that `init` has given to it.
    Ports,
}

/// Where the objects of a place start in its kept table.
const FIRST_OBJECT: u32 = 9;
/// Where its connections start.
const FIRST_CONNECTION: u32 = FIRST_OBJECT + 32;
/// Where the interrupts start that `init` has given to it.
const FIRST_INTERRUPT: u32 = FIRST_CONNECTION + 32;
/// Where its other ranges of ports start. The last one is in slot 79 of 127.
const FIRST_MORE_PORTS: u32 = FIRST_INTERRUPT + 4;

/// Turns a small number into an index. A number that is too large leads to a slot that does
/// not exist, which the kernel refuses.
fn index(number: usize) -> u32 {
    u32::try_from(number).unwrap_or(u32::MAX)
}

/// Returns the index of a slot in the own CapTable.
fn own_index(slot: SlotName) -> u32 {
    u32::try_from(slot.index()).unwrap_or(u32::MAX)
}

/// Returns the slot with the kept table of a place.
#[must_use]
pub fn kept_table(place: Place) -> SlotName {
    SlotName::own(PLACES.saturating_add(index(place.index())))
}

/// Returns a slot in the kept table of a place.
fn of_place(place: Place, slot: u32) -> SlotName {
    SlotName::new(own_index(kept_table(place)), slot)
}

/// Returns the slot with a part of a program.
#[must_use]
pub fn part(place: Place, part: Part) -> SlotName {
    let slot = match part {
        Part::Thread => 1,
        Part::Space => 2,
        Part::Table => 3,
        Part::Endpoint => 4,
        Part::Receive => 5,
        Part::Root => 6,
        Part::Notification => 7,
        Part::Ports => 8,
    };
    of_place(place, slot)
}

/// Returns the slot with one of the objects from `make`.
#[must_use]
pub fn object(place: Place, number: usize) -> SlotName {
    of_place(place, FIRST_OBJECT.saturating_add(index(number)))
}

/// Returns the slot with a connection.
#[must_use]
pub fn connection(connection: Connection) -> SlotName {
    let slot = FIRST_CONNECTION.saturating_add(index(connection.index));
    of_place(connection.client, slot)
}

/// Returns the slot with one of the interrupts from `give_interrupt`.
#[must_use]
pub fn interrupt(place: Place, number: usize) -> SlotName {
    of_place(place, FIRST_INTERRUPT.saturating_add(index(number)))
}

/// Returns the slot with one of the ranges of ports from `give_more_ports`.
#[must_use]
pub fn more_ports(place: Place, number: usize) -> SlotName {
    of_place(place, FIRST_MORE_PORTS.saturating_add(index(number)))
}

/// How many chunks can be used, if there are so many places and the own CapTable has this
/// last slot: each chunk needs slots for two rooms.
#[must_use]
pub fn most_chunks(places: usize, last: u64) -> usize {
    let last = usize::try_from(last).unwrap_or(usize::MAX);
    let first_room = Rooms::new(places).first;
    let first_room = usize::try_from(first_room).unwrap_or(usize::MAX);
    last.saturating_add(1).saturating_sub(first_room) / 2
}

/// Where the rooms for borrowed Pages are, which depends on the number of places.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rooms {
    /// The first slot after those of all places.
    first: u32,
}

impl Rooms {
    /// Puts them behind so many places.
    #[must_use]
    pub fn new(places: usize) -> Self {
        Self {
            first: PLACES.saturating_add(index(places)),
        }
    }

    /// Returns the slot with the room that is made from this block of 8 KiB. Its number is
    /// that of its first frame, so it is even.
    #[must_use]
    pub fn slot(self, block: Frame) -> SlotName {
        SlotName::own(self.first.saturating_add(block.0 / 2))
    }

    /// Returns the slot for the capability of a borrowed Page. It lies in a room.
    #[must_use]
    pub fn borrowed(self, page: Borrowed) -> SlotName {
        let number = u32::from(page.page) % PER_ROOM;
        in_table(self.slot(page.room), number)
    }

    /// Returns the slot with the table that is made from a whole chunk for the second
    /// capabilities of Pages for a device. No room is made from any part of this chunk then.
    #[must_use]
    pub fn copy_table(self, chunk: Chunk) -> SlotName {
        self.slot(chunk.first_frame())
    }

    /// Returns the slot for one of these capabilities. It lies in such a table.
    #[must_use]
    pub fn device_copy(self, copy: DeviceCopy) -> SlotName {
        in_table(self.copy_table(copy.table), copy.index.into())
    }
}

/// Returns the slot with this number, counted from 0, in a table of the own CapTable.
#[must_use]
pub fn in_table(table: SlotName, number: u32) -> SlotName {
    SlotName::new(own_index(table), number.saturating_add(1))
}

/// Returns the slot with the Untyped of a chunk.
#[must_use]
pub fn chunk(chunk: Chunk) -> SlotName {
    in_table(CHUNKS, chunk.0)
}

/// Returns the slot with the Untyped of a block.
#[must_use]
pub fn block(block: Frame) -> SlotName {
    in_table(BLOCKS, block.0)
}

/// Returns the slot with the Page or PageTable that has been made from a block.
#[must_use]
pub fn made(block: Frame) -> SlotName {
    in_table(OBJECTS, block.0)
}

/// Returns the slot with a Page of device memory.
#[must_use]
pub fn device_page(page: DevicePage) -> SlotName {
    in_table(
        DEVICES,
        u32::from(page.piece) * PIECE + u32::from(page.index),
    )
}

/// Returns the slot with an Untyped of device memory. The kernel has put those from the boot
/// information behind the ones of RAM, of which there are `untypeds`.
#[must_use]
pub fn device_node(node: DeviceNode, untypeds: u32) -> SlotName {
    match node {
        DeviceNode::Boot(index) => {
            let first = BootInfo::FIRST_UNTYPED.saturating_add(untypeds);
            SlotName::own(first.saturating_add(u32::from(index)))
        }
        DeviceNode::Half(number) => in_table(DEVICES, DEVICE_PAGES + u32::from(number)),
    }
}

/// Returns the slot with a Reply.
#[must_use]
pub fn reply(number: usize) -> SlotName {
    in_table(REPLIES, index(number))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::vec::Vec;

    use super::*;
    use crate::machine::places_for;

    const PARTS: [Part; 8] = [
        Part::Thread,
        Part::Space,
        Part::Table,
        Part::Endpoint,
        Part::Receive,
        Part::Root,
        Part::Notification,
        Part::Ports,
    ];

    fn place(index: u16) -> Place {
        Place::from_number(index.into()).unwrap()
    }

    #[test]
    fn no_two_things_share_a_slot() {
        const PLACES: u16 = 300;
        const BLOCKS: u32 = 1000;
        let rooms = Rooms::new(usize::from(PLACES));
        let mut all = Vec::from([
            super::CHUNKS,
            super::BLOCKS,
            OBJECTS,
            ENDPOINT,
            ARRIVED,
            TEMPORARY,
            SECOND,
            REPLIES,
            NOTES,
            CLEANER,
            CLEANER_CALL,
            CLEANER_FAULT,
            DEVICES,
        ]);
        for piece in 0..63 {
            all.extend((0..=u8::MAX).map(|index| device_page(DevicePage { piece, index })));
        }
        all.extend((0..=253).map(|half| device_node(DeviceNode::Half(half), 200)));
        for client in (0..PLACES).map(place) {
            all.push(kept_table(client));
            all.extend(PARTS.map(|kind| part(client, kind)));
            all.extend((0..32).map(|number| object(client, number)));
            let to = |index| Connection { client, index };
            all.extend((0..32).map(|index| connection(to(index))));
            all.extend((0..4).map(|number| interrupt(client, number)));
            all.extend((0..3).map(|number| more_ports(client, number)));
        }
        for number in 0..BLOCKS {
            all.push(rooms.slot(Frame(number * 2)));
            all.extend([
                chunk(Chunk(number)),
                block(Frame(number)),
                made(Frame(number)),
            ]);
            all.push(reply(usize::try_from(number).unwrap()));
        }
        let different: BTreeSet<u64> = all.iter().map(|slot| slot.raw()).collect();
        assert_eq!(different.len(), all.len());
        // The kernel puts its own capabilities there.
        assert!(
            all.iter()
                .all(|slot| slot.table() != 0 || slot.index() >= 400)
        );
    }

    #[test]
    fn everything_of_a_place_fits_into_its_kept_table() {
        let client = place(4095);
        let last = interrupt(client, 3);
        assert_eq!(last.index(), 76);
        assert!(last.index() <= u64::from(LAST));
        assert_eq!(last.table(), kept_table(client).index());
    }

    /// The library makes a room for each 127 Pages of a range.
    #[test]
    fn the_pages_of_a_range_fill_its_rooms() {
        let rooms = Rooms::new(10);
        let mut used = BTreeSet::new();
        for page in 0..=255 {
            let room = Frame(40 + u32::from(page / 127) * 2);
            let slot = rooms.borrowed(Borrowed {
                place: place(3),
                room,
                range: 7,
                page,
            });
            assert_eq!(slot.table(), rooms.slot(room).index());
            assert!((1..=u64::from(LAST)).contains(&slot.index()));
            assert!(used.insert(slot.raw()));
        }
    }

    /// The kernel gives one slot for each Page of RAM, rounded down to a power of two. So the
    /// worst case is a computer whose RAM is a little less than one.
    #[test]
    fn the_own_table_has_room_for_all_chunks() {
        for power in 13..24 {
            for pages in [(1_u64 << power) - 1, 1 << power, (1 << power) * 3 / 2] {
                let last = (1_u64 << pages.ilog2()) - 1;
                let places = places_for(pages);
                let chunks = most_chunks(places, last);
                let last_block = Frame(u32::try_from(chunks * 4 - 2).unwrap());
                assert!(Rooms::new(places).slot(last_block).index() <= last);
                // With what the root program takes for itself, no more than this is left.
                let share = u64::try_from(chunks).unwrap() * 4 * 100 / pages;
                assert!(share >= 87, "{share} % of {pages} Pages");
            }
        }
        // Too small a table leaves none.
        assert_eq!(most_chunks(1, 300), 0);
    }

    /// A CapTable of 16 KiB has 255 slots, and 63 ranges need 252 of them.
    #[test]
    fn the_copies_of_a_driver_fit_into_their_table() {
        let rooms = Rooms::new(64);
        let table = Chunk(5);
        let slot = |index| rooms.device_copy(DeviceCopy { table, index });
        assert_eq!(slot(0).index(), 1);
        assert_eq!(slot(251).index(), 252);
        // The table has the slot of the room that its first block would be.
        assert_eq!(rooms.copy_table(table), rooms.slot(Frame(20)));
        assert_ne!(
            slot(3),
            rooms.device_copy(DeviceCopy {
                table: Chunk(6),
                index: 3
            })
        );
    }

    #[test]
    fn device_memory_fits_into_its_table() {
        let last = device_node(DeviceNode::Half(253), 0);
        assert!(last.index() <= u64::try_from(DEVICE_SLOTS).unwrap());
        assert!((DEVICE_SLOTS + 1).is_power_of_two());
        // The last slot that the kernel can use.
        assert_eq!(device_node(DeviceNode::Boot(149), 200).index(), 357);
        assert_eq!(device_node(DeviceNode::Boot(0), 9).index(), 17);
    }
}
