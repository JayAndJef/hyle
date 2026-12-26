//! The IOMMUs of AMD: their registers, what they read and write in RAM, and waiting for
//! them.
//!
//! [`kcore::iommu::amd`] decides what to write, and in which order. This module writes it.
//! The numbers of the registers come from section 3.4 of AMD's manual about IOMMUs (48882,
//! revision 3.10). `docs/design/iommu.md` explains the steps.

use core::arch::asm;
use core::fmt;
use core::hint::spin_loop;
use core::sync::atomic::{AtomicU64, Ordering, fence};

use kcore::acpi::Controllers;
use kcore::addr::{PhysAddr, SizeBits};
use kcore::boot::BootError;
use kcore::iommu::amd::{self, Addresses, Round, Step};
use kcore::iommu::reports::Reports;
use kcore::iommu::{IommuWork, MAX_UNITS, Unusable};

use super::clock::KernelClock;
use super::paging::{MapError, PAGE};
use super::serial::report;
use super::{apic, io_apic};
use crate::boot::RAM_START;

/// Where the kernel maps the registers of the first IOMMU: behind those of the interrupt
/// controllers for devices.
const REGISTERS: u64 = io_apic::REGISTERS + Controllers::MAX as u64 * PAGE;

/// How far the registers of the next IOMMU are from there. It is what each has at least.
pub const REGISTERS_SIZE: u64 = 4 * PAGE;

/// The pages of these registers that the kernel uses, by their distance from the first.
pub const REGISTER_PAGES: [u64; 2] = [0, 2 * PAGE];

/// How much RAM each IOMMU needs for itself: a page for commands, one for reports, and one
/// for the counter. The fourth stays unused.
pub const OWN_RAM: SizeBits = SizeBits::new(14).unwrap();

/// Where the reports lie in that RAM. The commands come before them.
const REPORTS: u64 = PAGE;

/// Where the counter lies in it.
const COUNTER: u64 = 2 * PAGE;

/// A register, by its distance from the first one.
#[derive(Clone, Copy)]
#[repr(u64)]
enum Register {
    /// Where the table of devices is.
    DeviceTable = 0x00,
    /// Where the list of commands is.
    Commands = 0x08,
    /// Where the list of reports is.
    Reports = 0x10,
    /// What is switched on.
    Control = 0x18,
    /// The start of a range that devices would reach without any table.
    ExclusionStart = 0x20,
    /// Its end.
    ExclusionEnd = 0x28,
    /// What the IOMMU can do.
    Features = 0x30,
    /// The command that the IOMMU reads next, by its distance from the first.
    CommandHead = 0x2000,
    /// The place for the next command.
    CommandTail = 0x2008,
    /// The report that the kernel reads next.
    ReportHead = 0x2010,
    /// The place for the next report.
    ReportTail = 0x2018,
    /// What the IOMMU does right now.
    Status = 0x2020,
}

/// The bit of the status that says that reports are lost, because the list was full. Writing
/// 1 clears it.
const IS_FULL: u64 = 1;

/// This bit and two others tell what has happened. The firmware can have left them.
const SIGNS: u64 = IS_FULL | 1 << 1 | 1 << 2;

/// The bit of the status that says that the IOMMU writes reports.
const WRITES_REPORTS: u64 = 1 << 3;

/// The one that says that it reads commands.
const READS_COMMANDS: u64 = 1 << 4;

/// Why the kernel cannot use the IOMMUs.
#[derive(Debug)]
pub enum Failure {
    /// The firmware or the hardware does not offer what the kernel needs.
    Unusable(Unusable),
    /// There is not enough RAM.
    Ram(BootError),
    /// The registers could not be mapped.
    Map(MapError),
    /// An IOMMU did not do what it should. This was its status.
    NoAnswer(u64),
    /// Something else.
    Other(&'static str),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unusable(reason) => write!(f, "{reason}"),
            Self::Ram(reason) => write!(f, "no RAM for the IOMMUs: {reason:?}"),
            Self::Map(reason) => write!(f, "{reason}"),
            Self::NoAnswer(status) => {
                write!(f, "the IOMMU does not answer (status {status:#x})")
            }
            Self::Other(reason) => f.write_str(reason),
        }
    }
}

impl From<Unusable> for Failure {
    fn from(reason: Unusable) -> Self {
        Self::Unusable(reason)
    }
}

impl From<BootError> for Failure {
    fn from(reason: BootError) -> Self {
        Self::Ram(reason)
    }
}

impl From<MapError> for Failure {
    fn from(reason: MapError) -> Self {
        Self::Map(reason)
    }
}

/// The registers of one IOMMU.
#[derive(Clone, Copy)]
pub struct Registers(u64);

impl Registers {
    /// Returns where the registers of IOMMU number `index`, below [`MAX_UNITS`], belong.
    pub const fn address(index: usize) -> u64 {
        REGISTERS + index as u64 * REGISTERS_SIZE
    }

    /// Names the registers of IOMMU number `index`.
    ///
    /// # Safety
    /// Whenever another function gets this value, the [`REGISTER_PAGES`] must be mapped at
    /// [`Registers::address`], uncached and writable. Nothing else may use them.
    pub const unsafe fn new(index: usize) -> Self {
        Self(Self::address(index))
    }

    /// Reads a register.
    fn read(self, register: Register) -> u64 {
        let address = (self.0 + register as u64) as *const u64;
        // SAFETY: `new` was promised that the registers are mapped here. Reading them has no
        // side effect.
        unsafe { address.read_volatile() }
    }

    /// Writes a register.
    fn write(self, register: Register, value: u64) {
        let address = (self.0 + register as u64) as *mut u64;
        // SAFETY: as above. The IOMMU itself writes only to the RAM whose address it gets
        // here, and `Iommus::start` was promised that this RAM belongs to it.
        unsafe { address.write_volatile(value) };
    }

    /// Switches the IOMMU off, unless it is off already. Then nothing limits devices.
    ///
    /// # Errors
    /// `NoAnswer` if it does not stop.
    pub fn stop(self, clock: &mut KernelClock) -> Result<(), Failure> {
        let control = self.read(Register::Control);
        if control & amd::RUNNING == 0 {
            return Ok(());
        }
        self.write(Register::Control, control & !amd::RUNNING);
        let is_still = || self.read(Register::Status) & (WRITES_REPORTS | READS_COMMANDS) == 0;
        if wait_until(clock, is_still) {
            Ok(())
        } else {
            Err(Failure::NoAnswer(self.read(Register::Status)))
        }
    }
}

/// Waits until something is true, but not for long: [`Patience`](kcore::clock::Patience)
/// says when this gives up. Returns whether it is true.
fn wait_until(clock: &mut KernelClock, is_true: impl Fn() -> bool) -> bool {
    let mut patience = clock.patience();
    loop {
        if is_true() {
            return true;
        }
        if clock.is_over(&mut patience) {
            // Something outside the kernel can have held up the CPU since the last look.
            return is_true();
        }
        spin_loop();
    }
}

/// The RAM that all IOMMUs read.
#[derive(Clone, Copy)]
pub struct SharedRam {
    /// The table of devices: [`amd::DEVICE_TABLE_SIZE`] bytes at a multiple of 4,096.
    pub devices: PhysAddr,
    /// The tables of messages, one for each connection.
    pub messages: PhysAddr,
    /// A top page table without any entry.
    pub empty: PhysAddr,
    /// How many different sets of areas for the firmware there are.
    pub areas: u8,
}

/// An IOMMU that does not run yet.
#[derive(Clone, Copy)]
pub struct Part {
    /// Its registers.
    pub registers: Registers,
    /// The settings that the firmware recommends.
    pub flags: u8,
    /// Its own RAM: [`OWN_RAM`] bytes that are all 0.
    pub ram: PhysAddr,
}

/// An IOMMU that runs.
struct Unit {
    /// Its registers.
    registers: Registers,
    /// Its own RAM.
    ram: PhysAddr,
    /// What its control register holds.
    control: u64,
    /// What it has to write into its counter after the last commands.
    count: u64,
    /// The index of the next command. All before it are done whenever a round starts.
    command: usize,
    /// The index of the next report.
    report: usize,
    /// Whether it has stopped writing reports, because the list was full.
    has_stopped: bool,
}

impl Unit {
    /// Lets the IOMMU run with new tables.
    ///
    /// # Errors
    /// `NoAnswer` if it does not stop what the firmware has begun, and `Other` if its
    /// registers do not keep what is written.
    fn start(part: &Part, devices: PhysAddr, clock: &mut KernelClock) -> Result<Self, Failure> {
        let Part {
            registers,
            flags,
            ram,
        } = *part;
        let found = registers.read(Register::Control);
        registers.stop(clock)?;
        registers.write(Register::Status, SIGNS);
        let reports = PhysAddr::new(ram.raw() + REPORTS);
        for (register, value) in [
            (Register::DeviceTable, amd::device_table_register(devices)),
            (Register::Commands, amd::list_register(ram)),
            (Register::Reports, amd::list_register(reports)),
            (Register::CommandHead, 0),
            (Register::CommandTail, 0),
            (Register::ReportHead, 0),
            (Register::ReportTail, 0),
            (Register::ExclusionStart, 0),
            (Register::ExclusionEnd, 0),
        ] {
            registers.write(register, value);
            // The firmware can have locked them, for example to encrypt virtual machines.
            if registers.read(register) != value {
                return Err(Failure::Other("an IOMMU does not accept its settings"));
            }
        }
        let control = amd::control(flags, found);
        // The IOMMU must find everything that was written before this.
        fence(Ordering::SeqCst);
        registers.write(Register::Control, control);
        Ok(Self {
            registers,
            ram,
            control,
            count: 0,
            command: 0,
            report: 0,
            has_stopped: false,
        })
    }

    /// Returns the physical address of the counter.
    const fn counter(&self) -> PhysAddr {
        PhysAddr::new(self.ram.raw() + COUNTER)
    }

    /// Writes a command into the list. The IOMMU does not read it before [`Unit::send`].
    fn command(&mut self, command: [u64; 2]) {
        let place = at(self.ram, self.command as u64 * 16).cast::<[u64; 2]>();
        // SAFETY: the place lies in the first page of the RAM for this IOMMU, because the
        // index is below 256. The IOMMU does not read it now: a round has fewer commands than
        // the list has places, and starts only after all before it are done.
        unsafe { place.write_volatile(command) };
        self.command = (self.command + 1) % amd::LIST_LENGTH;
    }

    /// Lets the IOMMU carry out all commands since the last time.
    fn send(&self) {
        // Everything that was written to any table must be in RAM first.
        fence(Ordering::SeqCst);
        self.registers
            .write(Register::CommandTail, self.command as u64 * 16);
    }

    /// Waits until the IOMMU has carried out all commands.
    ///
    /// # Errors
    /// `NoAnswer` if that takes too long.
    fn wait(&self, clock: &mut KernelClock) -> Result<(), Failure> {
        let counter = at(self.counter(), 0).cast::<u64>();
        // SAFETY: the counter lies in the RAM for this IOMMU, at a multiple of 8. Only the
        // IOMMU writes there, in one piece.
        let counter = unsafe { AtomicU64::from_ptr(counter) };
        // `Acquire`, so that nobody uses the RAM of an old mapping before this.
        if wait_until(clock, || counter.load(Ordering::Acquire) == self.count) {
            Ok(())
        } else {
            Err(Failure::NoAnswer(self.registers.read(Register::Status)))
        }
    }

    /// Passes on all reports that the IOMMU has written, and makes room for new ones.
    ///
    /// If there are none, this only reads RAM. That is enough: the list can only be full if
    /// there are reports that nobody has read, so the next look or the one after it finds
    /// out.
    fn collect(&mut self, now: u64, reports: &mut Reports) {
        if !self.has_stopped && amd::read_report(self.report_at(self.report)).is_none() {
            return;
        }
        // The IOMMU moves this only after it has written a report. It is read once, so that
        // this ends also if new reports come all the time.
        let end = self.registers.read(Register::ReportTail) as usize / 16 % amd::LIST_LENGTH;
        while self.report != end {
            // An empty one would be a mistake of the IOMMU, and must not stop all others.
            if let Some(report) = amd::read_report(self.report_at(self.report)) {
                reports.add(now, report);
            }
            let place = self.report_place(self.report);
            // Otherwise this report would look like a new one in the next round.
            //
            // SAFETY: as in `report_at`. The IOMMU does not write here before the kernel
            // has given the place back.
            unsafe { place.write_volatile([0; 2]) };
            self.report = (self.report + 1) % amd::LIST_LENGTH;
        }
        self.registers
            .write(Register::ReportHead, self.report as u64 * 16);
        // After the place was given back, because the list can have become full until then.
        self.has_stopped = self.registers.read(Register::Status) & IS_FULL != 0;
        if self.has_stopped {
            self.restart_reports();
        }
    }

    /// Lets the IOMMU write reports again, after the list was full (section 2.5.1). If it is
    /// still busy with the last ones, the next look tries this again.
    fn restart_reports(&mut self) {
        let control = Register::Control;
        self.registers
            .write(control, self.control & !amd::REPORTING);
        if self.registers.read(Register::Status) & WRITES_REPORTS != 0 {
            return;
        }
        self.registers.write(Register::Status, IS_FULL);
        self.registers.write(control, self.control);
        self.has_stopped = false;
    }

    /// Returns where a report lies.
    fn report_place(&self, index: usize) -> *mut [u64; 2] {
        at(self.ram, REPORTS + index as u64 * 16).cast()
    }

    /// Reads the two words of a report.
    fn report_at(&self, index: usize) -> [u64; 2] {
        // SAFETY: the place lies in the second page of the RAM for this IOMMU, because the
        // index is below 256. The IOMMU can write there meanwhile, so this is volatile. Two
        // words that do not belong together do no harm: only the first says whether there is
        // a report, and `collect` reads both again after the IOMMU has finished it.
        unsafe { self.report_place(index).read_volatile() }
    }
}

/// All IOMMUs of the computer, which limit what devices reach.
pub struct Iommus {
    /// The IOMMUs.
    units: [Option<Unit>; MAX_UNITS],
    /// The tables that they share.
    shared: SharedRam,
    /// The number of the processor that gets all interrupts.
    processor: u8,
    /// What was blocked, and which of it becomes a line.
    reports: Reports,
}

impl Iommus {
    /// Switches the IOMMUs on, and waits until each has answered. If this fails, some of them
    /// can run already, and the caller must stop them.
    ///
    /// # Safety
    /// All RAM in `parts` and `shared` must be mapped from [`RAM_START`] on, and belong to the
    /// IOMMUs for good. The table of devices must be filled.
    ///
    /// # Errors
    /// If an IOMMU cannot do what the kernel needs, or does not answer.
    pub unsafe fn start(
        parts: &[Option<Part>; MAX_UNITS],
        shared: SharedRam,
        processor: u8,
        clock: &mut KernelClock,
    ) -> Result<Self, Failure> {
        // Before anything is changed.
        for part in parts.iter().flatten() {
            amd::check_features(part.registers.read(Register::Features))?;
        }
        let mut iommus = Self {
            units: [const { None }; MAX_UNITS],
            shared,
            processor,
            reports: Reports::new(clock.ticks_per_second()),
        };
        for (unit, part) in iommus.units.iter_mut().zip(parts.iter().flatten()) {
            *unit = Some(Unit::start(part, shared.devices, clock)?);
        }
        for unit in iommus.units.iter_mut().flatten() {
            unit.command(amd::FORGET_ALL);
            unit.count += 1;
            unit.command(amd::wait(unit.counter(), unit.count));
            unit.send();
            unit.wait(clock)?;
        }
        Ok(iommus)
    }

    /// Tells all IOMMUs what has changed. When this returns, no device can use anything old
    /// any more.
    ///
    /// # Errors
    /// `NoAnswer` if an IOMMU does not answer. The kernel must not go on then, because a
    /// device could still reach RAM that is about to be used for something else.
    pub fn tell(&mut self, work: &IommuWork, clock: &mut KernelClock) -> Result<(), Failure> {
        let mut is_written = false;
        for unit in self.units.iter_mut().flatten() {
            unit.count += 1;
            let addresses = Addresses {
                empty: self.shared.empty,
                messages: self.shared.messages,
                counter: unit.counter(),
                count: unit.count,
                areas: self.shared.areas,
                processor: self.processor,
                first_vector: FIRST_MESSAGE,
            };
            for step in Round::new(work, &addresses) {
                match step {
                    Step::Command(command) => unit.command(command),
                    // They all read the same tables.
                    _ if is_written => {}
                    _ => self.shared.write(step),
                }
            }
            is_written = true;
            unit.send();
        }
        for unit in self.units.iter().flatten() {
            unit.wait(clock)?;
        }
        Ok(())
    }

    /// Looks for reports about what was blocked, and writes at most one line.
    pub fn report(&mut self, now: u64) {
        for unit in self.units.iter_mut().flatten() {
            unit.collect(now, &mut self.reports);
        }
        if let Some(line) = self.reports.next_line(now) {
            report!("{line}");
        }
    }

    /// Returns when the kernel must call [`Iommus::report`] again, if there is something left
    /// to write.
    pub fn next_line_at(&self) -> Option<u64> {
        self.reports.next_line_at()
    }

    /// Returns how many there are.
    pub fn count(&self) -> usize {
        self.units.iter().flatten().count()
    }
}

/// The vector of the first interrupt that is a message, which has the number 128.
const FIRST_MESSAGE: u8 = (apic::FIRST_DEVICE + 128) as u8;

impl SharedRam {
    /// Writes to a table.
    fn write(&self, step: Step) {
        match step {
            Step::Message {
                connection,
                index,
                value,
            } => {
                let table = u64::from(connection) * amd::MESSAGE_TABLE_SIZE;
                let entry = at(self.messages, table + u64::from(index) * 4);
                // SAFETY: there are 64 tables with 64 entries, and `Round` names only
                // connections and indexes below that. The write is one of 4 aligned bytes.
                unsafe { entry.cast::<u32>().write_volatile(value) };
            }
            Step::Memory { place, words } => {
                let entry = at(self.devices, u64::from(place) * 32);
                // SAFETY: every place has an entry, at a multiple of 32. The kernel uses the
                // IOMMUs only if the CPU has this instruction.
                unsafe { write_at_once(entry.cast(), words) };
            }
            Step::Interrupts { place, word } => {
                let entry = at(self.devices, u64::from(place) * 32 + 16);
                // SAFETY: this is the third word of the entry, which has four. The write is one
                // of 8 aligned bytes.
                unsafe { entry.cast::<u64>().write_volatile(word) };
            }
            Step::Command(_) => {}
        }
    }
}

/// Returns where the kernel reaches the byte `offset` behind a physical address.
const fn at(start: PhysAddr, offset: u64) -> *mut u8 {
    (RAM_START + start.raw() + offset) as *mut u8
}

/// Writes 16 bytes so that the IOMMU never sees only half of them. An ordinary write does not
/// promise that for more than 8.
///
/// The function for this instruction in `core` cannot be linked in a debug build: it calls
/// another one that does not exist here.
///
/// # Safety
/// The CPU must have `cmpxchg16b`. `place` must be a multiple of 16, and mapped for writing.
/// Nothing but the caller may write there.
unsafe fn write_at_once(place: *mut [u64; 2], [low, high]: [u64; 2]) {
    // It writes only if `rdx` and `rax` hold what is there already, and otherwise loads that
    // into them. Nobody else writes there, so the second time succeeds.
    //
    // SAFETY: the caller promises that the instruction exists and may write there. It needs
    // `rbx`, which the compiler keeps for itself, so that gets its old value back.
    unsafe {
        asm!(
            "xchg rbx, {low}",
            "2:",
            "lock cmpxchg16b [rdi]",
            "jne 2b",
            "mov rbx, {low}",
            // Not in any register, because that could be `rbx`.
            in("rdi") place,
            low = inout(reg) low => _,
            in("rcx") high,
            inout("rax") 0_u64 => _,
            inout("rdx") 0_u64 => _,
            options(nostack),
        );
    };
}
