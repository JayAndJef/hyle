//! Does what its argument says: an [`Order`] of `init`.
//!
//! It ends with 0 if everything was right, unless the order names another code. A failed
//! check panics, which prints the reason and ends the program with 357.
#![no_std]
#![no_main]
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

extern crate alloc;

mod clients;
mod devices;
mod families;
mod forbidden;
mod interrupts;
mod memory;
mod post_server;
mod printing;
mod services;

use orders::{FAMILY, Order, post};
use runtime::kernel::read_counter;
use runtime::root::Root;
use runtime::slots::FreeSlots;

runtime::main!(main);

/// Lies in the file. `init` looks for it there, and changes it.
#[used]
static MARK: u64 = orders::MARK;

/// What a program has and can ask.
struct Helper {
    /// The root program.
    root: Root,
    /// Its empty slots.
    slots: FreeSlots,
}

/// Carries out the order.
fn main(argument: u64) -> u64 {
    let mut helper = Helper {
        root: Root::new(),
        slots: FreeSlots::new(),
    };
    let order = Order::decode(argument).unwrap();
    match order {
        Order::Exit(code) => return code,
        // The compiler knows the first value, so it has to be told to look.
        Order::ExitWithMark => return *core::hint::black_box(&MARK),
        Order::LookAround => helper.look_around(),
        Order::ReachLimit(limit) => helper.reach_limit(limit),
        Order::TakeAllRam => return helper.take_all_ram(),
        Order::Read(address) => forbidden::read(address),
        Order::Write(address) => forbidden::write(address),
        Order::Jump(address) => forbidden::jump(address),
        Order::OverflowStack => forbidden::overflow_stack(),
        Order::Invalid => runtime::kernel::crash(),
        Order::ServePost => helper.serve_post(),
        Order::Fetch => return helper.fetch()[0],
        Order::Exchange(number) => helper.exchange(number),
        Order::TryServices(own) => helper.try_services(own),
        Order::AskAboutStranger(program) => helper.ask_about_stranger(program),
        Order::Lend => helper.lend(),
        Order::CountUp => helper.count_up(),
        Order::WriteToReadOnly => helper.write_to_read_only(),
        Order::Lead(priority) => return helper.lead(priority),
        Order::Follow(priority) => helper.follow(priority),
        Order::Survive => helper.survive(),
        Order::ReadAfterEnd => helper.read_after_end(),
        Order::LosePost => helper.lose_server(post::SERVICE),
        Order::IgnorePost => helper.offer_and_ignore(post::SERVICE),
        Order::OfferFamily => helper.offer_and_ignore(FAMILY),
        Order::LoseFamily => helper.lose_server(FAMILY),
        Order::GiveAway => helper.give_away(),
        Order::PrintInParts => helper.print_in_parts(),
        Order::PrintLine => printing::print("lines: hello\n"),
        // The server ends the line when this program has ended.
        Order::PrintUnfinished => printing::print("lines: bye"),
        Order::PrintAround => helper.print_around(),
        Order::UsePorts => printing::use_ports(),
        Order::HearTimer => helper.hear_timer(),
        Order::BindNothing => helper.bind_nothing(),
        Order::UseDevicePages => helper.use_device_pages(),
        Order::ReadPci(address) => helper.read_pci(address),
        Order::Compute => loop {
            core::hint::spin_loop();
        },
        Order::Settle => helper.settle(),
        Order::UseAvx512 => forbidden::use_avx512(),
        Order::HaveChild => helper.have_child(),
    }
    0
}

impl Helper {
    /// Computes until all others wait for something.
    ///
    /// Its priority is the lowest, but that alone says nothing: as long as its share covers it,
    /// it runs before servers that have used up theirs. That is a tenth of a millisecond in each
    /// period. If it has run for longer than two periods give it, it has also run in spare time.
    /// There only the priorities count, so nobody else could run at that moment.
    fn settle(&self) {
        let rate = self.root.clock_rate().unwrap();
        let millisecond = rate.per_second / 1000;
        // If more passes between two looks, somebody else has run, or the host.
        let most = millisecond / 100;
        loop {
            let start = read_counter();
            let (mut last, mut own) = (start, 0);
            // Half a period, so this meets two periods at most.
            while last - start < 50 * millisecond {
                let now = read_counter();
                if now - last < most {
                    own += now - last;
                }
                last = now;
                if own >= millisecond {
                    return;
                }
            }
        }
    }
}
