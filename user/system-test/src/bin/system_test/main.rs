//! A first program, which the root program starts as `init`. This one is a test of the whole
//! system.
//!
//! First it starts the log server, because nobody can print without it. Then it prints one line
//! for each point that it has checked. If all is well, it prints how many such lines there
//! were, and ends with 0. A failed check panics, which prints a line with `ERROR` and ends it
//! with 357. If the log server does not start, only the code [`NO_LOG`] says so.
//!
//! What programs print, no program can check. `xtask` does that with the text of the serial
//! port, and compares the number of lines.
//!
//! **No check depends on how fast the computer is.** `init` has the highest priority that a program can have, and
//! gives each helper the priority that its test needs. To let all others go on until they
//! wait for something, it [starts a program with the lowest priority](Init::settle) and waits
//! for its end.
#![no_std]
#![no_main]
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

extern crate alloc;

mod crashes;
mod devices;
mod families;
mod interrupts;
mod log;
mod memory;
mod services;
mod starting;
mod time;
mod trust;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use archive::Archive;
use orders::{LIMIT, Order, failure, name, post};
use protocol::log::SERVICE as LOG;
use protocol::memory::{ARCHIVE_START, Limit, PAGE_SIZE, PROGRAM_PAGES};
use protocol::programs::{Amount, Ending, Permission, Priority, StartAddress};
use protocol::{Error, Name, ProgramNumber};
use runtime::client::Connection;
use runtime::root::{Loaded, Root, Settings, StartError};
use runtime::slots::FreeSlots;

runtime::main!(main);

/// The code with which `init` ends if there is no log server, so that it cannot say more.
const NO_LOG: u64 = 102;

/// The priority of the servers.
const SERVER: u64 = 40;

/// The priority of most helpers.
const HELPER: u64 = 20;

/// The lowest priority, of the program that [`Init::settle`] waits for.
const LOWEST: u64 = 0;

/// An address where no program here has anything. One that begins there crashes at once.
const NOWHERE: u64 = 0x6000_0000;

/// How many lines [`passed!`] has printed, or has tried to print.
static PASSED: AtomicU64 = AtomicU64::new(0);

/// Prints a line for something that has been checked. It is a macro so that nobody can
/// mistake it for the check. No two lines may be the same, because `xtask` looks for lines that
/// come twice.
macro_rules! passed {
    ($($text:tt)*) => {{
        $crate::PASSED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        runtime::println!("init: ok: {}", format_args!($($text)*));
    }};
}
use passed;

/// What `init` knows.
struct Init {
    /// The root program.
    root: Root,
    /// The empty slots.
    slots: FreeSlots,
    /// The files.
    archive: Archive<'static>,
    /// The file of the helper.
    helper: &'static [u8],
}

/// Runs all checks. `archive_size` is the size of the archive in bytes.
fn main(archive_size: u64) -> u64 {
    // SAFETY: the root program has put the archive there and says how large it is. It stays
    // for as long as this program runs, and nobody can write to it.
    let bytes = unsafe {
        core::slice::from_raw_parts(
            core::ptr::with_exposed_provenance::<u8>(ARCHIVE_START as usize),
            // Up to the end of the last Page.
            (archive_size.next_multiple_of(PAGE_SIZE)) as usize,
        )
    };
    let (bytes, rest) = bytes.split_at(archive_size as usize);
    assert!(rest.iter().all(|byte| *byte == 0));
    let archive = Archive::new(bytes).unwrap();
    let mut init = Init {
        root: Root::new(),
        slots: FreeSlots::new(),
        archive,
        helper: archive.file("helper").unwrap(),
    };
    let root = init.root;
    let Some(log) = init.start_log() else {
        return NO_LOG;
    };
    assert_eq!(
        root.versions().map(|(a, b)| (a.get(), b.get())),
        Ok((3, 10))
    );
    passed!(
        "archive with {} files, protocols 1 and 2",
        archive.files().count()
    );

    init.look_around();
    let at_start = init.start_many();

    let post = init.start_server(init.helper, Order::ServePost.encode(), post::SERVICE);
    init.print_lines();
    init.wait_for_first();
    init.use_ram();
    init.reach_limit();
    init.wait_for_late_server();
    let example = init.start_example();
    init.exchange();
    init.crash();
    init.try_services();
    init.stop_waiting_client();
    let Some(log) = init.restart_log(log) else {
        return NO_LOG;
    };
    init.give_ports();
    init.give_interrupts();
    init.lend_to_devices();
    init.find_pci();
    init.give_away();
    init.end_family();
    init.ask_about_strangers();
    init.change_notification();
    init.lend_endpoint();
    init.share();
    init.give_time();
    init.distrust();
    let example = init.end_server(example);
    // `init` itself, the log server, the post and the example server.
    init.reach_count_of_programs(4);
    init.use_avx512();

    init.end_server_in_call(post);
    init.stop(example);
    // Now nobody can print, so the results are looked at later.
    init.stop(log);
    let left = root.wait_for_any();
    if init.start_log().is_none() {
        return NO_LOG;
    }
    assert_eq!(left, Err(failure(Error::NotFound)), "a program is left");
    let at_end = init.free_ram();
    assert!(
        at_end >= at_start,
        "{at_start} Pages before, {at_end} after"
    );
    passed!("after all tests, as much memory can be mapped as before");
    let count = PASSED.load(Ordering::Relaxed);
    runtime::println!("init: all checks passed: {count}");
    0
}

impl Init {
    /// Loads a file, with the permission to connect to the log server and these.
    fn load(
        &self,
        file: &[u8],
        limit: u64,
        priority: u64,
        services: &[(Name, Permission)],
    ) -> Result<Loaded, StartError> {
        let mut all = Vec::from(services);
        all.push((name(LOG), Permission::Connect));
        let settings = Settings {
            limit: Limit::new(limit).unwrap(),
            priority: Priority::new(priority).unwrap(),
            avx512: false,
            services: &all,
        };
        self.root.load(file, &settings)
    }

    /// Starts a helper that may use the post and the example server.
    fn start(&self, order: Order) -> ProgramNumber {
        self.start_with(order, LIMIT, HELPER)
    }

    /// Does the same with another limit and priority.
    fn start_with(&self, order: Order, limit: u64, priority: u64) -> ProgramNumber {
        let services = [post::SERVICE, example::SERVICE];
        let services = services.map(|service| (name(service), Permission::Connect));
        let loaded = self.load(self.helper, limit, priority, &services).unwrap();
        let begun = self
            .root
            .begin(loaded.program, loaded.start, order.encode());
        assert_eq!(begun, Ok(()));
        loaded.program
    }

    /// Starts a server that offers this service.
    fn start_server(&self, file: &[u8], argument: u64, service: &str) -> ProgramNumber {
        let services = [(name(service), Permission::Offer)];
        let loaded = self.load(file, LIMIT, SERVER, &services).unwrap();
        let begun = self.root.begin(loaded.program, loaded.start, argument);
        assert_eq!(begun, Ok(()));
        loaded.program
    }

    /// Starts the example server from the archive.
    fn start_example(&self) -> ProgramNumber {
        let file = self.archive.file("example-server").unwrap();
        self.start_server(file, 0, example::SERVICE)
    }

    /// Waits for a program, which must end with this code.
    fn expect(&self, program: ProgramNumber, code: u64) {
        let ending = self.root.wait(program);
        assert_eq!(ending, Ok(Ending::Exited { code }), "{program:?}");
    }

    /// Runs a helper, which must end with 0.
    fn run(&self, order: Order) {
        self.expect(self.start(order), 0);
    }

    /// Stops a program, and fetches its result.
    fn stop(&self, program: ProgramNumber) {
        assert_eq!(self.root.stop(program), Ok(()));
        assert_eq!(self.root.wait(program), Ok(Ending::Stopped));
    }

    /// Lets all programs go on until each one waits for something.
    ///
    /// That a program with the lowest priority has run would not be enough, see
    /// [`Init::run_lowest`]. So [`Order::Settle`] makes sure that it runs in spare time.
    fn settle(&self) {
        let program = self.load(self.helper, LIMIT, LOWEST, &[]).unwrap();
        let least = Amount::new(1).unwrap();
        assert_eq!(self.root.give_share(program.program, least), Ok(()));
        let begun = self
            .root
            .begin(program.program, program.start, Order::Settle.encode());
        assert_eq!(begun, Ok(()));
        self.expect(program.program, 0);
    }

    /// Runs a program with the lowest priority. It has no file, because that would take most of
    /// the time, and crashes at its first instruction.
    ///
    /// Others can still have something to do after that: a server whose share of the time is used
    /// up comes after this program, which uses the share of `init`.
    fn run_lowest(&self) {
        let limit = Limit::new(PROGRAM_PAGES).unwrap();
        let lowest = Priority::new(LOWEST).unwrap();
        let program = self.root.create(limit, lowest, false).unwrap();
        let start = StartAddress::new(NOWHERE).unwrap();
        assert_eq!(self.root.begin(program, start, 0), Ok(()));
        self.expect_forbidden(program, NOWHERE..NOWHERE + 1);
    }

    /// Connects to a service. Call [`Init::hang_up`] afterwards.
    fn connect(&mut self, service: &str) -> Connection {
        let connection = self.root.connect_later(name(service), &mut self.slots);
        connection.unwrap()
    }

    /// Gives back the slot of a connection.
    fn hang_up(&mut self, connection: &Connection) {
        let slot = connection.slot();
        self.slots.delete(&mut runtime::calls::SystemCalls, slot);
    }

    /// Asks the post something.
    fn ask_post(&mut self, request: &post::Request) -> post::Answer {
        let connection = self.connect(post::SERVICE);
        let answer = connection.ask(request);
        self.hang_up(&connection);
        answer.unwrap()
    }

    /// Sends two numbers to a program that waits for them.
    fn send(&mut self, to: ProgramNumber, numbers: [u64; 2]) {
        self.settle();
        let to = to.get();
        let sent = self.ask_post(&post::Request::Send { to, numbers });
        assert_eq!(sent, post::Answer::Send);
    }
}
