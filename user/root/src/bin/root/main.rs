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
mod stopping;
mod supply;
mod window;

use core::cmp::Reverse;
use core::panic::PanicInfo;

use abi::{BootInfo, object};
use protocol::memory::Limit;
use protocol::programs::{ClockRate, MAX_DEVICE_PROGRAMS, PciArea, PowerOff, Screen};
use root::frames::{ChunkNote, Run};
use root::machine::{Chunk, places_for};
use root::memory::{self, DriverNote, FrameNote, Memory};
use root::programs::{self, Computer, Programs};
use root::reason::Reason;
use runtime::calls::SystemCalls;
use runtime::server::{Kept, LargeLoop, ReplyState};

use crate::real::Real;
use crate::serial::say;
use crate::service::Service;
use crate::stopping::stop_with;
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
    // The kernel shows only one line of it on the screen, without the names of the folders.
    let place = info.location();
    let file = place.map_or("?", |place| place.file());
    let file = file.rsplit('/').next().unwrap_or(file);
    let line = place.map_or(0, |place| place.line());
    let reason = Reason::new(format_args!("panic at {file}:{line}: {}", info.message()));
    stop_with(false, &reason)
}

/// Prepares everything, starts `init`, and then serves requests.
fn main(info: &'static BootInfo) -> ! {
    assert_eq!(info.magic, BootInfo::MAGIC, "the kernel is a different one");
    // Before the cleaner starts, which uses the same share.
    real::take_own_share();
    let archive = window::archive(info);
    // More than `init` can ever get, because the root program needs some of it.
    let Some(limit) = Limit::new(all_pages(info)) else {
        stop("there is no RAM")
    };
    let places = places_for(all_pages(info));
    let (mut service, replies) = make_service(info, archive, places);
    if let Err(reason) = load::start_init(&mut service, limit, archive) {
        stop(reason);
    }

    let server = LargeLoop::new(slots::ENDPOINT, replies, None, Some(slots::ARRIVED));
    let Some(mut server) = server else {
        stop("there are no Replies")
    };
    let error = server.run(&mut service, &mut SystemCalls);
    say!("ERROR root cannot receive any more: {error:?}");
    let reason = Reason::new(format_args!("root cannot receive any more: {error:?}"));
    stop_with(false, &reason)
}

/// Makes both servers.
///
/// The notes on device memory make the memory server 5 KiB large, and a debug build copies it at
/// each step. So this happens here, and not in `prepare` or `main`, which need the stack of 64 KiB
/// for other things.
fn make_service(
    info: &'static BootInfo,
    archive: &'static [u8],
    places: usize,
) -> (Service, &'static mut [ReplyState]) {
    let Prepared {
        memory,
        programs,
        waiting,
        replies,
        runs,
    } = prepare(info, places);
    let Some(mut memory) = Memory::new(memory) else {
        stop("the notes do not fit the RAM")
    };
    let Some(mut programs) = Programs::new(programs) else {
        stop("the lists of programs have the wrong size")
    };
    let (free, all) = (memory.free_pages(), all_pages(info));
    programs.set_computer(Computer {
        screen: Screen::from_boot(&info.screen),
        clock: ClockRate {
            per_second: info.clock_rate,
            is_steady: info.clock_is_steady == 1,
        },
        pages: all,
        pci: PciArea::from_words([info.pci.address, info.pci.first_bus, info.pci.bus_count]),
        power_off: PowerOff::from_boot(&info.power_off),
        boot_disk: info.boot_disk,
        kernel_text: usize::try_from(info.text_size)
            .ok()
            .and_then(|size| info.text.get(..size))
            .unwrap_or(&info.text),
    });
    say!("root: {free} of {all} Pages of RAM are free, for up to {places} programs");
    let devices = usize::try_from(info.device_count).unwrap_or(0);
    memory.add_devices(info.devices.get(..devices).unwrap_or(&[]));
    let untypeds = u32::try_from(info.untyped_count).unwrap_or(0);
    let has_iommu = info.iommu != 0;
    let can_protect = info.protection == 1;
    let rooms = Rooms::new(places);
    let machine = Real::new(archive, rooms, untypeds, runs, has_iommu, can_protect);
    (Service::new(programs, memory, machine, waiting), replies)
}

/// Everything that is ready before `init` starts.
struct Prepared {
    /// Space for the notes of the memory server.
    memory: memory::Storage<'static>,
    /// Space for those of the process server.
    programs: programs::Storage<'static>,
    /// Space for the kept request of each program.
    waiting: &'static mut [Option<Kept>],
    /// One Reply for each program, one for the cleaner, and one that is always free.
    replies: &'static mut [ReplyState],
    /// Where the chunks lie.
    runs: &'static [Run],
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
        Notes::pages::<u64>(lists.groups),
        Notes::pages::<u16>(lists.services),
        Notes::pages::<u16>(lists.waiting),
        Notes::pages::<Option<Kept>>(places),
        Notes::pages::<ReplyState>(reply_count),
        Notes::pages::<DriverNote>(MAX_DEVICE_PROGRAMS),
        Notes::pages::<Run>(BootInfo::MAX_UNTYPED),
    ];
    let pages: usize = pages.iter().sum();
    // A PageTable of the lowest level holds 512 Pages, and one of the next level 512 of those.
    // The notes can begin and end in the middle of one, and there is one more level.
    let tables = (pages / 512).saturating_add(2);
    let tables = tables.saturating_add(pages / (512 * 512)).saturating_add(4);
    let note_slots = pages.saturating_add(tables);

    let mut supply = Supply::new(info);
    let mut tables = [
        (sizes.frames, slots::BLOCKS),
        (sizes.frames, slots::OBJECTS),
        (sizes.chunks, slots::CHUNKS),
        (slots::DEVICE_SLOTS, slots::DEVICES),
        (note_slots, slots::NOTES),
        (reply_count, slots::REPLIES),
    ];
    // The largest first, so that no RAM is lost between them.
    tables.sort_unstable_by_key(|(count, _)| Reverse(*count));
    for (count, target) in tables {
        supply.make_table(count, target);
    }
    supply.make(object::ENDPOINT, 0, 1, slots::ENDPOINT);
    supply.make_replies(reply_count);
    cleaner::start(&mut supply);

    let mut notes = Notes::new(&mut supply);
    let supply_ref = &mut supply;
    let chunks = notes.copies(supply_ref, sizes.chunks, &ChunkNote::EMPTY);
    let frames = notes.copies(supply_ref, sizes.frames, &FrameNote::EMPTY);
    let memories = notes.copies(supply_ref, places, &NO_MEMORY);
    let programs = programs::Storage {
        programs: notes.copies(supply_ref, lists.programs, &NO_PROGRAM),
        numbers: notes.copies(supply_ref, lists.numbers, &0),
        groups: notes.copies(supply_ref, lists.groups, &0),
        services: notes.copies(supply_ref, lists.services, &0),
        waiting: notes.copies(supply_ref, lists.waiting, &0),
    };
    let waiting = notes.list(supply_ref, places, |_| None);
    let replies = notes.list(supply_ref, reply_count, |index| {
        ReplyState::new(slots::reply(index))
    });
    let drivers = notes.copies(supply_ref, MAX_DEVICE_PROGRAMS, &DriverNote::EMPTY);
    let runs = notes.list(supply_ref, BootInfo::MAX_UNTYPED, |_| Run {
        first: Chunk(0),
        address: 0,
    });

    // The tables and the notes have taken some of the RAM, so there are fewer chunks.
    let (count, runs) = supply.cut(info, most, runs);
    let real = memory::Sizes::new(count);
    let storage = real.and_then(|real| {
        Some(memory::Storage {
            chunks: chunks.get_mut(..real.chunks)?,
            frames: frames.get_mut(..real.frames)?,
            programs: memories,
            drivers,
        })
    });
    let Some(memory) = storage else {
        stop("there are more chunks than expected")
    };
    Prepared {
        memory,
        programs,
        waiting,
        replies,
        runs,
    }
}

/// Stops the root program for this reason.
fn stop(reason: &str) -> ! {
    say!("ERROR root: {reason}");
    stop_with(false, &Reason::new(format_args!("{reason}")))
}
