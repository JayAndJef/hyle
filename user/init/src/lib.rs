//! The first program, as `docs/spec/init.md` specifies it: it starts everything else, and
//! starts again what has ended.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | Starting, stopping and starting again |
//! | `src/plan.rs` | Which programs there are, and who depends on whom |
//! | `src/config.rs` | Reading the settings of the system and of the user |
//! | `src/search.rs` | Which disk is used: only the decisions, without a system call |
//! | `src/disk.rs` | Carrying them out, and starting the driver again after a crash |
//! | `src/home_stick.rs` | Looking for `/home` on a USB stick, if no other disk holds it |
//! | `src/usb.rs` | Finding the USB controllers, and starting their drivers |
//! | `src/network.rs` | Finding the network card, and starting `random`, `net` and `virtio-net` |
//! | `src/devices.rs` | What all drivers have in common: getting a device, and what follows their end |
//! | `src/kernel_text.rs` | What the kernel has written, as lines for the log |
//! | `src/crashes.rs` | Counting crashes, to give up at some point |
//! | `src/bin/init.rs` | The program itself |
//! | `tests/init` | Its tests, for any system, with real servers |
//! | `tests/search` | Tests of the search for the disk, written from the specification alone |
//!
//! **[`Init::step`] does everything that there is to do,** and the program calls it after each
//! signal. It has two parts that repeat until nothing changes: it looks who has ended, and
//! stops all that depended on it. Then it starts every program that does not run, and whose
//! servers do.
//!
//! **To give a terminal to a new program, `init` has to ask `screen`,** which must have offered
//! its service by then. With `connect_later`, `init` would wait for ever if `screen` crashes
//! before that. So it tries to connect again and again, and lets the server work in between.
//! [`Program::waits_for`] says who has to wait for whom.
//!
//! A priority is not enough for this. A server with a high one starts first, but when its share
//! of the processor's time is used up, all others come before it.
//!
//! **Files come first,** because the settings of the user are in one. So everything after
//! `files` in the list waits until `init` has read them, or until `files` is given up.
#![no_std]
#![deny(unsafe_code)]

extern crate alloc;

mod config;
mod crashes;
mod devices;
mod disk;
mod home_stick;
mod kernel_text;
mod network;
pub mod plan;
pub mod search;
mod usb;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use abi::SlotName;
use archive::{Archive, Contents};
use partitions::Id;
use protocol::files::{Create, EntryKind, How, Rights};
use protocol::memory::{DeviceRange, Limit};
use protocol::programs::{
    Amount, Ending, Interrupt, PciArea, Permission, PortRange, PowerOff, Priority, Screen,
};
use protocol::start_page::{Stream, Streams};
use protocol::terminal::{INPUT, OUTPUT, TerminalNumber};
use protocol::{
    Error, Failure, Name, ProgramNumber, clock, disk as disk_service, files, keyboard, log, pci,
    screen, terminal, usb_devices,
};
use runtime::calls::SystemCalls;
use runtime::files::Files;
use runtime::links::Links;
use runtime::log::Log;
use runtime::root::{Root, RootCalls, Settings, StartError};
use runtime::start::{PANICKED, WRONG_PAGE};
use runtime::terminal::Terminal;

use config::{Resources, SYSTEM_FILE, User};
use crashes::Crashes;
use devices::Devices;
use disk::Disk;
use home_stick::HomeStick;
use network::Network;
use plan::{COUNT, Driver, Program, UsbNumber};
use usb::Usb;

/// What the start of a name in the archive must be, so that the file goes to `/bin`.
const TOOLS: &str = "bin/";

/// The same for `/usr`.
const UNIX: &str = "usr/";

/// How many Pages `init` keeps for itself: its heap, and programs that it makes to
/// [settle](System::settle).
const OWN_PAGES: u64 = 1_000;

/// How many Pages of its limit the file server needs for itself and for the buffers of its
/// clients. The others are for files.
///
/// With 256 clients, the buffers alone take 3,328: 64 for each of 16, 16 for each of the next 112, and
/// 4 for each of the others. The copy of one of them takes 64. A larger number here is not
/// harmless: with 200 MiB of RAM, a disk, USB and a network card, 893 are left for files in RAM, and
/// the tools in `/bin` need 740. With 192 MiB, they do not fit any more.
///
/// It also needs PageTables and lists for the bytes of files, which take about 1 Page for every
/// 100. So it gets 1 for every 64 on top. This was measured with one file that uses everything.
const FILES_OWN_PAGES: u64 = 3_828;

/// How many Pages more it needs with a disk: 1,024 for the blocks that it remembers, 256 for a
/// larger stack, and about 1,060 for the work of RedoxFS.
const DISK_PAGES: u64 = 2_364;

/// How many Pages the driver of a USB controller gets at most.
const MOST_USB_PAGES: u64 = 400;

/// How few Pages for files the file server accepts, apart from `/bin`, `/usr` and `/tmp`.
const LEAST_FILES: u64 = 3;

/// How many Pages `/tmp` gets at most.
const MOST_TMP: u64 = 4_096;

/// It gets at most this part of what is left.
const TMP_PART: u64 = 8;

/// How many Pages of memory a program gets at least, whatever its share is.
const LEAST_PAGES: u64 = 200;

/// Where the shells begin.
const HOME: &str = "/home";

/// Where they begin if that does not exist.
const TOP: &str = "/";

/// How often `files` can crash before its first answer. Then it starts without the disk.
const EARLY_CRASHES: u32 = 2;

/// How many Pages the settings of one bus take.
const BUS_PAGES: u64 = PciArea::BUS_SIZE / protocol::memory::PAGE_SIZE;

/// How many shells there are.
const SHELLS: u64 = TerminalNumber::ALL.len() as u64;

/// The codes of a program that has panicked, and of one with a wrong start page. A shell cannot
/// end with them when somebody tells it to.
const FAILED: [u64; 2] = [PANICKED, WRONG_PAGE];

/// How many messages wait for a log server at most.
const MAX_MESSAGES: usize = 200;

/// How the file server uses its memory for files, in Pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Room {
    /// For everything that has no other room.
    limit: u64,
    /// For `/tmp`.
    tmp: u64,
    /// Whether the files for `/usr` fit.
    has_unix: bool,
}

/// Returns how many Pages the files and links with this start of their names need in RAM, and the
/// folders in which they lie. That is 0 if there are none.
fn pages_for(archive: &Archive<'_>, start: &str) -> u64 {
    let mut pages = 0_u64;
    let mut last = "";
    for (name, contents) in archive.entries() {
        if !name.starts_with(start) {
            continue;
        }
        let bytes = match contents {
            Contents::File(bytes) => bytes.len(),
            Contents::Link(_) => 0,
        };
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        let folders = new_folders(last, name).count();
        pages = pages
            .saturating_add(bytes.div_ceil(protocol::memory::PAGE_SIZE))
            .saturating_add(u64::try_from(folders).unwrap_or(u64::MAX))
            .saturating_add(1);
        last = name;
    }
    pages
}

/// Returns the folders on the way to `name` that are not on the way to `last`, the name before it.
/// The names are in the order of their bytes, so everything in a folder follows directly.
fn new_folders<'a>(last: &str, name: &'a str) -> impl Iterator<Item = &'a str> {
    let ends = name.match_indices('/');
    let folders = ends.filter_map(|(end, _)| name.get(..=end));
    let last = String::from(last);
    let folders = folders.filter(move |folder| !last.starts_with(folder));
    folders.map(|folder| folder.trim_end_matches('/'))
}

/// What only the real system can do.
pub trait System {
    /// Returns how many thousandths of a second have passed since any fixed moment.
    fn milliseconds(&mut self) -> u64;

    /// Waits until no program with this priority or a higher one can go on by itself. Those
    /// whose share of the processor's time is used up do not count.
    fn settle(&mut self, priority: u64);

    /// Lets all programs with this priority or a higher one work for so many thousandths of a
    /// second.
    fn pause(&mut self, milliseconds: u64, priority: u64);
}

/// How many thousandths of a second `init` waits for the driver of a virtio disk. It offers its
/// service before it does anything else.
const DISK_PATIENCE: u64 = 5_000;

/// The same for every other server. `files` looks through the disk first, which can also be
/// broken, and `nvme` gets it ready.
const PATIENCE: u64 = 30_000;

/// How many thousandths of a second pass between two tries.
const PAUSE: u64 = 10;

/// What `init` knows about one of its programs.
#[derive(Debug, Default)]
struct State {
    /// Its number, if it runs.
    number: Option<ProgramNumber>,
    /// Whether `init` has waited for its service, also if that was in vain.
    was_awaited: bool,
    /// When it has crashed.
    crashes: Crashes,
    /// Whether `init` does not start it any more.
    is_given_up: bool,
}

/// What `init` knows about the file server.
#[derive(Debug, Default)]
struct FilesState {
    /// Whether it uses the disk.
    has_disk: bool,
    /// Whether it has answered a request. Before that, it may still look through the disk.
    has_answered: bool,
    /// Whether `init` has filled `/bin`.
    has_tools: bool,
    /// Whether `init` has also looked at `/home` and read the settings of the user.
    is_prepared: bool,
    /// How often it has crashed in a row before that.
    early_crashes: u32,
    /// Whether it must do without the disk from now on.
    stays_in_ram: bool,
}

/// Why a program does not run.
#[derive(Debug)]
enum Problem {
    /// The archive does not have its file.
    NoFile,
    /// Its file cannot be started.
    File(StartError),
    /// Somebody has refused a request.
    Failed(Failure),
}

impl fmt::Display for Problem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoFile => formatter.write_str("its file is missing"),
            Self::File(error) => write!(formatter, "its file is wrong: {error:?}"),
            Self::Failed(failure) => write!(formatter, "a request failed: {failure:?}"),
        }
    }
}

impl From<StartError> for Problem {
    fn from(error: StartError) -> Self {
        Self::File(error)
    }
}

impl From<Failure> for Problem {
    fn from(failure: Failure) -> Self {
        Self::Failed(failure)
    }
}

/// The first program. `S` is what only the real system can do, and `C` the kernel, or their
/// stand-ins in a test.
#[derive(Debug)]
pub struct Init<'a, S, C = SystemCalls> {
    /// The root program.
    root: Root<C>,
    /// The rest.
    system: S,
    /// The files of all programs.
    archive: Archive<'a>,
    /// The screen, if there is one.
    screen: Option<Screen>,
    /// The connections to `files`, `screen` and the terminals.
    links: Links<C>,
    /// What there is to know about each program, in the order of [`Program::ALL`].
    states: [State; COUNT],
    /// What each program may use.
    resources: Resources,
    /// Where the settings of the PCI devices are.
    pci_area: Option<PciArea>,
    /// How to switch the computer off, if the kernel knows it.
    power_off: Option<PowerOff>,
    /// What the kernel has written at the start, as lines for the log.
    kernel_lines: String,
    /// Whether the present log server has got all of them.
    log_has_kernel_lines: bool,
    /// The disk.
    disk: Disk,
    /// The USB controllers.
    usb: Usb,
    /// Whether `system.conf` allows a network card.
    uses_network: bool,
    /// The network card.
    network: Network,
    /// The drivers of all these devices.
    devices: Devices,
    /// The file server.
    files: FilesState,
    /// The settings of the user, as soon as they are known.
    user: Option<User>,
    /// Whether the present clock server knows the time zone.
    clock_has_zone: bool,
    /// The folder in which the shells begin.
    home: &'static str,
    /// Shells that have ended. If one of them has never asked `files` for anything, an admission
    /// is left there.
    left: Vec<ProgramNumber>,
    /// Whether a program has ended since the start of the present round. The root program names
    /// each one only once, so there must be another round for it.
    has_lost: bool,
    /// What has happened, until there is a log server to write it down.
    messages: VecDeque<String>,
}

impl<'a, S: System, C: RootCalls> Init<'a, S, C> {
    /// Starts nothing yet. The root program signals `notification` when a program has ended.
    ///
    /// # Errors
    /// As for [`Root::listen`], [`Root::usage`], [`Root::screen`], [`Root::pci_area`],
    /// [`Root::power_off`], [`Root::boot_disk`] and [`Root::kernel_text`].
    pub fn new(
        root: Root<C>,
        notification: SlotName,
        system: S,
        archive: Archive<'a>,
    ) -> Result<Self, Failure> {
        root.listen(notification)?;
        let usage = root.usage()?;
        let free = usage.limit.get().saturating_sub(usage.used);
        let screen = root.screen()?;
        let pci_area = root.pci_area()?;
        let power_off = root.power_off()?;
        let boot_disk = boot_disk(root.boot_disk()?);
        let kernel_lines = kernel_text::lines(&kernel_text::fetch(&root)?);
        let width = screen.map_or(0, |screen| screen.width);
        let file = archive.file(SYSTEM_FILE);
        let (resources, mistakes) = Resources::read(file, width, free.saturating_sub(OWN_PAGES));
        let partition = settings::disk_partition(file.unwrap_or_default());
        let mut init = Self {
            root,
            system,
            archive,
            screen,
            links: Links::new(root),
            states: Default::default(),
            resources,
            pci_area,
            power_off,
            kernel_lines,
            log_has_kernel_lines: false,
            disk: Disk::new(partition, boot_disk),
            usb: Usb::default(),
            uses_network: settings::uses_network(file.unwrap_or_default()),
            network: Network::default(),
            devices: Devices::default(),
            files: FilesState::default(),
            user: None,
            clock_has_zone: false,
            home: TOP,
            left: Vec::new(),
            has_lost: false,
            messages: VecDeque::new(),
        };
        init.note_all(&mistakes);
        if !init.uses_network {
            init.note("there is no network, because system.conf says so");
        }
        if screen.is_none() {
            init.note("there is no screen, so there are no terminals");
            for program in Program::ALL {
                if !program.works_without_screen() {
                    init.give_up(program);
                }
            }
        }
        if pci_area.is_none() {
            init.note("the firmware names no PCI devices, so files are in RAM and will be lost");
            init.give_up(Program::Pci);
            init.give_up(Program::Disk);
        }
        Ok(init)
    }

    /// Returns the number of a program, if it runs.
    #[must_use]
    pub fn number(&self, program: Program) -> Option<ProgramNumber> {
        self.state(program)?.number
    }

    /// Looks who has ended, and starts what does not run. Call it at the start, and after each
    /// signal.
    pub fn step(&mut self) {
        loop {
            self.look_who_has_ended();
            self.end_card();
            self.interrupt_reset();
            self.has_lost = false;
            // `init` itself asks the last two. This also fails if anybody else has ended meanwhile.
            let has_failed = self.start_all() || !self.await_all(&[Program::Log, Program::Clock]);
            self.set_zone();
            self.write_messages();
            if !has_failed {
                self.take_back_rest();
            }
            // Everything else runs, so nobody has to wait for this.
            if !has_failed && !self.wait_for_network() {
                return;
            }
            // Somebody has crashed, was refused something, or can go on now. Each round counts, so
            // this ends.
        }
    }

    /// Notes something for the log. If too much waits already, the oldest message is lost.
    fn note(&mut self, text: &str) {
        if self.messages.len() >= MAX_MESSAGES {
            self.messages.pop_front();
        }
        self.messages.push_back(format!("init: {text}\n"));
    }

    /// Notes several lines.
    fn note_all(&mut self, lines: &[String]) {
        for line in lines {
            self.note(line);
        }
    }

    /// Writes to the log what has been noted. Without a log server, it stays noted.
    fn write_messages(&mut self) {
        // Without a server, there are never all lines. A server that was too slow gets them now.
        if !self.write_kernel_lines() {
            return;
        }
        // It connects again by itself.
        let log = Log::with_calls(self.root.calls());
        while let Some(message) = self.messages.front() {
            // If the log server has ended, `next_gone` will name it. The new one gets the rest.
            if log.print(message).is_err() {
                return;
            }
            self.messages.pop_front();
        }
    }

    /// Writes to the log what the kernel has written, if the present server does not have it yet.
    /// Returns whether it has everything now.
    fn write_kernel_lines(&mut self) -> bool {
        if self.number(Program::Log).is_none() {
            return false;
        }
        if !self.log_has_kernel_lines {
            let log = Log::with_calls(self.root.calls());
            // If the server ends meanwhile, the new one gets all of them.
            self.log_has_kernel_lines = log.print(&self.kernel_lines).is_ok();
        }
        self.log_has_kernel_lines
    }

    /// Returns what there is to know about a program.
    fn state(&self, program: Program) -> Option<&State> {
        let index = Program::ALL.iter().position(|one| *one == program)?;
        self.states.get(index)
    }

    /// Does the same, to change it.
    fn state_mut(&mut self, program: Program) -> Option<&mut State> {
        let index = Program::ALL.iter().position(|one| *one == program)?;
        self.states.get_mut(index)
    }

    /// Does not start a program any more.
    fn give_up(&mut self, program: Program) {
        if let Some(state) = self.state_mut(program) {
            state.is_given_up = true;
        }
    }

    /// Returns what a program may use.
    fn resources(&self, program: Program) -> Option<&settings::Program<'static>> {
        let mut entries = self.resources.programs.iter();
        entries.find(|entry| entry.name == program.file())
    }

    /// Returns the name of the file of a program in the archive.
    fn file_of(&self, program: Program) -> &'static str {
        match program {
            Program::Disk => self.disk.driver().file(),
            _ => program.file(),
        }
    }

    /// Returns the name of a program for lists and messages.
    fn name_of(&self, program: Program) -> String {
        let name = program.name().filter(|_| program != Program::Disk);
        name.map_or_else(|| self.file_of(program).into(), |name| name.as_str().into())
    }

    /// Returns the priority of a program.
    fn priority(&self, program: Program) -> u64 {
        // Both servers of the drivers for USB have the same, so one rule in `settings` is enough.
        let program = if self.is_stick_disk(program) {
            Program::Stick
        } else {
            program
        };
        // Every program has an entry.
        self.resources(program).map_or(1, |entry| entry.priority)
    }

    /// Waits until this program has nothing to do, and all with a higher priority.
    fn settle_for(&mut self, program: Program) {
        let priority = self.priority(program);
        self.system.settle(priority);
    }

    /// Returns whether a program must end with another one. `files` cannot go on if the driver
    /// ends while it looks for its file system, because it looks only once. When `stick-disk`
    /// serves, it goes on without `pci`: only its stick is gone.
    fn needs(&self, program: Program, other: Program) -> bool {
        if program == Program::Disk && matches!(self.disk.stick, HomeStick::Serves) {
            return false;
        }
        let is_looking = self.files.has_disk && !self.files.has_answered;
        program.needs(other) || (program == Program::Files && other == Program::Disk && is_looking)
    }

    /// Asks the root program who has ended, notes why, and stops all that depends on it.
    fn look_who_has_ended(&mut self) {
        while let Ok(Some(number)) = self.root.next_gone() {
            let mut programs = Program::ALL.into_iter();
            let Some(program) = programs.find(|one| self.number(*one) == Some(number)) else {
                // `init` has stopped it itself.
                continue;
            };
            let Ok(ending) = self.root.wait(number) else {
                continue;
            };
            self.forget(program, number);
            if self.devices.note_trial(program, ending) || self.network.note_reset(program, ending)
            {
                // `try_driver` or `wait_for_network` waits for this, and it is no crash.
                continue;
            }
            self.has_lost = true;
            self.note_end(program, ending);
            self.stop_dependents(program);
            self.check_search_for_stick();
        }
    }

    /// Writes down why a program has ended, and counts a crash.
    fn note_end(&mut self, program: Program, ending: Ending) {
        self.note(&format!(
            "{} has {}",
            self.name_of(program),
            describe(ending)
        ));
        if program == Program::Disk && self.has_disk_changed(ending) {
            self.note("ERROR the disk has changed, so nvme is not started again");
            self.give_up(program);
            return;
        }
        if self.check_random(program, ending) {
            return;
        }
        if self.is_stick_disk(program) {
            // During the search, `check_search_for_stick` follows.
            if !self.disk.stick.is_looking() {
                self.note(
                    "ERROR somebody could have changed the stick with /home, so stick-disk is not \
                     started again",
                );
                self.give_up(program);
            }
            return;
        }
        let is_crash = match program {
            Program::Usb(number) => self.usb.note_end(number, ending),
            Program::VirtioNet => self.network.note_end(ending),
            _ => is_crash(program, ending),
        };
        if is_crash {
            self.count_crash(program);
        }
    }

    /// Forgets a program that does not run any more, and what others have kept for it.
    fn forget(&mut self, program: Program, number: ProgramNumber) {
        if let Some(state) = self.state_mut(program) {
            state.number = None;
            state.was_awaited = false;
        }
        if let Some(name) = program.name() {
            self.links.reset(name);
        }
        match program {
            Program::Clock => self.clock_has_zone = false,
            Program::Log => self.log_has_kernel_lines = false,
            Program::Pci => {
                self.disk.pci_has_ended(&self.devices);
                self.network.pci_has_ended();
            }
            // A new server knows none of them.
            Program::Files => self.left.clear(),
            Program::Shell(_) => self.left.push(number),
            _ => {}
        }
    }

    /// Takes back what shells have left at `files`. `init` asks `files` only when the driver of
    /// the disk runs or is given up. So the two never wait for each other. If somebody has ended,
    /// the shells stay noted until that one runs again.
    fn take_back_admissions(&mut self) {
        if self.left.is_empty() {
            return;
        }
        if !self.has_everybody() {
            return;
        }
        let left = core::mem::take(&mut self.left);
        if self.number(Program::Files).is_some()
            && let Ok(link) = self.link(Program::Files)
        {
            for number in left {
                let _ = link.take_back(number);
            }
        }
    }

    /// Stops everybody who needs this program, the last ones first.
    fn stop_dependents(&mut self, ended: Program) {
        // Nobody depends on a later one, so one round finds also those who depend on others.
        let mut gone = Vec::from([ended]);
        for program in Program::ALL {
            if gone.iter().any(|other| self.needs(program, *other)) {
                gone.push(program);
            }
        }
        for program in gone.into_iter().skip(1).rev() {
            let Some(number) = self.number(program) else {
                continue;
            };
            self.stop(number);
            self.forget(program, number);
            let (name, ended) = (self.name_of(program), self.name_of(ended));
            self.note(&format!("{name} was stopped, because it needs {ended}"));
        }
    }

    /// Stops a program with all that it has started, and fetches its result, so that its
    /// memory is free again.
    fn stop(&self, number: ProgramNumber) {
        // It fails if the program has ended by itself in the meantime. Then its result is
        // waiting all the same.
        let _ = self.root.stop(number);
        let _ = self.root.wait(number);
    }

    /// Counts a crash, and gives up a program that crashes too often.
    fn count_crash(&mut self, program: Program) {
        let now = self.system.milliseconds();
        let Some(state) = self.state_mut(program) else {
            return;
        };
        let is_too_often = state.crashes.add(now);
        if program == Program::Files && self.files.has_disk {
            if !self.files.is_prepared {
                self.files.early_crashes = self.files.early_crashes.saturating_add(1);
            }
            if is_too_often || self.files.early_crashes >= EARLY_CRASHES {
                // Without the disk, it gets as many tries as any other program.
                self.files.stays_in_ram = true;
                if let Some(state) = self.state_mut(program) {
                    state.crashes = Crashes::default();
                }
                self.note("ERROR the disk makes files crash, so files are in RAM and will be lost");
                return;
            }
        }
        if is_too_often && let Some(state) = self.state_mut(program) {
            state.is_given_up = true;
            let name = self.name_of(program);
            self.note(&format!(
                "ERROR {name} crashes too often, and is not started again"
            ));
        }
    }

    /// Starts every program that does not run and could. Returns whether one has failed, or must
    /// wait for the next round.
    fn start_all(&mut self) -> bool {
        let mut has_postponed = false;
        for program in Program::ALL {
            if program.waits_for_settings() && self.user.is_none() {
                // `files` is given up, or it would have run by now.
                self.user = Some(User::default());
            }
            if matches!(program, Program::Shell(_)) {
                self.take_back_admissions();
            }
            if self.has_lost {
                // It comes first. Without `disk`, for example, nobody may ask `files`.
                return true;
            }
            if program == Program::Files
                && self.number(program).is_some()
                && !self.files.is_prepared
                && !self.prepare_files()
            {
                return true;
            }
            // This comes after the drivers for USB, because `stick-disk` waits for them.
            if program == Program::Files && self.disk.stick.is_looking() && !self.await_stick() {
                return true;
            }
            let is_wanted = self
                .state(program)
                .is_some_and(|state| state.number.is_none() && !state.is_given_up);
            if !is_wanted || self.lacks_a_server(program) {
                continue;
            }
            if self.postpones(program) {
                has_postponed = true;
                continue;
            }
            let mut servers = Program::ALL.to_vec();
            servers.retain(|other| program.waits_for(*other));
            if !self.await_all(&servers) {
                return true;
            }
            let result = match program {
                Program::Disk => self.start_disk(),
                Program::Stick => self.start_stick(),
                Program::Usb(number) => self.start_usb(number),
                Program::Random | Program::Net => self.start_for_network(program),
                Program::VirtioNet => self.start_card_driver(),
                _ => self.start(program),
            };
            if let Err(problem) = result {
                let name = self.name_of(program);
                self.note(&format!("ERROR cannot start {name}: {problem}"));
                // If one of its servers has ended, that is the reason, and no crash of this one.
                self.look_who_has_ended();
                if !self.lacks_a_server(program) {
                    self.count_crash(program);
                }
                return true;
            }
            let is_ready = match program {
                // `start_disk` has waited for it. `files` can also do without.
                Program::Disk => self.is_still_there(program) || self.is_given_up(program),
                Program::Files => self.prepare_files(),
                // The lines of the kernel come before anything else starts.
                Program::Log => self.await_all(&[Program::Log]),
                _ => true,
            };
            if !is_ready {
                return true;
            }
        }
        // Everything else runs, so the next round can take its time for these.
        self.disk.is_stick_first = false;
        has_postponed
    }

    /// Returns whether a program cannot start, because one that it needs does not run. If `pipes`
    /// is given up, a shell can do without.
    fn lacks_a_server(&self, program: Program) -> bool {
        let mut others = Program::ALL.into_iter();
        others.any(|other| {
            let goes_without = other == Program::Pipes && self.is_given_up(other);
            program.needs(other) && self.number(other).is_none() && !goes_without
        })
    }

    /// Looks who has ended, and returns whether this program still runs.
    fn is_still_there(&mut self, program: Program) -> bool {
        self.look_who_has_ended();
        self.number(program).is_some()
    }

    /// Returns whether `init` does not start this program any more.
    fn is_given_up(&self, program: Program) -> bool {
        self.state(program).is_some_and(|state| state.is_given_up)
    }

    /// Starts one program. After an error, nothing is left of it.
    fn start(&mut self, program: Program) -> Result<(), Problem> {
        if program == Program::Files {
            self.files.has_disk = !self.files.stays_in_ram && self.number(Program::Disk).is_some();
            self.files.has_answered = false;
            self.files.has_tools = false;
            self.files.is_prepared = false;
        }
        let settings = self.settings(program)?;
        let number = self.launch(program, &settings)?;
        // Only a program that runs can be watched. If it has ended already, this fails.
        if let Err(failure) = self.root.watch(number) {
            self.stop(number);
            self.forget(program, number);
            return Err(failure.into());
        }
        if let Some(state) = self.state_mut(program) {
            state.number = Some(number);
        }
        Ok(())
    }

    /// Lets a new program begin, with these settings on its start page. After an error, nothing
    /// is left of it.
    fn launch(&mut self, program: Program, settings: &[String]) -> Result<ProgramNumber, Problem> {
        let own_file = self.file_of(program);
        let file = self.archive.file(own_file).ok_or(Problem::NoFile)?;
        let mut services = Vec::new();
        let mut add = |name, permission| services.push((name, permission));
        match program {
            Program::Disk => self.disk.driver().services(add),
            Program::Usb(number) => {
                program.services(&mut add);
                if self.usb.asks_stick_disk(number)
                    && let Some(name) = Name::new(usb_devices::DISKS_SERVICE)
                {
                    add(name, Permission::Connect);
                }
            }
            _ => program.services(add),
        }
        let pages = self.pages(program);
        let loaded = self.root.load(
            file,
            &Settings {
                limit: Limit::new(pages).ok_or(Failure::Malformed)?,
                priority: Priority::new(self.priority(program)).ok_or(Failure::Malformed)?,
                avx512: false,
                services: &services,
            },
        )?;
        let number = loaded.program;
        let result = self.prepare(program, number).and_then(|streams| {
            let words = settings.iter().map(String::as_str);
            // Only `prepare` has found this out.
            let is_virtio = own_file == Driver::Virtio.file() || program == Program::VirtioNet;
            let is_limited = is_virtio && self.devices.is_limited();
            let limited = is_limited.then_some("limited=yes");
            let words = [own_file].into_iter().chain(words).chain(limited);
            let argument = match program {
                // It expects no start page.
                Program::Stick => 0,
                _ => self.root.give_words(&loaded, &streams, words)?,
            };
            self.root.begin(number, loaded.start, argument)
        });
        if let Err(failure) = result {
            self.stop(number);
            self.forget(program, number);
            return Err(failure.into());
        }
        Ok(number)
    }

    /// Returns how many Pages a program gets.
    fn pages(&self, program: Program) -> u64 {
        let entry = self.resources(program);
        let pages = entry.map_or(0, |entry| {
            self.resources
                .pages(entry, |name| self.is_memory_set_aside(name))
        });
        match program {
            Program::Usb(_) => self.part_of_usb(pages).min(MOST_USB_PAGES),
            _ => pages.max(LEAST_PAGES),
        }
    }

    /// Returns whether the memory of the programs with this name in the settings stays free for them.
    /// That is not so if they belong to a device that Hyle does not use.
    ///
    /// The answer does not change any more when `files` starts, the first one that gets a share. If
    /// `pci` could not say by then which devices there are, they count as there.
    fn is_memory_set_aside(&self, name: &str) -> bool {
        let is_one = |program: &Program| program.file() == name;
        let has_devices = self.screen.is_some() && self.pci_area.is_some();
        let is_known = self.usb.is_known();
        if [Program::Stick, Program::Usb(UsbNumber::FIRST)]
            .iter()
            .any(is_one)
        {
            let is_used = if is_known {
                self.usb.count() > 0
            } else {
                self.can_use_usb()
            };
            has_devices && is_used
        } else if [Program::Random, Program::Net, Program::VirtioNet]
            .iter()
            .any(is_one)
        {
            let has_card = if is_known {
                self.network.has_card()
            } else {
                has_devices && self.uses_network && self.missing_network_file().is_none()
            };
            self.screen.is_some() && self.network_programs(has_card).iter().any(is_one)
        } else {
            true
        }
    }

    /// Returns how much of the processor's time a program gets, in thousandths. Without a USB
    /// controller, the shells share the part of its driver, and that of `stick`. They also share those
    /// of the programs for the network that do not run.
    fn time(&self, program: Program) -> Option<u64> {
        let time = self.resources(program)?.time?;
        Some(match program {
            Program::Usb(_) => self.part_of_usb(time),
            Program::Shell(_) => {
                let part_of = |programs: &[Program]| {
                    let times = programs.iter();
                    let times = times.filter_map(|one| self.resources(*one)?.time);
                    times.sum::<u64>() / SHELLS
                };
                let mut time = time;
                if self.usb.count() == 0 {
                    let programs = [Program::Stick, Program::Usb(UsbNumber::FIRST)];
                    time = time.saturating_add(part_of(&programs));
                }
                let missing: Vec<_> = self.missing_network_programs().collect();
                time.saturating_add(part_of(&missing))
            }
            _ => time,
        })
    }

    /// Returns what each driver of a USB controller gets of something that all of them share.
    fn part_of_usb(&self, all: u64) -> u64 {
        let count = u64::try_from(self.usb.count()).ok();
        count.and_then(|count| all.checked_div(count)).unwrap_or(0)
    }

    /// Returns the interrupts of a program.
    fn interrupts(&self, program: Program) -> Vec<u64> {
        if self.is_stick_disk(program) {
            // `disk.interrupts` is for the driver of a device.
            return Vec::new();
        }
        let entry = self.resources(program);
        let numbers = entry
            .into_iter()
            .flat_map(|entry| entry.interrupts.numbers());
        match program {
            // Each controller has the one at its position.
            Program::Usb(number) => numbers.skip(number.index()).take(1).collect(),
            _ => numbers.collect(),
        }
    }

    /// Returns whether the archive has files for `/usr`.
    fn has_unix_files(&self) -> bool {
        let mut entries = self.archive.entries();
        entries.any(|(name, _)| name.starts_with(UNIX))
    }

    /// Returns how the file server uses its memory. This stays the same while it runs.
    fn room_for_files(&self) -> Room {
        let pages = self.pages(Program::Files);
        let for_disk = if self.files.has_disk { DISK_PAGES } else { 0 };
        let own = FILES_OWN_PAGES + for_disk + pages / 64;
        let left = pages.saturating_sub(own);
        let left = left.saturating_sub(pages_for(&self.archive, TOOLS));
        let unix = pages_for(&self.archive, UNIX);
        // The others need a few Pages in any case.
        let has_unix = unix > 0 && unix.saturating_add(LEAST_FILES) < left;
        let left = left.saturating_sub(if has_unix { unix } else { 0 });
        let tmp = (left / TMP_PART).clamp(1, MOST_TMP);
        Room {
            limit: left.saturating_sub(tmp).max(LEAST_FILES),
            tmp,
            has_unix,
        }
    }

    /// Returns the settings on the start page of a program.
    fn settings(&self, program: Program) -> Result<Vec<String>, Failure> {
        let user = |choose: fn(&User) -> &Vec<String>| {
            let words = self.user.as_ref().map(choose);
            words.cloned().unwrap_or_default()
        };
        Ok(match program {
            Program::Log
            | Program::Clock
            | Program::Stick
            | Program::Pipes
            | Program::Random
            | Program::Net => Vec::new(),
            Program::VirtioNet => {
                let interrupts = self.interrupts(program).into_iter().take(1);
                interrupts
                    .map(|number| format!("interrupt={number}"))
                    .collect()
            }
            Program::Power => {
                let Some(power_off) = self.power_off else {
                    return Ok(Vec::new());
                };
                let [first, second, command, _] = power_off.words();
                Vec::from([
                    format!("off_a={first}"),
                    format!("off_b={second}"),
                    format!("command={command}"),
                ])
            }
            Program::Pci => {
                let [address, first, count, _] = self.pci_area.ok_or(Error::NotFound)?.words();
                Vec::from([format!("area={address},{first},{count}")])
            }
            Program::Disk if self.is_stick_disk(program) => self.stick_disk_settings(),
            Program::Disk => {
                let interrupts = self.interrupts(program).into_iter().take(1);
                let first = interrupts.map(|number| format!("interrupt={number}"));
                let partition = self.disk.setting().map(String::from);
                first.chain(partition).collect()
            }
            Program::Usb(number) => {
                let interrupts = self.interrupts(program).into_iter();
                let interrupt = interrupts.map(|number| format!("interrupt={number}"));
                // Without the last one, a driver never asks `stick-disk`.
                let disks = self.usb.asks_stick_disk(number);
                let disks = disks.then(|| String::from("disks=yes"));
                let number = format!("number={}", number.get());
                let words = [number].into_iter().chain(interrupt);
                words.chain(disks).collect()
            }
            Program::Files => {
                let Room { limit, tmp, .. } = self.room_for_files();
                let disk = if self.files.has_disk { "yes" } else { "no" };
                Vec::from([
                    format!("limit={limit}"),
                    format!("disk={disk}"),
                    format!("tmp={tmp}"),
                ])
            }
            Program::Keyboard => user(|user| &user.keyboard),
            Program::Screen => {
                let [a, b, c, d] = self.screen.ok_or(Error::NotFound)?.words();
                let mut words = Vec::from([format!("screen={a},{b},{c},{d}")]);
                words.extend(user(|user| &user.screen));
                words
            }
            Program::Terminal(terminal) => Vec::from([format!("number={}", terminal.get())]),
            Program::Shell(_) => user(|user| &user.shell),
        })
    }

    /// Gives a new program its name, its device and everything that servers must know about it.
    /// Returns its streams.
    fn prepare(&mut self, program: Program, number: ProgramNumber) -> Result<Streams, Failure> {
        let root = self.root;
        if let Some(name) = Name::new(&self.name_of(program)) {
            root.set_name(number, name)?;
        }
        // Each program that had this share before is cleaned up, because `init` always waits
        // for its end. So the time is free again.
        if let Some(time) = self.time(program) {
            root.give_share(number, Amount::new(time).ok_or(Failure::Malformed)?)?;
        }
        let ports = self.resources(program).and_then(|entry| entry.ports);
        // `disk.ports` is for the driver of a device too.
        if let Some(ports) = ports.filter(|_| !self.is_stick_disk(program)) {
            let range = PortRange::new(ports.first(), ports.count());
            root.give_ports(number, range.ok_or(Failure::Malformed)?)?;
        }
        for interrupt in self.interrupts(program) {
            let interrupt = Interrupt::new(interrupt).ok_or(Failure::Malformed)?;
            root.give_interrupt(number, interrupt)?;
        }
        match program {
            Program::Pci => {
                let area = self.pci_area.ok_or(Error::NotFound)?;
                let pages = u64::from(area.bus_count).saturating_mul(BUS_PAGES);
                let range = DeviceRange::new(area.address, pages);
                root.give_memory(number, range.ok_or(Failure::Malformed)?)?;
            }
            Program::Disk if self.is_stick_disk(program) => {}
            Program::Disk => self.hand_over_disk(number)?,
            Program::Usb(controller) => self.hand_over_controller(controller, number)?,
            Program::VirtioNet => self.hand_over_card(number)?,
            Program::Power => {
                let ranges = self.power_off.into_iter().flat_map(PowerOff::ports);
                for ports in ranges {
                    root.give_more_ports(number, ports)?;
                }
            }
            Program::Screen => {
                let memory = self.screen.and_then(|screen| screen.memory());
                root.give_memory(number, memory.ok_or(Error::NotFound)?)?;
            }
            Program::Terminal(terminal) => {
                let request = screen::Request::Give {
                    terminal,
                    program: number,
                };
                self.link(Program::Screen)?.ask(&request)?;
            }
            Program::Shell(terminal) => return self.prepare_shell(terminal, number),
            _ => {}
        }
        Ok(Streams::default())
    }

    /// Lets a shell control its terminal, see all files, look at other programs, and start programs
    /// that can copy themselves.
    fn prepare_shell(
        &self,
        terminal: TerminalNumber,
        number: ProgramNumber,
    ) -> Result<Streams, Failure> {
        self.root.allow_inspect(number)?;
        self.root.allow_copies(number)?;
        let server = Program::Terminal(terminal);
        Terminal::new(self.link(server)?).control(number)?;
        let files = Files::new(self.link(Program::Files)?);
        let result = files.let_into(number, TOP, self.home, Rights::ReadWrite);
        // The folder can have gone since, or the disk does not work any more.
        if self.home != TOP && matches!(result, Err(Failure::Error(_))) {
            files.let_into(number, TOP, TOP, Rights::ReadWrite)?;
        } else {
            result?;
        }
        let service = server.name().ok_or(Failure::Malformed)?;
        let stream = |number: u64| {
            Some(Stream {
                service,
                number: number.try_into().ok()?,
            })
        };
        Ok(Streams {
            stdin: stream(INPUT),
            stdout: stream(OUTPUT),
            stderr: stream(OUTPUT),
        })
    }

    /// Waits for `files`, fills `/bin` and `/usr`, and reads the settings of the user. Returns `false` if any
    /// program has ended meanwhile.
    ///
    /// Without its driver, `files` can say nothing about the disk. So what `init` has learned then
    /// does not count. If `files` still runs, the next round asks it again.
    fn prepare_files(&mut self) -> bool {
        if !self.files.has_tools {
            if !self.wait_for_files() {
                return false;
            }
            self.fill_folders();
            self.files.has_tools = true;
            if !self.has_everybody() {
                return false;
            }
        }
        let home = if self.has_home() { HOME } else { TOP };
        if !self.has_everybody() {
            return false;
        }
        self.home = home;
        if self.user.is_none()
            && let Ok(link) = self.link(Program::Files)
        {
            let (user, mistakes) = User::read(Files::new(link));
            if !self.has_everybody() {
                return false;
            }
            self.user = Some(user);
            self.note_all(&mistakes);
        }
        self.files.is_prepared = true;
        self.files.early_crashes = 0;
        true
    }

    /// Looks who has ended, and returns whether that is nobody since the start of this round.
    fn has_everybody(&mut self) -> bool {
        self.look_who_has_ended();
        !self.has_lost
    }

    /// Waits until `files` has found its file system, and stops it if that takes too long.
    fn wait_for_files(&mut self) -> bool {
        if !self.wait_for(Program::Files, PATIENCE) {
            if let Some(number) = self.number(Program::Files) {
                self.stop(number);
                self.note("ERROR files does not answer, and was stopped");
                self.count_crash(Program::Files);
                self.forget(Program::Files, number);
            }
            return false;
        }
        // If the driver has ended while `files` was looking, `files` must look again.
        if !self.is_still_there(Program::Files) {
            return false;
        }
        self.files.has_answered = true;
        true
    }

    /// Waits until each of these servers offers its service, if it runs. Returns `false` if any
    /// program has ended meanwhile. Then it must be started again before anything else: without
    /// `disk`, for example, nobody may ask `files`.
    ///
    /// It waits only once for each. If one takes too long, `init` goes on, and what it asks the
    /// server for fails. Otherwise a server that hangs would keep it for minutes.
    fn await_all(&mut self, servers: &[Program]) -> bool {
        for server in servers {
            let is_new = self
                .state(*server)
                .is_some_and(|state| state.number.is_some() && !state.was_awaited);
            if !is_new {
                continue;
            }
            if !self.wait_for(*server, PATIENCE) {
                if self.number(*server).is_none() {
                    return false;
                }
                let name = self.name_of(*server);
                self.note(&format!("ERROR {name} does not answer"));
            } else if *server == Program::Log {
                self.write_kernel_lines();
            }
            if let Some(state) = self.state_mut(*server) {
                state.was_awaited = true;
            }
        }
        self.has_everybody()
    }

    /// Waits until a server offers its service, for so many thousandths of a second at most.
    /// Returns `false` if it ends before that, or takes too long.
    fn wait_for(&mut self, program: Program, patience: u64) -> bool {
        self.wait_until(program, patience, |init| init.answers(program))
    }

    /// Does the same until `is_ready` says so.
    fn wait_until(
        &mut self,
        program: Program,
        patience: u64,
        is_ready: impl Fn(&Self) -> bool,
    ) -> bool {
        let priority = self.priority(program);
        self.system.settle(priority);
        let end = self.system.milliseconds().saturating_add(patience);
        loop {
            // This comes first. If the driver of the disk has ended, nobody may ask `files`.
            if !self.is_still_there(program) {
                return false;
            }
            if is_ready(self) {
                return true;
            }
            // By the clock, because a pause can take longer: a program that computes without end
            // leaves `init` only a part of the time.
            if self.system.milliseconds() >= end {
                return false;
            }
            self.system.pause(PAUSE, priority);
        }
    }

    /// Returns whether a server answers.
    fn answers(&self, program: Program) -> bool {
        let Ok(link) = self.link(program) else {
            return false;
        };
        match program {
            Program::Log => link.ask(&log::Request::Describe).is_ok(),
            Program::Clock => link.ask(&clock::Request::Describe).is_ok(),
            Program::Pci => link.ask(&pci::Request::Describe).is_ok(),
            Program::Disk => link.ask(&disk_service::Request::Describe).is_ok(),
            Program::Files => link.ask(&files::Request::Describe).is_ok(),
            Program::Keyboard => link.ask(&keyboard::Request::Describe).is_ok(),
            Program::Screen => link.ask(&screen::Request::Describe).is_ok(),
            Program::Terminal(_) => link.ask(&terminal::Request::Describe).is_ok(),
            // Nobody waits for these.
            Program::Stick
            | Program::Usb(_)
            | Program::Pipes
            | Program::Power
            | Program::Shell(_)
            | Program::Random
            | Program::Net
            | Program::VirtioNet => false,
        }
    }

    /// Returns whether there is a folder for the user, and makes one if there is not.
    fn has_home(&self) -> bool {
        let Ok(link) = self.link(Program::Files) else {
            return false;
        };
        let files = Files::new(link);
        match files.look_up(HOME) {
            Ok(found) => found.kind == EntryKind::Folder,
            Err(Failure::Error(Error::NotFound)) => files.make_folder(HOME).is_ok(),
            // Then nobody knows what is there.
            Err(_) => false,
        }
    }

    /// Tells the clock server the time zone of the user, if it does not know it yet.
    fn set_zone(&mut self) {
        let Some(zone) = self.user.as_ref().map(|user| user.zone) else {
            return;
        };
        if self.clock_has_zone || self.number(Program::Clock).is_none() {
            return;
        }
        let request = clock::Request::SetZone(zone);
        let result = self
            .link(Program::Clock)
            .and_then(|link| link.ask(&request));
        // If the server has ended, `next_gone` will name it, and the next one is told.
        self.clock_has_zone = true;
        if let Err(failure) = result
            && !matches!(failure, Failure::Error(Error::Gone | Error::NotFound))
        {
            self.note(&format!(
                "ERROR clock does not take the time zone: {failure:?}"
            ));
        }
    }

    /// Puts the tools into `/bin`, and the files of Unix programs into `/usr`. If one does not fit
    /// into `/bin`, the others can still work. Half of `/usr` would only be confusing.
    fn fill_folders(&mut self) {
        self.fill_folder(TOOLS);
        if !self.has_unix_files() {
            return;
        }
        if self.room_for_files().has_unix {
            self.fill_folder(UNIX);
        } else {
            self.note("ERROR there is no /usr, because there is not enough RAM for its files");
        }
    }

    /// Puts everything with this start of its name into the folder with this name.
    fn fill_folder(&mut self, start: &str) {
        let mut last = "";
        for (name, contents) in self.archive.entries() {
            if !name.starts_with(start) {
                continue;
            }
            if let Err(failure) = self.add_file(last, name, contents) {
                self.note(&format!("ERROR cannot make /{name}: {failure:?}"));
            }
            last = name;
        }
    }

    /// Makes one file or link from the archive, and the folders on the way there. `last` is the name
    /// of the one before.
    fn add_file(&self, last: &str, name: &str, contents: Contents<'_>) -> Result<(), Failure> {
        let files = Files::new(self.link(Program::Files)?);
        for folder in new_folders(last, name) {
            match files.make_folder(&format!("/{folder}")) {
                // `/bin` is there from the start.
                Ok(()) | Err(Failure::Error(Error::AlreadyExists)) => {}
                Err(failure) => return Err(failure),
            }
        }
        let path = format!("/{name}");
        let bytes = match contents {
            Contents::File(bytes) => bytes,
            Contents::Link(target) => return files.make_link(target, &path),
        };
        let how = How::Write {
            also_read: false,
            append: false,
            create: Create::MustBeNew,
            empty: false,
        };
        let stream = files.open(&path, how)?.stream;
        let result = stream.write(bytes);
        stream.close()?;
        result
    }

    /// Returns the connection to a server.
    fn link(&self, program: Program) -> Result<&runtime::links::Link<C>, Failure> {
        self.links.get(program.name().ok_or(Failure::Malformed)?)
    }
}

/// Returns the number of the disk from which Hyle has started, or `None` if nobody knows it. The
/// first byte of each word is the lowest one.
fn boot_disk([first, second]: [u64; 2]) -> Option<Id> {
    let bytes = u128::from(second) << 64 | u128::from(first);
    (bytes != 0).then(|| Id::from_bytes(bytes.to_le_bytes()))
}

/// Returns whether an ending counts as a crash. No server is meant to end. A shell ends if
/// somebody wants that.
fn is_crash(program: Program, ending: Ending) -> bool {
    match (program, ending) {
        (_, Ending::Stopped) => false,
        (Program::Shell(_), Ending::Exited { code }) => FAILED.contains(&code),
        _ => true,
    }
}

/// Says how a program has ended.
fn describe(ending: Ending) -> String {
    match ending {
        Ending::Exited { code } => format!("ended with {code}"),
        Ending::Stopped => String::from("been stopped"),
        Ending::Signalled(signal) => format!("been ended by the signal {}", signal.get()),
        Ending::Crashed(crash) => {
            let place = crash.instruction();
            let fault = crash.fault();
            match crash.address() {
                Some(address) => {
                    format!("crashed at {place:#x}: it may not use the address {address:#x}")
                }
                None => format!("crashed at {place:#x} with the fault {fault}"),
            }
        }
    }
}
