//! The root program: the first program that the kernel starts, and the only one that it
//! knows. It gives memory to all others, starts them and ends them.
//!
//! The library beside it decides, and this program carries it out. `docs/design/root.md`
//! explains both.
#![no_std]
#![no_main]
#![deny(
    clippy::indexing_slicing,
    clippy::as_conversions,
    clippy::missing_docs_in_private_items
)]

mod cleaner;
mod load;
mod real;
mod serial;
mod service;
mod supply;
mod window;

use core::panic::PanicInfo;

use abi::{BootInfo, object};
use protocol::memory::Limit;
use root::frames::ChunkNote;
use root::machine::places_for;
use root::memory::{self, FrameNote, Memory};
use root::programs::{self, Programs};
use runtime::calls::SystemCalls;
use runtime::kernel;
use runtime::server::{Kept, LargeLoop, ReplyState};

use crate::real::Real;
use crate::serial::say;
use crate::service::Service;
use crate::supply::{Supply, all_pages, most_chunks};
use crate::window::Notes;
use root::slots::{self, Rooms};

runtime::program!(main);

/// What the memory server knows about a place without a program. It is too large for the
/// stack.
static NO_MEMORY: memory::Program = memory::Program::EMPTY;

/// The same for the process server.
static NO_PROGRAM: programs::Program = programs::Program::EMPTY;

/// Reports a mistake in the root program. Everything ends with it.
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    say!("ERROR root {info}");
    kernel::debug_exit(false)
}

/// Prepares everything, starts `init`, and then serves requests.
fn main(info: &'static BootInfo) -> ! {
    assert_eq!(info.magic, BootInfo::MAGIC, "the kernel is a different one");
    let archive = window::archive(info);
    // More than `init` can ever get, because the root program needs some of it.
    let Some(limit) = Limit::new(all_pages(info)) else {
        stop("there is no RAM")
    };
    let places = places_for(all_pages(info));
    let Prepared {
        memory,
        programs,
        waiting,
        replies,
    } = prepare(info, places);
    let machine = Real::new(archive, Rooms::new(places));
    let mut service = Service::new(programs, memory, machine, waiting);
    if let Err(reason) = load::start_init(&mut service, limit, archive) {
        stop(reason);
    }

    let server = LargeLoop::new(slots::ENDPOINT, replies, None, Some(slots::ARRIVED));
    let Some(mut server) = server else {
        stop("there are no Replies")
    };
    let error = server.run(&mut service, &mut SystemCalls);
    say!("ERROR root cannot receive any more: {error:?}");
    kernel::debug_exit(false)
}

/// Everything that is ready before `init` starts.
struct Prepared {
    /// The memory server.
    memory: Memory<'static>,
    /// The process server.
    programs: Programs<'static>,
    /// Space for the kept request of each program.
    waiting: &'static mut [Option<Kept>],
    /// One Reply for each program, one for the cleaner, and one that is always free.
    replies: &'static mut [ReplyState],
}

/// Makes the objects of the root program itself, and cuts the rest of the RAM into chunks.
fn prepare(info: &BootInfo, places: usize) -> Prepared {
    // Each chunk also needs slots in the own CapTable, which has a fixed size.
    let most = most_chunks(info).min(slots::most_chunks(places, info.slots));
    let sizes = memory::Sizes::new(most).zip(programs::Sizes::new(places));
    let Some((sizes, lists)) = sizes else {
        stop("the computer has too much RAM")
    };
    let reply_count = places.saturating_add(2);
    let pages = [
        // The one that `Notes::new` makes.
        1,
        Notes::pages::<ChunkNote>(sizes.chunks),
        Notes::pages::<FrameNote>(sizes.frames),
        Notes::pages::<memory::Program>(places),
        Notes::pages::<programs::Program>(lists.programs),
        Notes::pages::<u64>(lists.numbers),
        Notes::pages::<u16>(lists.services),
        Notes::pages::<u16>(lists.waiting),
        Notes::pages::<Option<Kept>>(places),
        Notes::pages::<ReplyState>(reply_count),
    ];
    let pages: usize = pages.iter().sum();
    // A PageTable of the lowest level holds 512 Pages, and one of the next level 512 of those.
    // The notes can begin and end in the middle of one, and there is one more level.
    let tables = (pages / 512).saturating_add(2);
    let tables = tables.saturating_add(pages / (512 * 512)).saturating_add(4);
    let note_slots = pages.saturating_add(tables);

    let mut supply = Supply::new(info);
    // The largest first, so that no RAM is lost between them.
    supply.make_table(sizes.frames, slots::BLOCKS);
    supply.make_table(sizes.frames, slots::OBJECTS);
    supply.make_table(sizes.chunks, slots::CHUNKS);
    supply.make_table(note_slots, slots::NOTES);
    supply.make_table(reply_count, slots::REPLIES);
    supply.make(object::ENDPOINT, 0, 1, slots::ENDPOINT);
    supply.make_replies(reply_count);
    cleaner::start(&supply);

    let mut notes = Notes::new(&mut supply);
    let supply_ref = &mut supply;
    let chunks = notes.copies(supply_ref, sizes.chunks, &ChunkNote::EMPTY);
    let frames = notes.copies(supply_ref, sizes.frames, &FrameNote::EMPTY);
    let memories = notes.copies(supply_ref, places, &NO_MEMORY);
    let programs = programs::Storage {
        programs: notes.copies(supply_ref, lists.programs, &NO_PROGRAM),
        numbers: notes.copies(supply_ref, lists.numbers, &0),
        services: notes.copies(supply_ref, lists.services, &0),
        waiting: notes.copies(supply_ref, lists.waiting, &0),
    };
    let waiting = notes.list(supply_ref, places, |_| None);
    let replies = notes.list(supply_ref, reply_count, |index| {
        ReplyState::new(slots::reply(index))
    });

    // The tables and the notes have taken some of the RAM, so there are fewer chunks.
    let real = memory::Sizes::new(supply.cut(most));
    let storage = real.and_then(|real| {
        Some(memory::Storage {
            chunks: chunks.get_mut(..real.chunks)?,
            frames: frames.get_mut(..real.frames)?,
            programs: memories,
        })
    });
    let memory = storage.and_then(Memory::new);
    let Some((memory, programs)) = memory.zip(Programs::new(programs)) else {
        stop("the notes do not fit the RAM")
    };
    let (free, all) = (memory.free_pages(), all_pages(info));
    say!("root: {free} of {all} Pages of RAM are free, for up to {places} programs");
    Prepared {
        memory,
        programs,
        waiting,
        replies,
    }
}

/// Stops the root program for this reason.
fn stop(reason: &str) -> ! {
    say!("ERROR root: {reason}");
    kernel::debug_exit(false)
}
