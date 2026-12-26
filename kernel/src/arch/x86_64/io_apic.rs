//! The interrupt controllers for devices (I/O APICs).
//!
//! Each one has two registers in memory: the first selects one of many inner
//! registers, and the second reads or writes that one. Each line has an entry of 64
//! bits, in two inner registers. `docs/design/devices.md` explains the steps.

use kcore::acpi::{Controllers, Line};
use kcore::device::Interrupt;
use kcore::iommu::intel;

use super::apic;

/// Where the kernel maps the registers of the first controller. The others follow,
/// one page each.
pub const REGISTERS: u64 = 0xffff_ffff_c000_0000;

/// The size of a page.
const PAGE: u64 = 4096;

/// The inner register that says how many lines there are.
const VERSION: u32 = 1;

/// The number of the last line that the inner registers have room for.
const LAST_LINE: u32 = 119;

/// In the lower half of an entry: what happens at the processor, and the value for
/// an interrupt that the firmware handles itself (SMI).
const DELIVERY: u32 = 0b111 << 8;
/// See [`DELIVERY`].
const FOR_FIRMWARE: u32 = 0b010 << 8;

/// The first inner register of the entry for line 0.
const FIRST_ENTRY: u32 = 0x10;

/// In the lower half of an entry: the line is switched off.
const MASKED: u32 = 1 << 16;
/// The line stays active until the device has been served.
const STAYS_ACTIVE: u32 = 1 << 15;
/// The line is active when it is low.
const ACTIVE_LOW: u32 = 1 << 13;

/// All controllers of the computer.
pub struct IoApics {
    /// Which interrupt has which line.
    wiring: Controllers,
    /// The number of the controller in the processor that gets all interrupts.
    processor: u8,
    /// Whether an IOMMU looks up each interrupt in a table, so that the entries must name one
    /// there.
    names_table: bool,
    /// Whether the firmware uses a line itself.
    has_firmware_lines: bool,
}

impl IoApics {
    /// Switches every line off, and finds out how many there are.
    ///
    /// # Safety
    /// The registers of controller `n` of `wiring` must be mapped, uncached and
    /// writable, in page `n` from [`REGISTERS`] on, for good. Nothing else may use
    /// them.
    ///
    /// # Errors
    /// If the entries cannot name this processor, or a controller claims to have more
    /// lines than there can be.
    pub unsafe fn start(mut wiring: Controllers) -> Result<Self, &'static str> {
        let processor = apic::number()?;
        let mut has_firmware_lines = false;
        let mut index = 0;
        while let Some(base) = registers(&wiring, index) {
            index += 1;
            let version = read(base, VERSION);
            // Nothing answers at this address. Some firmware lists controllers that
            // do not exist. This one keeps 0 lines.
            if version == u32::MAX {
                continue;
            }
            let last = version >> 16 & 0xff;
            if last > LAST_LINE {
                return Err("an I/O APIC has too many lines");
            }
            for pin in 0..=last {
                let entry = FIRST_ENTRY + 2 * pin;
                let found = read(base, entry);
                // Some computers stop working without the firmware's own interrupts.
                if found & DELIVERY == FOR_FIRMWARE {
                    has_firmware_lines |= found & MASKED == 0;
                } else {
                    // As a line that reports changes, because that also clears a
                    // state that the firmware can have left behind.
                    write(base, entry, MASKED);
                }
            }
            wiring.set_lines(index - 1, last as u8 + 1);
        }
        Ok(Self {
            wiring,
            processor,
            names_table: false,
            has_firmware_lines,
        })
    }

    /// Returns which interrupt has which line.
    pub const fn wiring(&self) -> &Controllers {
        &self.wiring
    }

    /// Reports whether the firmware uses a line itself. An IOMMU of Intel would block it.
    pub const fn has_firmware_lines(&self) -> bool {
        self.has_firmware_lines
    }

    /// Lets [`IoApics::connect`] write what an IOMMU of Intel needs from now on. It must run,
    /// and no line may be connected yet.
    pub const fn use_table(&mut self) {
        self.names_table = true;
    }

    /// Sets a line up for an interrupt and switches it on.
    pub fn connect(&self, interrupt: Interrupt) {
        let Some((base, line)) = self.find(interrupt) else {
            return;
        };
        let [low, high] = self.entry_for(interrupt, &line);
        let register = entry_of(&line);
        // Nothing may come while only one half is written.
        write(base, register, low | MASKED);
        write(base, register + 1, high);
        write(base, register, low);
    }

    /// Returns the two halves of the entry for a line that is on.
    fn entry_for(&self, interrupt: Interrupt, line: &Line) -> [u32; 2] {
        let mut low = apic::vector_of(interrupt);
        if self.names_table {
            // A line has a number below 128, so both fit into a byte.
            return intel::line_register(line, interrupt.get() as u8, low as u8);
        }
        if line.stays_active {
            low |= STAYS_ACTIVE;
        }
        if line.active_low {
            low |= ACTIVE_LOW;
        }
        [low, u32::from(self.processor) << 24]
    }

    /// Switches a line off. When this returns, the controller has done it.
    pub fn mask(&self, interrupt: Interrupt) {
        self.change(interrupt, |low| low | MASKED);
    }

    /// Switches a line on again, as [`IoApics::connect`] has set it up.
    pub fn unmask(&self, interrupt: Interrupt) {
        self.change(interrupt, |low| low & !MASKED);
    }

    /// Changes the lower half of a line's entry. Does nothing for a message.
    fn change(&self, interrupt: Interrupt, change: impl Fn(u32) -> u32) {
        if let Some((base, line)) = self.find(interrupt) {
            let register = entry_of(&line);
            write(base, register, change(read(base, register)));
            // The write may still be on its way. Reading waits for it.
            read(base, register);
        }
    }

    /// Finds the registers and the line of an interrupt.
    fn find(&self, interrupt: Interrupt) -> Option<(*mut u32, Line)> {
        let line = self.wiring.line(interrupt)?;
        Some((registers(&self.wiring, line.controller)?, line))
    }
}

/// Returns the first inner register of a line's entry.
fn entry_of(line: &Line) -> u32 {
    FIRST_ENTRY + 2 * u32::from(line.pin)
}

/// Returns where the registers of a controller are mapped, or `None` if there is no
/// such controller.
fn registers(wiring: &Controllers, index: usize) -> Option<*mut u32> {
    let physical = wiring.address(index)?.raw();
    Some((REGISTERS + index as u64 * PAGE + physical % PAGE) as *mut u32)
}

/// Selects an inner register, and returns the address where it can be used then.
fn select(base: *mut u32, register: u32) -> *mut u32 {
    // SAFETY: `IoApics::start` was promised that the registers are mapped here. Only
    // one thing runs in the kernel at a time, so nobody selects another one now.
    unsafe { base.write_volatile(register) };
    base.wrapping_byte_add(0x10)
}

/// Reads an inner register.
fn read(base: *mut u32, register: u32) -> u32 {
    let window = select(base, register);
    // SAFETY: as in `select`. Reading has no side effect.
    unsafe { window.read_volatile() }
}

/// Writes an inner register.
fn write(base: *mut u32, register: u32, value: u32) {
    let window = select(base, register);
    // SAFETY: as in `select`. An entry can only cause interrupts that have a handler.
    unsafe { window.write_volatile(value) };
}
