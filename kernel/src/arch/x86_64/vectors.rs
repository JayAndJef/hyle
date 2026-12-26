//! The registers for floating point and vectors: x87, MMX, SSE, AVX and AVX-512.
//!
//! The kernel is compiled without them, so they keep the values of a program until
//! this module exchanges them. `docs/design/threads.md`, "Vector registers", explains
//! the steps, and `kcore` decides when they are needed.

use core::arch::asm;
use core::arch::x86_64::__cpuid_count;
use core::fmt;

use kcore::cap::ThreadSize;
use kcore::machine::{VECTOR_BYTES, VectorFormat};
use kcore::ops::Core;

use super::cpu::{self, Features};
use crate::cell::KernelCell;

/// What `XCR0` allows programs with AVX: x87, SSE and AVX.
const WITH_AVX: u64 = 0b111;

/// The three parts of AVX-512: the masks, the upper halves of the first 16 registers,
/// and 16 more registers.
const AVX_512_PARTS: [u32; 3] = [5, 6, 7];

/// What `XCR0` allows programs with AVX-512: also its three parts.
const WITH_AVX_512: u64 = WITH_AVX | 0b111 << 5;

/// The bytes that `fxsave` writes. `xsave` starts with the same ones.
const LEGACY_BYTES: usize = 512;

/// The end of the header, in which `xsave` notes which parts it has saved.
const HEADER_END: usize = LEGACY_BYTES + 64;

/// The bytes that a small Thread saves with `xsave`: the registers of AVX come right
/// after the header, and take 256 bytes.
const SMALL_BYTES: usize = HEADER_END + 256;

/// Where the opcode and the two addresses of the last x87 instruction are.
const RECORD: core::ops::Range<usize> = 6..24;

/// What the kernel exchanges with the core. `xsave` needs a multiple of 64.
#[repr(C, align(64))]
struct Buffer([u8; VECTOR_BYTES]);

/// The only one. Bytes that the processor never writes stay 0.
static BUFFER: KernelCell<Buffer> = KernelCell::new(Buffer([0; VECTOR_BYTES]));

/// How this processor saves the registers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    /// With `fxsave`: x87, MMX and SSE.
    Legacy,
    /// With `xsave`: also AVX.
    Avx,
    /// With `xsave`, and AVX-512 for large Threads.
    Avx512,
}

/// The vector registers of the processor.
pub struct VectorRegisters {
    /// How they are saved.
    way: Way,
    /// How many bytes a large Thread needs, or 0 without AVX-512.
    large: usize,
    /// What `XCR0` allows now. Not used with [`Way::Legacy`].
    allowed: u64,
    /// Whether the registers that only AVX-512 has are clear. Then they stay so for as long as
    /// `XCR0` does not allow them. Only used with [`Way::Avx512`].
    is_clear: bool,
}

impl VectorRegisters {
    /// Finds out how to save the registers. Call this after [`cpu::protect`], which
    /// allows the instructions for it.
    ///
    /// # Errors
    /// If the parts are at places that no processor should use.
    pub fn start(features: &Features) -> Result<Self, &'static str> {
        cpu::save_everything();
        if !features.avx {
            return Ok(Self {
                way: Way::Legacy,
                large: 0,
                allowed: 0,
                is_clear: false,
            });
        }
        if part_end(2) != SMALL_BYTES {
            return Err("the CPU saves AVX registers at an unknown place");
        }
        let parts_end = AVX_512_PARTS.map(part_end).into_iter().max().unwrap_or(0);
        let has_parts = u64::from(__cpuid_count(0xd, 0).eax) & WITH_AVX_512 == WITH_AVX_512;
        let is_usable = features.avx_512
            && has_parts
            && (SMALL_BYTES..=VECTOR_BYTES).contains(&parts_end)
            && parts_end.is_multiple_of(8);
        let (way, large) = if is_usable {
            (Way::Avx512, parts_end)
        } else {
            (Way::Avx, 0)
        };
        let mut registers = Self {
            way,
            large,
            allowed: 0,
            // Whoever ran before may have used them.
            is_clear: false,
        };
        // The firmware may have left any value.
        registers.allow(WITH_AVX);
        Ok(registers)
    }

    /// What `kcore` must know about the registers.
    pub const fn format(&self) -> VectorFormat {
        VectorFormat {
            small: match self.way {
                Way::Legacy => LEGACY_BYTES,
                Way::Avx | Way::Avx512 => SMALL_BYTES,
            },
            large: self.large,
            // The control word of x87 at byte 0, and `mxcsr` at byte 24. No mistake
            // in a calculation causes a fault.
            initial: [(0, 0x037f), (3, 0x1f80)],
        }
    }

    /// Makes the registers hold the values of the current Thread, if there is one and
    /// they do not already. Call this before every return to a program.
    pub fn exchange(&mut self, core: &mut Core) {
        // SAFETY: only this function uses the buffer. The kernel calls it once for
        // each entry, and it does not call itself.
        let buffer = unsafe { &mut *BUFFER.get() };
        if core.vectors_to_save().is_some() {
            self.save(buffer);
            core.save_vectors(&buffer.0);
        }
        if let Some(size) = core.load_vectors(&mut buffer.0) {
            self.load(buffer, size);
        }
    }

    /// Copies the registers into the buffer. `XCR0` still has the value for the Thread
    /// that they belong to, because that one ran last.
    fn save(&self, buffer: &mut Buffer) {
        // Some processors of AMD leave these bytes as they are, unless the last x87
        // instruction has caused a fault. They would be those of another Thread.
        buffer.0[RECORD].fill(0);
        let to = &raw mut buffer.0;
        if self.way == Way::Legacy {
            // SAFETY: `fxsave` writes 512 bytes at a multiple of 16, and the buffer has
            // more. `cpu::protect` has allowed the instruction.
            unsafe { asm!("fxsave64 [{}]", in(reg) to, options(nostack, preserves_flags)) };
            return;
        }
        // `xsave` changes only the bits of the parts that `XCR0` allows.
        buffer.0[LEGACY_BYTES..HEADER_END].fill(0);
        // SAFETY: the buffer is at a multiple of 64. `start` has checked that every
        // part that `XCR0` can allow ends inside of it, and `cpu::protect` has allowed
        // the instruction.
        unsafe {
            asm!("xsave64 [{}]", in(reg) to, in("eax") u32::MAX, in("edx") u32::MAX,
                options(nostack, preserves_flags));
        };
    }

    /// Copies the buffer into the registers, for a Thread of this size. Nothing of
    /// what they held before is left.
    fn load(&mut self, buffer: &Buffer, size: ThreadSize) {
        // The same processors do not load the record of the last x87 instruction
        // either, and neither does QEMU. This sets it to 0. It does not clear the
        // registers, but all of them are loaded below.
        //
        // SAFETY: the kernel uses no x87 registers, and those of the program have been
        // saved, or belong to nobody. A mistake that waits to be reported is no problem
        // for this instruction.
        unsafe { asm!("fninit", options(nomem, nostack, preserves_flags)) };
        let from = &raw const buffer.0;
        if self.way == Way::Legacy {
            // SAFETY: as in `save`. The bytes come from `fxsave` or are the first
            // values, so `mxcsr` has no reserved bit.
            unsafe {
                asm!("fxrstor64 [{}]", in(reg) from,
                    options(nostack, preserves_flags, readonly));
            };
            return;
        }
        // A small Thread has saved nothing about AVX-512. The processor clears those
        // registers, but only if it may use them now. They need that only after a large
        // Thread. Most often there is none, and then `XCR0` stays as it is.
        let is_large = size == ThreadSize::Large;
        let needs_all = self.way == Way::Avx512 && (is_large || !self.is_clear);
        self.allow(if needs_all { WITH_AVX_512 } else { WITH_AVX });
        // SAFETY: as in `save`. The bytes come from `xsave` or are the first values. So
        // `mxcsr` has no reserved bit, and the header names only parts that `XCR0`
        // allows, which are all that any Thread can use.
        unsafe {
            asm!("xrstor64 [{}]", in(reg) from, in("eax") u32::MAX, in("edx") u32::MAX,
                options(nostack, preserves_flags, readonly));
        };
        self.is_clear = !is_large;
        self.allow(if is_large { WITH_AVX_512 } else { WITH_AVX });
    }

    /// Sets `XCR0`, which says what programs can use. In a virtual machine this is
    /// slow, so it happens only if the value changes.
    fn allow(&mut self, parts: u64) {
        if parts != self.allowed {
            // SAFETY: `start` found all these parts in the processor. The kernel uses
            // none of the registers.
            unsafe { cpu::set_allowed_registers(parts) };
            self.allowed = parts;
        }
    }
}

impl fmt::Display for VectorRegisters {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.way {
            Way::Legacy => f.write_str("x87, MMX and SSE"),
            Way::Avx => f.write_str("x87, MMX, SSE and AVX"),
            Way::Avx512 => f.write_str("x87, MMX, SSE, AVX and AVX-512"),
        }
    }
}

/// Returns where a part ends in the buffer.
fn part_end(part: u32) -> usize {
    let leaf = __cpuid_count(0xd, part);
    // The size and the position of 32 bits each. The sum fits in 64 bits.
    leaf.eax as usize + leaf.ebx as usize
}
