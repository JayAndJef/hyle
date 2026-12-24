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

mod load;
mod real;
mod serial;
mod service;
mod slots;
mod supply;
mod window;

use core::array;
use core::panic::PanicInfo;

use abi::{BootInfo, SlotName, object};
use protocol::memory::Limit;
use root::frames::ChunkNote;
use root::machine::PLACES;
use root::memory::{Bucket, FrameNote, Memory, Program, Sizes, Storage};
use root::programs::Programs;
use runtime::calls::SystemCalls;
use runtime::kernel;
use runtime::server::{Loop, Slots};

use crate::real::Real;
use crate::serial::say;
use crate::service::Service;
use crate::supply::{Supply, all_pages, most_chunks, table_size};
use crate::window::{Notes, Once};

runtime::program!(main);

/// What the process server knows. It is too large for the stack.
static PROGRAMS: Once<Programs> = Once::new(Programs::new());

/// What the memory server knows about each program.
static MEMORIES: Once<[Program; PLACES]> = Once::new([const { Program::EMPTY }; PLACES]);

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
    assert!(
        info.slots >= slots::NEEDED,
        "the computer needs at least 128 MiB of RAM"
    );
    // More than `init` can ever get, because the root program needs some of it.
    let Some(limit) = Limit::new(all_pages(info)) else {
        stop("there is no RAM")
    };
    let memory = prepare(info);
    let Some(programs) = PROGRAMS.take() else {
        stop("the process server is in use already")
    };
    let mut service = Service::new(programs, memory, Real::new(archive));
    if let Err(reason) = load::start_init(&mut service, limit, archive) {
        stop(reason);
    }

    let replies = array::from_fn(|index| {
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        SlotName::own(slots::FIRST_REPLY.saturating_add(index))
    });
    let mut server: Loop<{ slots::REPLIES }> = Loop::new(Slots {
        endpoint: slots::ENDPOINT,
        replies,
        notification: None,
        target: Some(slots::ARRIVED),
    });
    let error = server.run(&mut service, &mut SystemCalls);
    say!("ERROR root cannot receive any more: {error:?}");
    kernel::debug_exit(false)
}

/// Makes the objects of the root program itself, and cuts the rest of the RAM into chunks.
fn prepare(info: &BootInfo) -> Memory<'static> {
    let most = most_chunks(info);
    let Some(sizes) = Sizes::new(most) else {
        stop("the computer has too much RAM")
    };
    let mut supply = Supply::new(info);
    // The largest first, so that no RAM is lost between them.
    for (table, count) in [
        (slots::BLOCKS, sizes.frames),
        (slots::OBJECTS, sizes.frames),
        (slots::CHUNKS, sizes.chunks),
    ] {
        supply.make(object::CAP_TABLE, table_size(count), 1, table);
    }
    supply.make(object::ENDPOINT, 0, 1, slots::ENDPOINT);
    let replies = u64::try_from(slots::REPLIES).unwrap_or(u64::MAX);
    let first = SlotName::own(slots::FIRST_REPLY);
    supply.make(object::REPLY, 0, replies, first);

    let mut notes = Notes::new(&mut supply);
    let chunks = notes.list(&mut supply, sizes.chunks, ChunkNote::EMPTY);
    let frames = notes.list(&mut supply, sizes.frames, FrameNote::EMPTY);
    let buckets = notes.list(&mut supply, sizes.buckets, Bucket::EMPTY);
    let Some(programs) = MEMORIES.take() else {
        stop("the memory server is in use already")
    };

    // The tables and the notes have taken some of the RAM, so there are fewer chunks.
    let real = Sizes::new(supply.cut());
    let storage = real.and_then(|real| {
        Some(Storage {
            chunks: chunks.get_mut(..real.chunks)?,
            frames: frames.get_mut(..real.frames)?,
            buckets: buckets.get_mut(..real.buckets)?,
            programs,
        })
    });
    let Some(memory) = storage.and_then(Memory::new) else {
        stop("the notes do not fit the RAM")
    };
    let free = memory.free_pages();
    say!("root: {free} Pages of RAM are free");
    memory
}

/// Stops the root program for this reason.
fn stop(reason: &str) -> ! {
    say!("ERROR root: {reason}");
    kernel::debug_exit(false)
}
