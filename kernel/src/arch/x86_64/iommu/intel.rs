//! The IOMMUs of Intel: their registers, what they read and write in RAM, and waiting for
//! them.
//!
//! [`kcore::iommu::intel`] decides what to write, and in which order. This module writes it.
//! The numbers of the registers come from section 11.4 of Intel's manual about IOMMUs
//! (D51397, revision 5.20). `docs/design/iommu.md` explains the steps.

use core::sync::atomic::{AtomicU32, Ordering, fence};

use kcore::addr::{PhysAddr, SizeBits};
use kcore::boot::Block;
use kcore::iommu::intel::{self, Abilities, Addresses, FirstInterrupts, Needs, Round, Step};
use kcore::iommu::reports::Reports;
use kcore::iommu::{IommuWork, MAX_UNITS};

use super::{FIRST_MESSAGE, Failure, address_of_registers, at, wait_until, write_at_once};
use crate::arch::x86_64::clock::KernelClock;
use crate::arch::x86_64::cpu;
use crate::arch::x86_64::paging::PAGE;
use crate::arch::x86_64::serial::report;

/// How much RAM each IOMMU needs for itself: a page for commands, and one for the counter.
pub const OWN_RAM: SizeBits = SizeBits::new(13).unwrap();

/// Where the counter lies in that RAM. The commands come before it.
const COUNTER: u64 = PAGE;

/// A register of 32 bits, by its distance from the first one.
#[derive(Clone, Copy)]
#[repr(u64)]
enum Short {
    /// Switches parts of the IOMMU on and off (`GCMD`).
    Command = 0x18,
    /// Which of them are on (`GSTS`).
    State = 0x1c,
    /// What went wrong (`FSTS`).
    Faults = 0x34,
    /// Whether the regions of the firmware are protected (`PMEN`).
    Protection = 0x64,
}

/// A register of 64 bits, by its distance from the first one.
#[derive(Clone, Copy)]
#[repr(u64)]
enum Long {
    /// What the IOMMU can do (`CAP`).
    Basic = 0x08,
    /// The rest of it (`ECAP`).
    Extended = 0x10,
    /// Where the root table is (`RTADDR`).
    Root = 0x20,
    /// An older way to forget the entries of devices (`CCMD`).
    ForgetDevices = 0x28,
    /// The command that the IOMMU reads next, by its distance from the first (`IQH`).
    CommandHead = 0x80,
    /// The place for the next command (`IQT`).
    CommandTail = 0x88,
    /// Where the list of commands is (`IQA`).
    Commands = 0x90,
    /// Where the table of interrupts is (`IRTA`).
    Interrupts = 0xb8,
}

/// A part of the IOMMU, by its bit in [`Short::Command`] and [`Short::State`] (sections
/// 11.4.4.1 and 11.4.4.2).
#[derive(Clone, Copy)]
#[repr(u32)]
enum Switch {
    /// It limits which RAM devices reach (`TE`).
    Memory = 1 << 31,
    /// It uses the root table that [`Long::Root`] names from now on (`SRTP`).
    NewRoot = 1 << 30,
    /// It reads commands from the list (`QIE`).
    Commands = 1 << 26,
    /// It limits interrupts (`IRE`).
    Interrupts = 1 << 25,
    /// It uses the table that [`Long::Interrupts`] names from now on (`SIRTP`).
    NewInterrupts = 1 << 24,
    /// It lets interrupts in the old format pass (`CFI`).
    OldInterrupts = 1 << 23,
}

/// The bits of [`Short::State`] that must be written back with every command. The others ask
/// for something that happens once (section 11.4.4.1).
const LASTING: u32 = 0x96ff_ffff;

/// The bit of [`Long::ForgetDevices`] and of the similar register for translations that says
/// that the IOMMU is still busy (`ICC`, `IVT`).
const IS_BUSY: u64 = 1 << 63;

/// The bit of [`Short::Faults`] that says that reports were lost, because all registers for
/// them were full (`PFO`). Writing 1 clears it.
const IS_FULL: u32 = 1;

/// The one that says that there is a report (`PPF`).
const HAS_REPORT: u32 = 1 << 1;

/// The bits that say that a command was wrong or had no answer (`IQE`, `ICE`, `ITE`). As long
/// as one is set, the IOMMU carries out no more commands. Writing 1 clears them.
const HAS_STOPPED: u32 = 1 << 4 | 1 << 5 | 1 << 6;

/// The bit of [`Short::Protection`] that switches the protection on (`EPM`), and the one that
/// says that it is on (`PRS`).
const PROTECTS: u32 = 1 << 31;
/// See [`PROTECTS`].
const IS_PROTECTING: u32 = 1;

/// The registers of one IOMMU.
#[derive(Clone, Copy)]
pub struct Registers {
    /// Where the first one is mapped.
    start: u64,
    /// How many bytes of them are mapped.
    len: u64,
}

impl Registers {
    /// Names the registers of IOMMU number `index`.
    ///
    /// # Safety
    /// Whenever another function gets this value, `len` bytes must be mapped at
    /// [`address_of_registers`], uncached and writable, which is at least a page. Nothing
    /// else may use them.
    pub const unsafe fn new(index: usize, len: u64) -> Self {
        Self {
            start: address_of_registers(index),
            len,
        }
    }

    /// Reads 8 bytes.
    ///
    /// # Panics
    /// If they are not all mapped, which would be a mistake of the kernel.
    fn read_at(self, distance: u64) -> u64 {
        assert!(distance + 8 <= self.len, "no register at {distance:#x}");
        let address = (self.start + distance) as *const u64;
        // SAFETY: `new` was promised that the registers are mapped here. Reading them has no
        // side effect.
        unsafe { address.read_volatile() }
    }

    /// Reads a register of 64 bits.
    fn read(self, register: Long) -> u64 {
        self.read_at(register as u64)
    }

    /// Writes a register of 64 bits.
    fn write(self, register: Long, value: u64) {
        let address = (self.start + register as u64) as *mut u64;
        // SAFETY: all registers in `Long` lie in the first page, which `new` was promised to
        // be mapped. The IOMMU itself writes only to the RAM whose address it gets in a
        // command, and `Iommus::start` was promised that this RAM belongs to it.
        unsafe { address.write_volatile(value) };
    }

    /// Reads a register of 32 bits.
    fn read_short(self, register: Short) -> u32 {
        let address = (self.start + register as u64) as *const u32;
        // SAFETY: as in `write`. Reading has no side effect.
        unsafe { address.read_volatile() }
    }

    /// Writes a register of 32 bits.
    fn write_short(self, register: Short, value: u32) {
        let address = (self.start + register as u64) as *mut u32;
        // SAFETY: as in `write`.
        unsafe { address.write_volatile(value) };
    }

    /// Returns what the IOMMU can do.
    fn abilities(self) -> Abilities {
        Abilities::new(self.read(Long::Basic), self.read(Long::Extended))
    }

    /// Reports whether a part is on.
    fn is_on(self, part: Switch) -> bool {
        self.read_short(Short::State) & part as u32 != 0
    }

    /// Gives one command to switch something, and waits until the IOMMU has done it. Only one
    /// may change at a time.
    ///
    /// # Errors
    /// `NoAnswer` if that takes too long.
    fn switch(self, part: Switch, on: bool, clock: &mut KernelClock) -> Result<(), Failure> {
        let others = self.read_short(Short::State) & LASTING & !(part as u32);
        let wanted = if on { part as u32 } else { 0 };
        // The IOMMU must find everything that was written before this.
        fence(Ordering::SeqCst);
        self.write_short(Short::Command, others | wanted);
        self.wait_for(clock, || self.is_on(part) == on)
    }

    /// Waits until something is true.
    ///
    /// # Errors
    /// `NoAnswer` if that takes too long.
    fn wait_for(self, clock: &mut KernelClock, is_true: impl Fn() -> bool) -> Result<(), Failure> {
        if wait_until(clock, is_true) {
            return Ok(());
        }
        let state = u64::from(self.read_short(Short::State));
        let faults = u64::from(self.read_short(Short::Faults));
        Err(Failure::NoAnswer(faults << 32 | state))
    }

    /// Switches everything off that the kernel or the firmware has switched on. Then nothing
    /// limits devices.
    ///
    /// # Errors
    /// `NoAnswer` if the IOMMU does not do that.
    pub fn stop(self, clock: &mut KernelClock) -> Result<(), Failure> {
        self.stop_tables(clock)?;
        self.stop_protection(clock)
    }

    /// Switches off everything that uses tables or commands.
    ///
    /// # Errors
    /// `NoAnswer` if the IOMMU does not do that.
    fn stop_tables(self, clock: &mut KernelClock) -> Result<(), Failure> {
        // Nothing answers at this address.
        if self.read_short(Short::State) == u32::MAX {
            return Err(Failure::NoAnswer(u64::MAX));
        }
        // Commands in registers and in the list must not overlap (section 6.5.2).
        let translations = self.abilities().last_command_register();
        let is_reachable = translations + 8 <= self.len;
        self.wait_for(clock, || {
            let is_busy = is_reachable && self.read_at(translations) & IS_BUSY != 0;
            !is_busy && self.read(Long::ForgetDevices) & IS_BUSY == 0
        })?;
        for part in [Switch::Memory, Switch::Interrupts, Switch::OldInterrupts] {
            if self.is_on(part) {
                self.switch(part, false, clock)?;
            }
        }
        if self.is_on(Switch::Commands) {
            // Otherwise it would never reach the end of the list. This also clears other
            // signs, which nobody needs any more.
            self.write_short(Short::Faults, HAS_STOPPED);
            // The list must be empty before it is switched off (section 6.5.2).
            self.wait_for(clock, || {
                self.read(Long::CommandHead) == self.read(Long::CommandTail)
            })?;
            self.switch(Switch::Commands, false, clock)?;
        }
        Ok(())
    }

    /// Switches off the regions of RAM that the firmware has protected from all devices
    /// (section 11.4.8.1). They would also stop devices that may use this RAM now.
    ///
    /// # Errors
    /// `NoAnswer` if the IOMMU does not do that.
    fn stop_protection(self, clock: &mut KernelClock) -> Result<(), Failure> {
        if !self.abilities().has_protected_regions() {
            return Ok(());
        }
        let found = self.read_short(Short::Protection);
        if found & (PROTECTS | IS_PROTECTING) == 0 {
            return Ok(());
        }
        self.write_short(Short::Protection, found & !PROTECTS);
        self.wait_for(clock, || {
            self.read_short(Short::Protection) & IS_PROTECTING == 0
        })
    }

    /// Reads the register for a report whose number is `index`, and makes room for the next
    /// one if it holds a report.
    fn take_report(self, abilities: Abilities, index: usize) -> Option<[u64; 2]> {
        let distance = abilities.first_report() + index as u64 * 16;
        // The second word says whether the first one is complete.
        let details = self.read_at(distance + 8);
        if details & IS_BUSY == 0 {
            return None;
        }
        let words = [self.read_at(distance), details];
        let highest = (self.start + distance + 12) as *mut u32;
        // SAFETY: `read_at` has checked above that this register is mapped. Writing 1 to its
        // last bit clears that one, and changes nothing else (section 11.4.7.6).
        unsafe { highest.write_volatile(1 << 31) };
        Some(words)
    }
}

/// The RAM that all IOMMUs read.
#[derive(Clone, Copy)]
pub struct SharedRam {
    /// The root table: a page.
    pub root: PhysAddr,
    /// The tables of devices: [`intel::DEVICE_TABLES_SIZE`] bytes at a multiple of 4,096.
    pub devices: PhysAddr,
    /// The table of interrupts: a page.
    pub interrupts: PhysAddr,
}

/// An IOMMU that does not run yet.
#[derive(Clone, Copy)]
pub struct Part {
    /// Its registers.
    pub registers: Registers,
    /// Its own RAM: [`OWN_RAM`] bytes that are all 0.
    pub ram: PhysAddr,
}

/// What the IOMMUs of a computer can do together.
#[derive(Clone, Copy)]
pub struct Team {
    /// For each IOMMU, whether it can force accesses through the processor's caches.
    pub can_force: [bool; MAX_UNITS],
    /// Whether one of them reads its tables past these caches.
    pub reads_past_caches: bool,
}

impl Team {
    /// Asks all IOMMUs what they can do. This changes nothing.
    ///
    /// # Errors
    /// If the kernel cannot use one of them.
    pub fn check(
        parts: &[Option<Part>; MAX_UNITS],
        has_large_entries: bool,
        end_of_areas: u64,
    ) -> Result<Self, Failure> {
        let mut team = Self {
            can_force: [false; MAX_UNITS],
            reads_past_caches: false,
        };
        for (part, can_force) in parts.iter().flatten().zip(&mut team.can_force) {
            let abilities = part.registers.abilities();
            abilities.check(&Needs {
                registers: part.registers.len,
                has_large_entries,
                end_of_areas,
            })?;
            *can_force = abilities.can_force_caches();
            team.reads_past_caches |= !abilities.reads_caches();
        }
        Ok(team)
    }
}

/// An IOMMU that runs.
struct Unit {
    /// Its registers.
    registers: Registers,
    /// What it can do.
    abilities: Abilities,
    /// Its own RAM.
    ram: PhysAddr,
    /// What it has to write into its counter after the last commands.
    count: u32,
    /// The index of the next command. All before it are done whenever a round starts.
    command: usize,
}

impl Unit {
    /// Lets the IOMMU run with new tables.
    ///
    /// # Errors
    /// `NoAnswer` if it does not do what it should, and `Other` if its registers do not keep
    /// what is written.
    fn start(part: &Part, shared: &SharedRam, clock: &mut KernelClock) -> Result<Self, Failure> {
        let Part { registers, ram } = *part;
        registers.stop_tables(clock)?;
        let abilities = registers.abilities();
        // Reports of the time before would look like new ones.
        for index in 0..abilities.reports() {
            registers.take_report(abilities, index);
        }
        registers.write_short(Short::Faults, IS_FULL | HAS_STOPPED);

        let interrupts = intel::interrupts_register(shared.interrupts);
        let settings = [
            (Long::CommandTail, 0),
            (Long::Commands, intel::list_register(ram)),
            (Long::Root, intel::root_register(shared.root)),
            (Long::Interrupts, interrupts),
        ];
        for (register, value) in settings {
            registers.write(register, value);
        }
        let mut unit = Self {
            registers,
            abilities,
            ram,
            count: 0,
            command: 0,
        };
        // Section 11.4.4.1: the IOMMU must have both tables, and have forgotten everything
        // old, before it uses them.
        registers.switch(Switch::Commands, true, clock)?;
        // Not before this, because QEMU returns the old address of the list until then. The
        // list is still empty.
        for (register, value) in settings {
            if registers.read(register) != value {
                return Err(Failure::Other("an IOMMU does not accept its settings"));
            }
        }
        registers.switch(Switch::NewRoot, true, clock)?;
        registers.switch(Switch::NewInterrupts, true, clock)?;
        for command in intel::FORGET_ALL {
            unit.command(command);
        }
        unit.count += 1;
        unit.command(intel::wait(unit.counter(), unit.count));
        unit.send();
        unit.wait(clock)?;
        registers.switch(Switch::Interrupts, true, clock)?;
        registers.switch(Switch::Memory, true, clock)?;
        // Only now, because until here nothing else has limited the devices.
        registers.stop_protection(clock)?;
        Ok(unit)
    }

    /// Returns the physical address of the counter.
    const fn counter(&self) -> PhysAddr {
        PhysAddr::new(self.ram.raw() + COUNTER)
    }

    /// Writes a command into the list. The IOMMU does not read it before [`Unit::send`].
    ///
    /// The IOMMU reads commands through the processor's caches (section 6.5.2).
    fn command(&mut self, command: [u64; 2]) {
        let place = at(self.ram, self.command as u64 * 16).cast::<[u64; 2]>();
        // SAFETY: the place lies in the first page of the RAM for this IOMMU, because the
        // index is below 256. The IOMMU does not read it now: a round has fewer commands than
        // the list has places, and starts only after all before it are done.
        unsafe { place.write_volatile(command) };
        self.command = (self.command + 1) % intel::LIST_LENGTH;
    }

    /// Lets the IOMMU carry out all commands since the last time.
    fn send(&self) {
        // Everything that was written to any table must be in RAM first, and so must the
        // parts of the caches that were written back.
        fence(Ordering::SeqCst);
        self.registers
            .write(Long::CommandTail, self.command as u64 * 16);
    }

    /// Waits until the IOMMU has carried out all commands.
    ///
    /// # Errors
    /// `NoAnswer` if that takes too long.
    fn wait(&self, clock: &mut KernelClock) -> Result<(), Failure> {
        let counter = at(self.counter(), 0).cast::<u32>();
        // SAFETY: the counter lies in the RAM for this IOMMU, at a multiple of 4. Only the
        // IOMMU writes there, in one piece.
        let counter = unsafe { AtomicU32::from_ptr(counter) };
        // `Acquire`, so that nobody uses the RAM of an old mapping before this.
        self.registers
            .wait_for(clock, || counter.load(Ordering::Acquire) == self.count)
    }

    /// Passes on all reports that the IOMMU has written, and makes room for new ones.
    ///
    /// If there are none, this reads one register.
    fn collect(&self, now: u64, reports: &mut Reports) {
        let status = self.registers.read_short(Short::Faults);
        if status & (HAS_REPORT | IS_FULL) == 0 {
            return;
        }
        // The IOMMU fills the registers one after the other, from this one on. Each is read
        // once, so that this ends also if new reports come all the time.
        let first = (status >> 8 & 0xff) as usize;
        let count = self.abilities.reports();
        for distance in 0..count {
            let index = (first + distance) % count;
            let words = self.registers.take_report(self.abilities, index);
            if let Some(report) = words.and_then(intel::read_report) {
                reports.add(now, report);
            }
        }
        if status & IS_FULL != 0 {
            // Until then, the IOMMU writes no more reports. All registers are free now, as
            // section 7.2.1 asks.
            self.registers.write_short(Short::Faults, IS_FULL);
        }
    }
}

/// All IOMMUs of a computer with those of Intel.
pub struct Iommus {
    /// The IOMMUs.
    units: [Option<Unit>; MAX_UNITS],
    /// The tables that they share.
    shared: SharedRam,
    /// Whether one of them reads these past the processor's caches.
    reads_past_caches: bool,
    /// The number of the processor that gets all interrupts.
    processor: u8,
    /// What was blocked, and which of it becomes a line.
    reports: Reports,
}

impl Iommus {
    /// Fills the table of interrupts, switches the IOMMUs on, and waits until each has
    /// answered. If this fails, some of them can run already, and the caller must stop them.
    ///
    /// # Safety
    /// All RAM in `parts`, `shared` and `ram` must be mapped from
    /// [`RAM_START`](crate::boot::RAM_START) on, and belong to the IOMMUs for good. `ram`
    /// must contain all of it. The root table, the tables of devices, and those for areas
    /// must be filled. The CPU must have `clflush` for 64 bytes. `team` must come from
    /// [`Team::check`] for the same parts.
    ///
    /// # Errors
    /// If an IOMMU does not answer.
    pub unsafe fn start(
        parts: &[Option<Part>; MAX_UNITS],
        shared: SharedRam,
        ram: &[Option<Block>],
        team: &Team,
        interrupts: &FirstInterrupts<'_>,
        clock: &mut KernelClock,
    ) -> Result<Self, Failure> {
        for index in 0..intel::INTERRUPTS {
            let place = at(shared.interrupts, u64::from(index) * 16).cast::<[u64; 2]>();
            // SAFETY: the table is a page, with room for 256 entries of 16 bytes. The caller
            // promises that it is mapped, and no IOMMU reads it yet.
            unsafe { place.write_volatile(interrupts.of(index)) };
        }
        if team.reads_past_caches {
            // Everything, also what is all 0. An IOMMU would believe what was there before.
            for block in ram.iter().flatten() {
                for offset in (0..block.len).step_by(cpu::CACHE_LINE) {
                    // SAFETY: the caller promises that this RAM is mapped, and that the CPU
                    // has the instruction.
                    unsafe { cpu::write_back(at(block.start, offset)) };
                }
            }
        }
        let mut iommus = Self {
            units: [const { None }; MAX_UNITS],
            shared,
            reads_past_caches: team.reads_past_caches,
            processor: interrupts.processor,
            reports: Reports::new(clock.ticks_per_second()),
        };
        for (unit, part) in iommus.units.iter_mut().zip(parts.iter().flatten()) {
            *unit = Some(Unit::start(part, &shared, clock)?);
        }
        Ok(iommus)
    }

    /// Does the work of [`Iommus::tell`](super::Iommus::tell).
    ///
    /// # Errors
    /// `NoAnswer`, as there.
    pub fn tell(&mut self, work: &IommuWork, clock: &mut KernelClock) -> Result<(), Failure> {
        let mut is_written = false;
        for unit in self.units.iter_mut().flatten() {
            unit.count = unit.count.wrapping_add(1);
            let addresses = Addresses {
                devices: self.shared.devices,
                interrupts: self.shared.interrupts,
                counter: unit.counter(),
                count: unit.count,
                reads_past_caches: self.reads_past_caches,
                processor: self.processor,
                first_vector: FIRST_MESSAGE,
            };
            for step in Round::new(work, &addresses) {
                match step {
                    Step::Command(command) => unit.command(command),
                    // They all read the same tables.
                    _ if is_written => {}
                    // SAFETY: `Round` names only entries of the two tables, at a multiple of
                    // 16. The kernel uses the IOMMUs only if the CPU has this instruction.
                    Step::Write { at: entry, words } => unsafe {
                        write_at_once(at(entry, 0).cast(), words);
                    },
                    // SAFETY: these are the same entries, and `start` was promised that the
                    // CPU has this instruction.
                    Step::Flush { at: entry } => unsafe { cpu::write_back(at(entry, 0)) },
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
        for unit in self.units.iter().flatten() {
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
