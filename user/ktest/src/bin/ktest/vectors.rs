//! The registers for floating point and vectors, and the bases of `fs` and `gs`.
//!
//! These tests were written from the specification alone. Compiled code may use
//! vector registers for anything. So a Thread puts its values there, does something
//! that could lose them, and stores them again, all within one piece of assembly
//! code: [`run_job`]. Only then does compiled code compare them, bit by bit.
//!
//! What can be tested depends on the processor. The tests ask it with `cpuid`, and
//! print what they leave out. QEMU's own emulation does less than a real processor in
//! three ways, so there the tests leave out a little more, and print that too.

use core::arch::naked_asm;
use core::arch::x86_64::{__cpuid_count, _rdtsc};
use core::cell::UnsafeCell;
use core::mem::offset_of;
use core::sync::atomic::{AtomicU64, Ordering};

use abi::{BootInfo, Error, FAULT, SlotName, number, object, rights};
use ktest::kernel::{self, Message, Received};
use ktest::say;

use crate::iommu;
use crate::kit::{DATA, HIGHEST, Kit, MAIN, PAGE, SPACE, TABLE, UNTYPED, is_stopped};

/// Runs all tests of this module.
pub fn run(info: &BootInfo) {
    RATE.store(info.clock_rate, Ordering::Relaxed);
    let features = Features::read();
    // SAFETY: only this Thread exists, and no reference to this.
    unsafe { FEATURES.0.get().write(features) };
    features.report();
    first_program();

    sizes_of_threads();
    for size in sizes() {
        like_any_thread(*size);
        what_can_be_used(*size);
        first_values(*size);
        default_settings(*size);
        every_call(*size, iommu::Kind::of(info));
    }
    turns();
    yields();
    messages();
    signals();
    repaired_faults();
    interrupts_and_long_calls();
    stopped();
    ram_of_the_dead();
    last_instruction();
    vector_mistakes();
    x87_mistakes();
    bases();
    say!("ktest: every Thread kept its floating point and vector registers");
}

/// A variable that Threads and assembly code share. The tests take care that only one
/// of them uses it at a time.
#[repr(transparent)]
struct Shared<T>(UnsafeCell<T>);

// SAFETY: see above. The Threads of this program take turns on one processor, and a
// test hands a variable over with a system call.
unsafe impl<T> Sync for Shared<T> {}

impl<T> Shared<T> {
    /// Makes a variable.
    const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }
}

// What the processor has.

/// What `cpuid` says about the processor.
#[derive(Clone, Copy)]
struct Features {
    /// Whether the kernel lets programs use `xgetbv`.
    has_xgetbv: bool,
    /// Whether the processor has AVX, and `xsave`, without which nobody can use it.
    has_avx: bool,
    /// Whether it has AVX2.
    has_avx2: bool,
    /// Whether it has the basic part of AVX-512.
    has_avx512: bool,
    /// Whether `k0` to `k7` have 64 bits and not 16.
    has_wide_masks: bool,
    /// Whether it has `wrfsbase` and the other three.
    has_bases: bool,
    /// Whether `retype` must accept Threads of 4,096 bytes.
    has_large_threads: bool,
    /// Whether this is QEMU's own emulation of a processor.
    is_emulated: bool,
    /// The bits that `mxcsr` has.
    settings: u32,
}

/// The result of [`Features::read`].
static FEATURES: Shared<Features> = Shared::new(Features {
    has_xgetbv: false,
    has_avx: false,
    has_avx2: false,
    has_avx512: false,
    has_wide_masks: false,
    has_bases: false,
    has_large_threads: false,
    is_emulated: false,
    settings: 0,
});

/// Returns what the processor has.
fn features() -> Features {
    // SAFETY: it is written once, before any other Thread exists.
    unsafe { FEATURES.0.get().read() }
}

impl Features {
    /// Asks the processor.
    fn read() -> Self {
        let last_leaf = __cpuid_count(0, 0).eax;
        let basic = __cpuid_count(1, 0).ecx;
        let has_xsave = basic & 1 << 26 != 0;
        let extended = if last_leaf >= 7 {
            __cpuid_count(7, 0).ebx
        } else {
            0
        };
        // Only a virtual processor has this leaf.
        let is_emulated = basic & 1 << 31 != 0 && {
            let maker = __cpuid_count(0x4000_0000, 0);
            [maker.ebx, maker.ecx, maker.edx]
                == [
                    u32::from_le_bytes(*b"TCGT"),
                    u32::from_le_bytes(*b"CGTC"),
                    u32::from_le_bytes(*b"GTCG"),
                ]
        };
        // `fxsave` says which bits `mxcsr` has. 0 stands for all but bit 6.
        let settings = match (look(0)[MXCSR] >> 32) as u32 {
            0 => 0xffbf,
            mask => mask,
        };
        Self {
            has_xgetbv: basic & 1 << 27 != 0,
            has_avx: has_xsave && basic & 1 << 28 != 0,
            has_avx2: extended & 1 << 5 != 0,
            has_avx512: extended & 1 << 16 != 0,
            has_wide_masks: extended & 1 << 30 != 0,
            has_bases: extended & 1 != 0,
            has_large_threads: has_xsave && last_leaf >= 0xd && large_threads_work(),
            is_emulated,
            settings,
        }
    }

    /// Prints what is tested on this processor, and what is not.
    fn report(self) {
        let word = |is_there| if is_there { "yes" } else { "NO" };
        say!(
            "ktest: registers tested: x87, MMX and SSE yes, AVX {}, AVX2 {}, AVX-512 {}, bases of fs and gs {}",
            word(self.has_avx),
            word(self.has_avx && self.has_avx2),
            word(self.has_avx512 && self.has_large_threads),
            word(self.has_bases),
        );
        say!(
            "ktest: xgetbv {}, Threads of 4,096 bytes {}",
            word(self.has_xgetbv),
            word(self.has_large_threads),
        );
        if self.is_emulated {
            say!(
                "ktest: NOT tested, because QEMU's emulation lacks it: fault 19, \
                 fault 13 for a bad base, and fault 16 at instructions other than fwait"
            );
        }
    }
}

/// Whether the processor meets the conditions for a Thread of 4,096 bytes: it has
/// AVX-512 with the three parts of AVX-512's registers, and `xsave` stores all parts up to them within
/// 3,456 bytes.
fn large_threads_work() -> bool {
    let parts = __cpuid_count(0xd, 0).eax;
    let ends_in_time = |part: u32| {
        let place = __cpuid_count(0xd, part);
        parts & 1 << part == 0 || place.eax + place.ebx <= 3456
    };
    let has_it = __cpuid_count(0, 0).eax >= 7 && __cpuid_count(7, 0).ebx & 1 << 16 != 0;
    has_it && parts & 0xe0 == 0xe0 && (2..=7).all(ends_in_time)
}

/// The sizes that a Thread can have, as `retype` gets them.
fn sizes() -> &'static [u64] {
    if features().has_large_threads {
        &[11, 12]
    } else {
        &[11]
    }
}

/// The size of the Thread with this number in a test with several: as different as
/// possible.
fn mixed_size(number: u64) -> u64 {
    sizes()[number as usize % sizes().len()]
}

/// What `xgetbv` must return in a Thread of this size. `None` if it does not exist.
fn expected_xgetbv(size: u64) -> Option<u64> {
    let features = features();
    match (features.has_xgetbv, features.has_avx) {
        (false, _) => None,
        // The specification does not say what it returns here. x87 and SSE it is.
        (true, false) => Some(3),
        (true, true) if size == 12 => Some(0xe7),
        (true, true) => Some(7),
    }
}

/// Asks which registers the kernel saves for this Thread.
fn xgetbv() -> Option<u64> {
    if !features().has_xgetbv {
        return None;
    }
    let (low, high): (u64, u64);
    // SAFETY: the instruction exists, and changes nothing else.
    unsafe {
        core::arch::asm!(
            "xgetbv",
            in("ecx") 0,
            out("rax") low,
            out("rdx") high,
            options(nomem, nostack, preserves_flags),
        );
    };
    Some(high << 32 | low)
}

// All registers of a Thread at one moment.

/// How many numbers an [`Image`] has.
const WORDS: usize = 344;

/// The values of all registers that these tests watch.
///
/// The first 512 bytes are as `fxsave64` stores them. Then come `zmm0` to `zmm31`,
/// where `ymm` and `xmm` are the lower parts, then `k0` to `k7`, `mm0` to `mm7`, the
/// two bases, and the 28 bytes that `fnstenv` stores.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct Image([u64; WORDS]);

/// Where `mxcsr` is in an [`Image`], with the bits that it has in the upper half.
const MXCSR: usize = 3;
/// Where the eight x87 registers start. Each has 80 bits in two numbers.
const X87: usize = 4;
/// Where `xmm0` to `xmm15` start.
const XMM: usize = 20;
/// Where `zmm0` to `zmm31` start.
const ZMM: usize = 64;
/// Where `k0` to `k7` start.
const MASKS: usize = 320;
/// Where `mm0` to `mm7` start.
const MMX: usize = 328;
/// Where the bases of `fs` and `gs` are.
const BASES: usize = 336;
/// Where the result of `fnstenv` starts.
const RECORD: usize = 338;

/// Bits that say what [`load`] and [`store`] do besides x87 and SSE.
mod what {
    /// `ymm0` to `ymm15`.
    pub const AVX: u64 = 1;
    /// `zmm0` to `zmm31`, and `k0` to `k7`.
    pub const AVX512: u64 = 2;
    /// All 64 bits of `k0` to `k7`.
    pub const WIDE_MASKS: u64 = 4;
    /// The bases of `fs` and `gs`.
    pub const BASES: u64 = 8;
    /// Use the x87 registers as `mm0` to `mm7`.
    pub const MMX: u64 = 16;
    /// The values are those of a new Thread. Load them in a way that lets the
    /// processor notice, because `xsaveopt` and others then leave them out.
    pub const BLANK: u64 = 32;
}

/// Returns what a Thread of this size can use.
fn usable(size: u64) -> u64 {
    let features = features();
    let mut usable = 0;
    if features.has_avx {
        usable |= what::AVX;
    }
    if features.has_avx512 && size == 12 {
        usable |= what::AVX512;
    }
    if features.has_wide_masks {
        usable |= what::WIDE_MASKS;
    }
    if features.has_bases {
        usable |= what::BASES;
    }
    usable
}

/// Registers of one kind, and where an [`Image`] has them.
struct Part {
    /// What a failed test prints.
    name: &'static str,
    /// Which bit of [`what`] must be set, or 0.
    needs: u64,
    /// Where the first one is.
    start: usize,
    /// How many registers there are.
    count: usize,
    /// How many numbers lie from one register to the next.
    step: usize,
    /// How many numbers each one has.
    words: usize,
    /// Which bits of each number count.
    bits: u64,
}

impl Part {
    /// Describes registers of one number each, one after another.
    const fn new(name: &'static str, needs: u64, start: usize, count: usize, bits: u64) -> Self {
        Self {
            name,
            needs,
            start,
            count,
            step: 1,
            words: 1,
            bits,
        }
    }

    /// Changes how the registers lie in the [`Image`].
    const fn with(mut self, step: usize, words: usize) -> Self {
        self.step = step;
        self.words = words;
        self
    }
}

/// Everything that [`Image::difference`] compares.
const PARTS: [Part; 13] = [
    Part::new("x87 control, status and tag word", 0, 0, 1, 0xff_ffff_ffff),
    Part::new("mxcsr", 0, MXCSR, 1, 0xffff_ffff),
    Part::new("significand of st", 0, X87, 8, u64::MAX).with(2, 1),
    Part::new("sign and exponent of st", 0, X87 + 1, 8, 0xffff).with(2, 1),
    Part::new("xmm", 0, XMM, 16, u64::MAX).with(2, 2),
    Part::new("ymm", what::AVX, ZMM, 16, u64::MAX).with(8, 4),
    Part::new("zmm", what::AVX512, ZMM, 32, u64::MAX).with(8, 8),
    Part::new("k (bits 0 to 15)", what::AVX512, MASKS, 8, 0xffff),
    Part::new("k", what::AVX512 | what::WIDE_MASKS, MASKS, 8, u64::MAX),
    Part::new("mm", what::MMX, MMX, 8, u64::MAX),
    Part::new("base of fs (0) or gs (1)", what::BASES, BASES, 2, u64::MAX),
    // No Thread that compares images has executed an x87 instruction that is recorded,
    // so all of the record must be 0. The first number holds the tag word too.
    Part::new(
        "address of the last x87 instruction",
        0,
        RECORD + 1,
        1,
        0xffff_ffff << 32,
    ),
    Part::new(
        "opcode and data of the last x87 instruction",
        0,
        RECORD + 2,
        1,
        0xffff_ffff_07ff_0000,
    ),
];

/// Two registers that should be equal and are not.
#[derive(Debug, PartialEq, Eq)]
struct Difference {
    /// The kind of register.
    register: &'static str,
    /// Which one of them.
    number: usize,
    /// Which 64 bits of it, from the lowest.
    word: usize,
    /// What it should hold.
    expected: u64,
    /// What it holds.
    found: u64,
}

/// How a Thread uses its registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    /// Different numbers everywhere.
    Numbers,
    /// The same, with the x87 registers used as MMX registers.
    Mmx,
    /// Numbers, and a mistake that x87 has not reported yet. The next instruction that
    /// waits for it causes fault 16.
    Pending,
    /// The values of a new Thread.
    Blank,
}

impl Style {
    /// All of them.
    const ALL: [Self; 4] = [Self::Numbers, Self::Mmx, Self::Pending, Self::Blank];

    /// Which bits of [`what`] it needs.
    const fn what(self) -> u64 {
        match self {
            Self::Numbers | Self::Pending => 0,
            Self::Mmx => what::MMX,
            Self::Blank => what::BLANK,
        }
    }
}

/// Turns a number into one that looks random (`splitmix64`).
const fn scramble(number: u64) -> u64 {
    let mut value = number.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    value = (value ^ value >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ value >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ value >> 31
}

/// All registers as `docs/spec/abi.md` says a program finds them. Images are too large to
/// pass them around on the stack of a Thread.
static FIRST_VALUES: Image = {
    let mut words = [0; WORDS];
    words[0] = 0x037f;
    words[MXCSR] = 0x1f80;
    Image(words)
};

impl Image {
    /// Fills the image with values that depend on `seed`. A seed and the next higher
    /// one, if that is odd, differ in every bit of every wide register.
    fn fill(&mut self, seed: u64, style: Style) {
        self.0.copy_from_slice(&FIRST_VALUES.0);
        if style == Style::Blank {
            return;
        }
        let opposite = if seed & 1 == 0 { 0 } else { u64::MAX };
        let value = |place: usize| scramble((seed >> 1) << 16 | place as u64) ^ opposite;

        // The control word: which mistakes are no faults, then precision, rounding, and
        // one bit without effect. Bit 6 is always 1.
        let random = value(0);
        let precision = [0, 2, 3][(random >> 32) as usize % 3];
        let mut quiet = random & 0x3f;
        let mut mistakes = random >> 8 & 0x3f & quiet;
        if style == Style::Pending {
            // A division by zero that is not quiet.
            quiet &= !(1 << 2);
            mistakes |= 1 << 2;
        }
        let control = quiet | 1 << 6 | precision << 8 | (random >> 16 & 7) << 10;
        // The status word: the mistakes, the condition bits C0 to C3, and which register
        // is the top of the stack. Bits 7 and 15 say that a mistake is not quiet.
        let mut status = mistakes | (random >> 24 & 0x7f) << 8;
        if style == Style::Pending {
            status |= 1 << 7 | 1 << 15;
        }
        let mut tags = random >> 40 & 0xff;
        if style == Style::Mmx {
            // Any MMX instruction makes register 0 the top, and marks all as used.
            status &= !(7 << 11);
            tags = 0xff;
        }
        self.0[0] = control | status << 16 | tags << 32;
        self.0[MXCSR] = value(MXCSR) & u64::from(features().settings);

        for register in 0..8 {
            let place = X87 + 2 * register;
            self.0[place] = value(place);
            self.0[MMX + register] = value(place);
            self.0[place + 1] = match style {
                Style::Mmx => 0xffff,
                _ => value(place + 1) & 0xffff,
            };
            self.0[MASKS + register] = value(MASKS + register);
        }
        for (place, word) in self.0.iter_mut().enumerate().take(MASKS).skip(ZMM) {
            *word = value(place);
        }
        for register in 0..16 {
            for word in 0..2 {
                self.0[XMM + 2 * register + word] = self.0[ZMM + 8 * register + word];
            }
        }
        for (place, word) in self.0.iter_mut().enumerate().skip(BASES).take(2) {
            // Bits 47 to 63 must be equal. So half of these are addresses of the kernel.
            *word = ((value(place) << 16).cast_signed() >> 16).cast_unsigned();
        }
    }

    /// Returns the first register that differs from the one in `found`. `what` says
    /// which ones count.
    fn difference(&self, found: &Self, what: u64) -> Option<Difference> {
        for part in PARTS.iter().filter(|part| part.needs & !what == 0) {
            for (number, word) in (0..part.count).flat_map(|n| (0..part.words).map(move |w| (n, w)))
            {
                let place = part.start + number * part.step + word;
                let [expected, found] = [self.0[place], found.0[place]].map(|v| v & part.bits);
                if expected != found {
                    return Some(Difference {
                        register: part.name,
                        number,
                        word,
                        expected,
                        found,
                    });
                }
            }
        }
        None
    }
}

/// The registers of a system call: `rax`, `rdi`, `rsi`, `rdx`, `r10`, `r8`, `r9`, `r12`,
/// `r13`, `r14` and `r15`.
type Registers = [u64; 11];

/// One system call.
#[derive(Clone, Copy)]
#[repr(C)]
struct Call {
    /// The registers before it.
    before: Registers,
    /// The registers after it.
    after: Registers,
}

/// Returns the registers for a call without a message.
const fn plain(number: u64, arguments: [u64; 5]) -> Registers {
    let [a, b, c, d, e] = arguments;
    [number, a, b, c, d, e, 0, 0, 0, 0, 0]
}

/// Returns the registers for a call with a message, the slot of a Reply and that of a
/// Notification.
const fn passing(
    number: u64,
    object: SlotName,
    label: u64,
    words: [u64; 4],
    reply: u64,
    notification: u64,
) -> Registers {
    let [a, b, c, d] = words;
    [
        number,
        object.raw(),
        label,
        a,
        b,
        c,
        d,
        0,
        0,
        reply,
        notification,
    ]
}

/// The most calls that one [`Job`] can make.
const MOST_CALLS: usize = 4;

/// What [`run_job`] does.
#[repr(C, align(64))]
struct Job {
    /// What it loads.
    before: Image,
    /// What it stores.
    after: Image,
    /// Which registers it uses, as bits of [`what`].
    what: u64,
    /// The address of the code that it runs in between. That finds the address of the
    /// job in `rbx`, and may change all other registers of whole numbers but `rsp`.
    event: u64,
    /// How many of the calls [`make_calls`] still has to make.
    left: u64,
    /// The calls for [`make_calls`].
    calls: [Call; MOST_CALLS],
    /// Numbers for the other events.
    numbers: [u64; 3],
    /// The bases of `fs` and `gs` that the program had before.
    old_bases: [u64; 2],
    /// The two of [`BLOCKS`] where the bases lead, instead of anywhere.
    blocks: Option<[usize; 2]>,
}

/// How many Threads can have a [`Job`] of their own. The first Thread has number 0.
const JOBS: usize = 8;

/// The jobs of all Threads. They are too large for a stack.
static ALL_JOBS: [Shared<Job>; JOBS] = [const {
    Shared::new(Job {
        before: Image([0; WORDS]),
        after: Image([0; WORDS]),
        what: 0,
        event: 0,
        left: 0,
        calls: [Call {
            before: [0; 11],
            after: [0; 11],
        }; MOST_CALLS],
        numbers: [0; 3],
        old_bases: [0; 2],
        blocks: None,
    })
}; JOBS];

/// Loads the registers from the image at `rbx`, as far as the bits in `rcx` say.
/// Changes `rax` too. Nothing after the first instruction waits for an x87 mistake,
/// unless it uses MMX.
#[unsafe(naked)]
extern "C" fn load() {
    naked_asm!(
        "fxrstor64 [rbx]",
        "test ecx, {MMX_BIT}", "jz 2f",
        ".irp n, 0, 1, 2, 3, 4, 5, 6, 7\n movq mm\\n, [rbx + {MMX} * 8 + \\n * 8]\n .endr",
        "2: test ecx, {AVX512}", "jnz 3f",
        "test ecx, {AVX}", "jz 5f",
        ".irp n, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15
            vmovdqu ymm\\n, [rbx + {ZMM} * 8 + \\n * 64]
        .endr",
        "test ecx, {BLANK}", "jz 5f",
        "vzeroall",
        "jmp 5f",
        "3:",
        ".irp n, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15
            vmovdqu64 zmm\\n, [rbx + {ZMM} * 8 + \\n * 64]
        .endr
        .irp n, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31
            vmovdqu64 zmm\\n, [rbx + {ZMM} * 8 + \\n * 64]
        .endr",
        "test ecx, {WIDE_MASKS}", "jz 4f",
        ".irp n, 0, 1, 2, 3, 4, 5, 6, 7\n kmovq k\\n, [rbx + {MASKS} * 8 + \\n * 8]\n .endr",
        "test ecx, {BLANK}", "jz 5f",
        "vzeroall",
        "jmp 5f",
        "4:",
        ".irp n, 0, 1, 2, 3, 4, 5, 6, 7\n kmovw k\\n, [rbx + {MASKS} * 8 + \\n * 8]\n .endr",
        "5: test ecx, {BLANK}", "jz 6f",
        "fninit",
        "6: test ecx, {BASES_BIT}", "jz 7f",
        "mov rax, [rbx + {BASES} * 8]", "wrfsbase rax",
        "mov rax, [rbx + {BASES} * 8 + 8]", "wrgsbase rax",
        "7: ret",
        MMX_BIT = const what::MMX, AVX = const what::AVX, AVX512 = const what::AVX512,
        WIDE_MASKS = const what::WIDE_MASKS, BLANK = const what::BLANK,
        BASES_BIT = const what::BASES,
        ZMM = const ZMM, MASKS = const MASKS, MMX = const MMX, BASES = const BASES,
    )
}

/// Stores the registers in the image at `rbx`, as far as the bits in `rcx` say. Changes
/// `rax` too, and makes every x87 mistake quiet.
#[unsafe(naked)]
extern "C" fn store() {
    naked_asm!(
        "fxsave64 [rbx]",
        "test ecx, {AVX512}", "jnz 3f",
        "test ecx, {AVX}", "jz 5f",
        ".irp n, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15
            vmovdqu [rbx + {ZMM} * 8 + \\n * 64], ymm\\n
        .endr",
        "jmp 5f",
        "3:",
        ".irp n, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15
            vmovdqu64 [rbx + {ZMM} * 8 + \\n * 64], zmm\\n
        .endr
        .irp n, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31
            vmovdqu64 [rbx + {ZMM} * 8 + \\n * 64], zmm\\n
        .endr",
        "test ecx, {WIDE_MASKS}", "jz 4f",
        ".irp n, 0, 1, 2, 3, 4, 5, 6, 7\n kmovq [rbx + {MASKS} * 8 + \\n * 8], k\\n\n .endr",
        "jmp 5f",
        "4:",
        ".irp n, 0, 1, 2, 3, 4, 5, 6, 7\n kmovw [rbx + {MASKS} * 8 + \\n * 8], k\\n\n .endr",
        "5: test ecx, {BASES_BIT}", "jz 6f",
        "rdfsbase rax", "mov [rbx + {BASES} * 8], rax",
        "rdgsbase rax", "mov [rbx + {BASES} * 8 + 8], rax",
        "6: test ecx, {MMX_BIT}", "jz 7f",
        ".irp n, 0, 1, 2, 3, 4, 5, 6, 7\n movq [rbx + {MMX} * 8 + \\n * 8], mm\\n\n .endr",
        "7: fnstenv [rbx + {RECORD} * 8]",
        "ret",
        MMX_BIT = const what::MMX, AVX = const what::AVX, AVX512 = const what::AVX512,
        WIDE_MASKS = const what::WIDE_MASKS, BASES_BIT = const what::BASES,
        ZMM = const ZMM, MASKS = const MASKS, MMX = const MMX, BASES = const BASES,
        RECORD = const RECORD,
    )
}

/// `mxcsr` as compiled code expects it.
static USUAL_MXCSR: u32 = 0x1f80;

/// Loads all registers from a job, runs its event, and stores them there again. Leaves
/// them as compiled code expects them.
///
/// # Safety
/// `job` must be valid, its event an address of code as [`Job`] describes it, and the
/// Thread able to use what the job says. Nothing else may use the job.
#[unsafe(naked)]
unsafe extern "C" fn run_job(job: *mut Job) {
    naked_asm!(
        "push rbx", "push rbp", "push r12", "push r13", "push r14", "push r15",
        "push rdi",
        "mov rbx, rdi",
        "mov rcx, [rbx + {what}]",
        "test ecx, {BASES_BIT}", "jz 2f",
        "rdfsbase rax", "mov [rbx + {old_bases}], rax",
        "rdgsbase rax", "mov [rbx + {old_bases} + 8], rax",
        "2:",
        "call {load}",
        "call [rbx + {event}]",
        "mov rbx, [rsp]",
        "mov rcx, [rbx + {what}]",
        "add rbx, {after}",
        "call {store}",
        "mov rbx, [rsp]",
        "test ecx, {BASES_BIT}", "jz 3f",
        "mov rax, [rbx + {old_bases}]", "wrfsbase rax",
        "mov rax, [rbx + {old_bases} + 8]", "wrgsbase rax",
        "3: test ecx, {AVX}", "jz 4f",
        "vzeroupper",
        "4: fninit",
        "ldmxcsr [rip + {usual}]",
        "pop rdi",
        "pop r15", "pop r14", "pop r13", "pop r12", "pop rbp", "pop rbx",
        "ret",
        what = const offset_of!(Job, what),
        event = const offset_of!(Job, event),
        after = const offset_of!(Job, after),
        old_bases = const offset_of!(Job, old_bases),
        BASES_BIT = const what::BASES, AVX = const what::AVX,
        load = sym load, store = sym store, usual = sym USUAL_MXCSR,
    )
}

/// Stores the registers as they are now into an image, as far as the bits in `what`
/// say.
///
/// # Safety
/// `image` must be valid, and the Thread able to use what `what` says.
#[unsafe(naked)]
unsafe extern "C" fn store_now(image: *mut Image, what: u64) {
    naked_asm!(
        "push rbx",
        "mov rbx, rdi",
        "mov rcx, rsi",
        "call {store}",
        "pop rbx",
        "ret",
        store = sym store,
    )
}

/// Returns the registers of the first Thread as they are now. `what` must not contain
/// more than it can use.
fn look(what: u64) -> [u64; WORDS] {
    let mut image = Image([0; WORDS]);
    // SAFETY: the image is valid, and the caller takes care of `what`.
    unsafe { store_now(&raw mut image, what) };
    image.0
}

/// An event that makes the calls of the job.
#[unsafe(naked)]
extern "C" fn make_calls() {
    naked_asm!(
        "lea rbp, [rbx + {calls}]",
        "2: cmp qword ptr [rbx + {left}], 0", "je 3f",
        "dec qword ptr [rbx + {left}]",
        "mov rax, [rbp]", "mov rdi, [rbp + 8]", "mov rsi, [rbp + 16]",
        "mov rdx, [rbp + 24]", "mov r10, [rbp + 32]", "mov r8, [rbp + 40]",
        "mov r9, [rbp + 48]", "mov r12, [rbp + 56]", "mov r13, [rbp + 64]",
        "mov r14, [rbp + 72]", "mov r15, [rbp + 80]",
        "syscall",
        "mov [rbp + 88], rax", "mov [rbp + 96], rdi", "mov [rbp + 104], rsi",
        "mov [rbp + 112], rdx", "mov [rbp + 120], r10", "mov [rbp + 128], r8",
        "mov [rbp + 136], r9", "mov [rbp + 144], r12", "mov [rbp + 152], r13",
        "mov [rbp + 160], r14", "mov [rbp + 168], r15",
        "add rbp, {size}",
        "jmp 2b",
        "3: ret",
        calls = const offset_of!(Job, calls),
        left = const offset_of!(Job, left),
        size = const size_of::<Call>(),
    )
}

/// How often each Thread has come to [`meet`].
static ARRIVED: [AtomicU64; JOBS] = [const { AtomicU64::new(0) }; JOBS];

/// An event that waits, without any call, until so many other Threads have arrived here
/// as often as this one. The numbers of the job are the place of this Thread in
/// [`ARRIVED`], and how many places count.
#[unsafe(naked)]
extern "C" fn meet() {
    naked_asm!(
        "mov rcx, [rbx + {numbers}]",
        "lea rdx, [rip + {arrived}]",
        "lock inc qword ptr [rdx + rcx * 8]",
        "mov rax, [rdx + rcx * 8]",
        "2: xor esi, esi",
        "3: pause",
        "cmp [rdx + rsi * 8], rax", "jb 2b",
        "inc rsi",
        "cmp rsi, [rbx + {numbers} + 8]", "jb 3b",
        "ret",
        numbers = const offset_of!(Job, numbers),
        arrived = sym ARRIVED,
    )
}

/// An event that takes a short time and does nothing.
#[unsafe(naked)]
extern "C" fn work_a_little() {
    naked_asm!("mov ecx, 200", "2: dec ecx", "jnz 2b", "ret")
}

/// An event that reads from the address in the first number of the job, puts the result
/// into the second one, and executes a breakpoint.
#[unsafe(naked)]
extern "C" fn read_and_break() {
    naked_asm!(
        "mov rax, [rbx + {numbers}]",
        "mov rax, [rax]",
        "mov [rbx + {numbers} + 8], rax",
        "int3",
        "ret",
        numbers = const offset_of!(Job, numbers),
    )
}

/// An event that gives up a turn, and then reads through the bases: 8 bytes after that
/// of `fs` and 16 bytes after that of `gs`, into the first two numbers of the job. Then
/// it writes the third number to 24 bytes after both.
#[unsafe(naked)]
extern "C" fn use_bases() {
    naked_asm!(
        "mov eax, {YIELD}", "syscall",
        "mov rax, fs:[8]", "mov [rbx + {numbers}], rax",
        "mov rax, gs:[16]", "mov [rbx + {numbers} + 8], rax",
        "mov rax, [rbx + {numbers} + 16]",
        "mov fs:[24], rax", "mov gs:[24], rax",
        "ret",
        numbers = const offset_of!(Job, numbers),
        YIELD = const number::YIELD,
    )
}

// Threads that watch their registers.

/// What a Thread does while its values are in the registers.
#[derive(Clone, Copy)]
enum Work {
    /// Waits for so many Threads, also itself, without a call. So its turn must end.
    Meet(u64),
    /// Gives up three turns.
    Yield,
    /// Works a little, so that an interrupt can come anywhere.
    Compute,
    /// Receives a message with the Reply, after answering the one before.
    Serve(SlotName, SlotName),
    /// Calls the Endpoint.
    Ask(SlotName),
    /// Sends to the Endpoint.
    Send(SlotName),
    /// Signals the first Notification and waits for the second one.
    Signal(SlotName, SlotName),
    /// Is the partner of [`Work::Signal`]: waits for the second Notification, and then
    /// signals the first one. If both signalled first, two signals could come before a
    /// `wait` and become one. If there is an Endpoint, it waits for a message there too,
    /// which never comes.
    AnswerSignal(SlotName, SlotName, Option<SlotName>),
    /// Reads from an address where nothing is mapped yet, one Page further each time.
    Read(u64),
    /// Makes a CapTable of 1 MiB from the Untyped, in the slot, and takes it back.
    Long(SlotName, SlotName),
    /// Makes the calls in [`SCRIPT`], one after another.
    Script,
    /// Makes one call, which must succeed.
    Do(Registers),
    /// Reads and writes through the bases, which lead to two blocks of [`BLOCKS`].
    Bases,
}

/// What a Thread that runs [`watch`] is told.
#[derive(Clone, Copy)]
struct Plan {
    /// Its size, as `retype` gets it.
    size: u64,
    /// How often it does its work.
    rounds: u64,
    /// The first seed for its values, which also chooses the first [`Style`].
    seed: u64,
    /// What it does.
    work: Work,
}

/// The plans, by the number of the Thread.
static PLANS: [Shared<Plan>; JOBS] = [const {
    Shared::new(Plan {
        size: 0,
        rounds: 0,
        seed: 0,
        work: Work::Yield,
    })
}; JOBS];

/// How many rounds each Thread has finished.
static ROUNDS: [AtomicU64; JOBS] = [const { AtomicU64::new(0) }; JOBS];
/// How many Threads have finished all their rounds.
static FINISHED: AtomicU64 = AtomicU64::new(0);

/// A round number that no test reaches.
const FOR_EVER: u64 = u64::MAX;

/// Makes calls while values are in all registers, and checks that they are the same
/// afterwards. Returns the registers after each call.
///
/// # Panics
/// If a register has changed.
fn keep(
    job: &mut Job,
    size: u64,
    seed: u64,
    style: Style,
    calls: &[Registers],
) -> [Registers; MOST_CALLS] {
    for (call, before) in job.calls.iter_mut().zip(calls) {
        call.before = *before;
    }
    job.left = calls.len() as u64;
    run_and_compare(job, make_calls, size, seed, style);
    job.calls.map(|call| call.after)
}

/// Runs an event while values are in all registers, and checks that they are the same
/// afterwards.
///
/// # Panics
/// If a register has changed.
fn run_and_compare(job: &mut Job, event: extern "C" fn(), size: u64, seed: u64, style: Style) {
    job.before.fill(seed, style);
    for (place, block) in (BASES..).zip(job.blocks.into_iter().flatten()) {
        job.before.0[place] = &raw const BLOCKS[block] as u64;
    }
    // Whatever `store` leaves out is noticed.
    for (after, before) in job.after.0.iter_mut().zip(&job.before.0) {
        *after = !before;
    }
    job.what = usable(size) | style.what();
    job.event = event as *const () as u64;
    // SAFETY: the job belongs to this Thread, and `usable` knows what it can use.
    unsafe { run_job(job) };
    if let Some(difference) = job.before.difference(&job.after, job.what) {
        panic!("a register has changed, seed {seed}, {style:?}, size {size}: {difference:x?}");
    }
    assert_eq!(xgetbv(), expected_xgetbv(size), "`xgetbv` for size {size}");
}

/// Does what its plan says, again and again, and checks all registers each time.
/// `index` is the number of the Thread.
extern "C" fn watch(index: u64) -> ! {
    let place = index as usize;
    // SAFETY: the first Thread has written it, and leaves it alone while this runs.
    let plan = unsafe { PLANS[place].0.get().read() };
    // SAFETY: only this Thread uses the job with its number.
    let job = unsafe { &mut *ALL_JOBS[place].0.get() };
    let mut last = [0; 11];
    for round in 0..plan.rounds {
        let seed = plan.seed.wrapping_add(round);
        last = do_work(job, index, round, seed, plan, last);
        ROUNDS[place].fetch_add(1, Ordering::SeqCst);
    }
    FINISHED.fetch_add(1, Ordering::SeqCst);
    loop {
        kernel::yield_now();
    }
}

/// Chooses the style for a seed. Seeds come in pairs with opposite bits, so the style
/// changes after each pair. All four follow each other.
const fn style_of(seed: u64) -> Style {
    Style::ALL[(seed >> 1) as usize % Style::ALL.len()]
}

/// Does one round of work. Returns the registers after the last call. `last` holds
/// those from the round before.
fn do_work(
    job: &mut Job,
    index: u64,
    round: u64,
    seed: u64,
    plan: Plan,
    last: Registers,
) -> Registers {
    let Plan { size, work, .. } = plan;
    let style = style_of(seed);
    job.blocks = None;
    let mut make = |calls: &[Registers]| {
        let after = keep(job, size, seed, style, calls);
        for (after, before) in after.iter().zip(calls) {
            assert_eq!(after[0], 0, "call {before:x?} failed");
        }
        after[calls.len() - 1]
    };
    let nothing = [0; 4];
    match work {
        Work::Yield => make(&[plain(number::YIELD, [0; 5]); 3]),
        Work::Do(call) => make(&[call]),
        Work::Serve(endpoint, reply) => {
            let after = if round == 0 {
                make(&[passing(number::RECV, endpoint, 0, nothing, reply.raw(), 0)])
            } else {
                // The number that has come, plus 1.
                let words = [last[3] + 1, 0, 0, 0];
                make(&[passing(
                    number::REPLY_RECV,
                    endpoint,
                    0,
                    words,
                    reply.raw(),
                    0,
                )])
            };
            assert_eq!(
                after[2..7],
                [5, round_word(after[4], after[5]), after[4], after[5], 0]
            );
            after
        }
        Work::Ask(endpoint) => {
            let words = [round_word(index, round), index, round, 0];
            let after = make(&[passing(number::CALL, endpoint, 5, words, 0, 0)]);
            assert_eq!(after[2..7], [0, words[0] + 1, 0, 0, 0]);
            after
        }
        Work::Send(endpoint) => {
            let words = [round_word(index, round), index, round, 0];
            make(&[passing(number::SEND, endpoint, 5, words, 0, 0)])
        }
        Work::Signal(partner, own) => {
            make(&[plain(number::SIGNAL, [partner.raw(), 0, 0, 0, 0])]);
            let after = make(&[plain(number::WAIT, [own.raw(), 0, 0, 0, 0])]);
            assert_eq!(after[1], 1);
            after
        }
        Work::AnswerSignal(partner, own, endpoint) => {
            // In every second round, the partner signals before this Thread waits.
            if round % 2 == 1 {
                make(&[plain(number::YIELD, [0; 5])]);
            }
            let after = if let Some(endpoint) = endpoint {
                let after = make(&[passing(number::RECV, endpoint, 0, nothing, 0, own.raw())]);
                assert_eq!((after[1], after[10]), (1, abi::arrived::SIGNAL));
                after
            } else {
                let after = make(&[plain(number::WAIT, [own.raw(), 0, 0, 0, 0])]);
                assert_eq!(after[1], 1);
                after
            };
            make(&[plain(number::SIGNAL, [partner.raw(), 0, 0, 0, 0])]);
            after
        }
        Work::Long(block, slot) => make(&[
            plain(
                number::RETYPE,
                [block.raw(), object::CAP_TABLE, 20, 1, slot.raw()],
            ),
            plain(number::REVOKE, [block.raw(), 0, 0, 0, 0]),
        ]),
        Work::Script => {
            // SAFETY: the first Thread has written it before, and nobody changes it.
            let script = unsafe { &*SCRIPT.0.get() };
            let Step { call, result } = script.steps[round as usize];
            let after = keep(job, size, seed, style, &[call])[0];
            let is_right = match result {
                ANY_ERROR => Error::from_number(after[0]).is_some(),
                _ => after[0] == result,
            };
            assert!(
                is_right,
                "call {call:x?} returned {}, and not {result}",
                after[0]
            );
            after
        }
        Work::Meet(threads) => {
            job.numbers = [index - 1, threads, 0];
            run_and_compare(job, meet, size, seed, style);
            last
        }
        Work::Compute => {
            run_and_compare(job, work_a_little, size, seed, style);
            last
        }
        Work::Read(address) => {
            job.numbers = [address + round * PAGE, 0, 0];
            run_and_compare(job, read_and_break, size, seed, style);
            assert_eq!(job.numbers[1], CONTENT + index, "read the wrong Page");
            last
        }
        Work::Bases => {
            let own = 2 * (index as usize - 1);
            // They change places in every second round.
            let [fs, gs] = [own + round as usize % 2, own + (round as usize + 1) % 2];
            job.blocks = Some([fs, gs]);
            let written = scramble(seed);
            job.numbers = [0, 0, written];
            run_and_compare(job, use_bases, size, seed, style);
            let expected = [block_word(fs, 1), block_word(gs, 2), written];
            assert_eq!(job.numbers, expected, "read through a wrong base");
            for block in [fs, gs] {
                assert_eq!(BLOCKS[block][3].load(Ordering::SeqCst), written);
            }
            last
        }
    }
}

/// The first word of a message, made from two others, so that a mix-up is noticed.
const fn round_word(index: u64, round: u64) -> u64 {
    scramble(index << 32 | round) >> 1
}

/// Prepares a Thread that runs [`watch`] with a plan. It is not started.
fn watcher(kit: &mut Kit, index: u64, priority: u64, plan: Plan) -> SlotName {
    watcher_from(kit, UNTYPED, index, priority, plan)
}

/// Like [`watcher`], with a Thread from the Untyped in the slot `source`.
fn watcher_from(
    kit: &mut Kit,
    source: SlotName,
    index: u64,
    priority: u64,
    plan: Plan,
) -> SlotName {
    let place = index as usize;
    assert_ne!(place, 0, "the first Thread needs job 0 itself");
    // SAFETY: the Thread that reads it does not exist yet.
    unsafe { PLANS[place].0.get().write(plan) };
    ROUNDS[place].store(0, Ordering::SeqCst);
    ARRIVED[place - 1].store(0, Ordering::SeqCst);
    kit.thread_from(source, plan.size, priority, watch, index)
}

/// Makes and starts several watchers with the first priority. `work` gets the number of
/// each, from 1. Their sizes differ if possible. `turned` swaps the sizes.
fn start_watchers(
    kit: &mut Kit,
    count: u64,
    rounds: u64,
    turned: u64,
    mut work: impl FnMut(u64) -> Work,
) {
    FINISHED.store(0, Ordering::SeqCst);
    let mut threads = [MAIN; JOBS];
    for index in 1..=count {
        let plan = Plan {
            size: mixed_size(index + turned),
            rounds,
            // Different styles at the same time.
            seed: index * 1_000_002,
            work: work(index),
        };
        threads[index as usize] = watcher(kit, index, HIGHEST, plan);
    }
    for thread in &threads[1..=count as usize] {
        assert_eq!(kernel::start(*thread), Ok(()));
    }
}

/// How often the processor's counter counts in one second.
static RATE: AtomicU64 = AtomicU64::new(0);

/// Gives up turns until something is true.
///
/// # Panics
/// If that takes 20 seconds. Then a Thread has caused a fault or hangs.
fn wait_until(what: &str, mut is_true: impl FnMut() -> bool) {
    // SAFETY: every processor with 64-bit mode has this counter.
    let start = unsafe { _rdtsc() };
    while !is_true() {
        kernel::yield_now();
        // SAFETY: as above.
        let now = unsafe { _rdtsc() };
        let is_late = now.wrapping_sub(start) > 20 * RATE.load(Ordering::Relaxed);
        let rounds = || ROUNDS.each_ref().map(|count| count.load(Ordering::SeqCst));
        assert!(
            !is_late,
            "waited too long until {what}, after these rounds: {:?}",
            rounds()
        );
    }
}

/// Waits until so many watchers have done all their rounds.
fn wait_for_watchers(count: u64) {
    wait_until("the watchers finish", || {
        FINISHED.load(Ordering::SeqCst) >= count
    });
}

/// Makes calls from the first Thread with values in all registers.
fn call_from_main(seed: u64, calls: &[Registers]) -> [Registers; MOST_CALLS] {
    // SAFETY: only the first Thread uses this job.
    let job = unsafe { &mut *ALL_JOBS[0].0.get() };
    job.blocks = None;
    keep(job, 11, seed, style_of(seed), calls)
}

// Tests that several Threads keep their values.

/// Threads that never make a call keep their values when their turns end.
fn turns() {
    let mut kit = Kit::new();
    const THREADS: u64 = 4;
    // Each Thread uses each style once.
    start_watchers(&mut kit, THREADS, 8, 0, |_| Work::Meet(THREADS));
    wait_for_watchers(THREADS);
    kit.finish();
}

/// Threads keep their values when they give up their turns, also the first Thread.
fn yields() {
    let mut kit = Kit::new();
    const THREADS: u64 = 5;
    start_watchers(&mut kit, THREADS, 24, 0, |_| Work::Yield);
    for seed in 0..24 {
        let after = call_from_main(seed, &[plain(number::YIELD, [0; 5]); 3]);
        assert!(after[..3].iter().all(|registers| registers[0] == 0));
    }
    wait_for_watchers(THREADS);
    kit.finish();
}

/// Messages carry none of these registers, and change none, neither for who waits nor
/// for who comes second.
fn messages() {
    for turned in 0..sizes().len() as u64 {
        let mut kit = Kit::new();
        let endpoint = kit.object(object::ENDPOINT, 0);
        let reply = kit.object(object::REPLY, 0);
        const ROUNDS: u64 = 16;
        const CLIENTS: u64 = 3;
        start_watchers(&mut kit, CLIENTS + 1, ROUNDS, turned, |index| match index {
            1 => Work::Serve(endpoint, reply),
            4 => Work::Send(endpoint),
            _ => Work::Ask(endpoint),
        });
        // The server has fewer rounds than all clients together need. So this Thread
        // serves the rest, and keeps its own values too.
        wait_for_watchers(1);
        let mut answer = [last_number_served() + 1, 0, 0, 0];
        for seed in 0..(CLIENTS - 1) * ROUNDS {
            let slot = reply.raw();
            let call = passing(number::REPLY_RECV, endpoint, 0, answer, slot, 0);
            let [after, ..] = call_from_main(seed, &[call]);
            assert_eq!(after[0], 0);
            answer = [after[3] + 1, 0, 0, 0];
        }
        // If a `send` came last, nobody waits for this.
        let _ = kernel::reply(reply, Message::new(0, &answer));
        wait_for_watchers(CLIENTS + 1);
        kit.finish();
    }
}

/// The first word of the last message that the server of [`messages`] has received.
/// Nobody has answered it.
fn last_number_served() -> u64 {
    // SAFETY: the server has finished, and does not use its job any more.
    unsafe { (*ALL_JOBS[1].0.get()).calls[0].after[3] }
}

/// Signals change none of the registers, neither in `wait` nor in `recv`.
fn signals() {
    for turned in 0..sizes().len() as u64 {
        let mut kit = Kit::new();
        let endpoint = kit.object(object::ENDPOINT, 0);
        let [a, b, c, d] = [(); 4].map(|()| kit.object(object::NOTIFICATION, 0));
        start_watchers(&mut kit, 4, 16, turned, |index| match index {
            1 => Work::Signal(a, b),
            2 => Work::AnswerSignal(b, a, None),
            3 => Work::Signal(c, d),
            _ => Work::AnswerSignal(d, c, Some(endpoint)),
        });
        wait_for_watchers(4);
        kit.finish();
    }
}

/// What the Page of the Thread with number 0 would hold in [`repaired_faults`].
const CONTENT: u64 = 0x5a5a_0000_1234_0000;

/// A Thread whose fault is repaired continues with the values it had. The handler keeps
/// its own.
fn repaired_faults() {
    let mut kit = Kit::new();
    let endpoint = kit.object(object::ENDPOINT, 0);
    let reply = kit.object(object::REPLY, 0);
    const ROUNDS: u64 = 8;
    const THREADS: usize = 2;
    FINISHED.store(0, Ordering::SeqCst);
    let mut pages = [(MAIN, 0); THREADS];
    for (index, page) in (1..).zip(&mut pages) {
        let (slot, address) = kit.page();
        // SAFETY: the Page is mapped there, and nobody else uses it.
        unsafe { (address as *mut u64).write_volatile(CONTENT + index) };
        *page = (slot, kit.address(ROUNDS));
        let plan = Plan {
            size: mixed_size(index),
            rounds: ROUNDS,
            seed: index * 1_000_002,
            work: Work::Read(page.1),
        };
        let thread = watcher(&mut kit, index, HIGHEST, plan);
        let faults = kit.slot();
        let copy = kernel::copy(endpoint, faults, rights::WRITE, index);
        assert_eq!(copy, Ok(()));
        assert_eq!(kernel::attach(thread, 3, faults), Ok(()));
        assert_eq!(kernel::start(thread), Ok(()));
    }
    let mut repaired = [0; THREADS];
    // Each round has a page fault and a breakpoint.
    for seed in 0..2 * ROUNDS * THREADS as u64 {
        let receive = passing(number::RECV, endpoint, 0, [0; 4], reply.raw(), 0);
        let [after, ..] = call_from_main(2 * seed, &[receive]);
        assert_eq!((after[0], after[2]), (0, FAULT));
        let place = after[1] as usize - 1;
        let (page, start) = pages[place];
        if after[3] == 14 {
            let address = start + repaired[place] * PAGE;
            assert_eq!(after[4..6], [address, 4]);
            assert_eq!(kernel::unmap(page), Ok(()));
            kit.map(page, SPACE, address, DATA);
            repaired[place] += 1;
        } else {
            assert_eq!(after[3..6], [3, 0, 0], "neither repaired nor a breakpoint");
        }
        let answer = passing(number::REPLY, reply, 0, [0; 4], 0, 0);
        let [after, ..] = call_from_main(2 * seed + 1, &[answer]);
        assert_eq!(after[0], 0);
    }
    assert_eq!(repaired, [ROUNDS; THREADS]);
    wait_for_watchers(THREADS as u64);
    kit.finish();
}

/// All interrupts.
const INTERRUPTS: u64 = BootInfo::INTERRUPTS as u64;
/// All I/O ports.
const PORTS: u64 = BootInfo::PORTS as u64;
/// The places of all devices.
const DEVICES: u64 = BootInfo::DEVICES as u64;
/// A place on the second bus, where QEMU has no device.
const NO_DEVICE: u64 = 0x100;
/// The interrupt of the old PC timer.
const TIMER: u64 = 0;
/// The ports of its first channel, and for its mode.
const TIMER_PORTS: [u64; 2] = [0x40, 0x43];

/// Interrupts can come at any instruction, and wake this Thread, which fills all
/// registers too. The Threads below it notice nothing, also in calls that the kernel
/// splits into many runs.
fn interrupts_and_long_calls() {
    let mut kit = Kit::new();
    let notification = kit.object(object::NOTIFICATION, 0);
    const LOW: u64 = 10;
    const THREADS: usize = 4;
    for index in 1..=THREADS as u64 {
        let plan = Plan {
            size: mixed_size(index),
            rounds: FOR_EVER,
            seed: index * 1_000_002,
            work: match index {
                1 | 2 => Work::Compute,
                _ => Work::Long(kit.object(object::UNTYPED, 20), kit.slot()),
            },
        };
        let thread = watcher(&mut kit, index, LOW, plan);
        assert_eq!(kernel::start(thread), Ok(()));
    }
    let ports = SlotName::from_raw(PORTS);
    let interrupts = SlotName::from_raw(INTERRUPTS);
    let bound = kernel::bind(interrupts, TIMER, notification.raw());
    assert_eq!(bound, Ok(()));
    let [channel, mode] = TIMER_PORTS;
    // About 200 times per second, again and again. Much more often, a busy computer
    // would have no time left for the Threads in QEMU's emulation.
    let count: u64 = 5_966;
    for (port, value) in [(mode, 0x34), (channel, count & 0xff), (channel, count >> 8)] {
        assert_eq!(kernel::port_out(ports, port, 1, value), Ok(()));
    }
    let rounds = |index: usize| ROUNDS[index].load(Ordering::SeqCst);
    let mut ticks = 0;
    // The style of this Thread's values changes too.
    while ticks < 100 || (1..=THREADS).any(|index| rounds(index) < 8) {
        let after = call_from_main(
            ticks,
            &[
                plain(number::WAIT, [notification.raw(), 0, 0, 0, 0]),
                plain(number::ACKNOWLEDGE, [INTERRUPTS, TIMER, 0, 0, 0]),
            ],
        );
        assert_eq!((after[0][0], after[0][1], after[1][0]), (0, 1, 0));
        ticks += 1;
        assert!(ticks < 20_000, "the Threads get no time between interrupts");
    }
    let rounds = [1, 2, 3, 4].map(rounds);
    say!("ktest: {ticks} interrupts during {rounds:?} rounds with values in all registers");
    // In this mode it waits for a number that never comes.
    assert_eq!(kernel::port_out(ports, mode, 1, 0x30), Ok(()));
    assert_eq!(kernel::bind(interrupts, TIMER, 0), Ok(()));
    kit.finish();
}

// Tests of system calls.

/// A call and what it must return.
#[derive(Clone, Copy)]
struct Step {
    /// The registers before it.
    call: Registers,
    /// The number of the error, 0, or [`ANY_ERROR`].
    result: u64,
}

/// Stands for every error, but not for success.
const ANY_ERROR: u64 = u64::MAX;

/// Calls that a Thread makes one after another.
struct Script {
    /// The calls.
    steps: [Step; 200],
    /// How many there are.
    count: usize,
}

/// The calls for [`Work::Script`].
static SCRIPT: Shared<Script> = Shared::new(Script {
    steps: [Step {
        call: [0; 11],
        result: 0,
    }; 200],
    count: 0,
});

impl Script {
    /// Adds a call.
    fn add(&mut self, call: Registers, result: u64) {
        self.steps[self.count] = Step { call, result };
        self.count += 1;
    }

    /// Adds a call without a message that must succeed.
    fn good(&mut self, number: u64, arguments: [u64; 5]) {
        self.add(plain(number, arguments), 0);
    }
}

/// Gives up its turns for ever.
extern "C" fn idle(_: u64) -> ! {
    loop {
        kernel::yield_now();
    }
}

/// No call changes any of the registers, whether it succeeds or fails. This makes every
/// call that returns at once.
fn every_call(size: u64, iommu: iommu::Kind) {
    let mut kit = Kit::new();
    // SAFETY: no other Thread reads it now.
    let script = unsafe { &mut *SCRIPT.0.get() };
    script.count = 0;
    // With only zeros, all fail but `yield`. Not all of the numbers are calls.
    for number in (0..=40).chain([999, number::DEBUG_WRITE - 1, u64::MAX]) {
        let is_good = number == number::YIELD;
        script.add(plain(number, [0; 5]), if is_good { 0 } else { ANY_ERROR });
    }

    let other = kit.thread(HIGHEST, idle, 0).raw();
    // It is mapped, so PageTables for the addresses near it exist.
    let (page, _) = kit.page();
    let table = kit.object(object::PAGE_TABLE, 0).raw();
    let [near, copy, moved, part] = [
        kit.address(1),
        kit.slot().raw(),
        kit.slot().raw(),
        kit.slot().raw(),
    ];
    let [endpoint, notification, reply] = [(); 3].map(|()| kit.slot().raw());
    // Nothing else is near this one.
    let far = 0x300_0000_0000;
    let [table_slot, space, untyped] = [TABLE, SPACE, UNTYPED].map(SlotName::raw);
    for (kind, slot) in [
        (object::ENDPOINT, endpoint),
        (object::NOTIFICATION, notification),
        (object::REPLY, reply),
    ] {
        script.good(number::RETYPE, [untyped, kind, 0, 1, slot]);
    }
    script.good(number::COPY, [page.raw(), copy, DATA, 0, 0]);
    script.good(number::MOVE, [copy, moved, 0, 0, 0]);
    script.good(number::MAP_PAGE, [moved, space, near, DATA, 0]);
    script.good(number::UNMAP, [moved, 0, 0, 0, 0]);
    script.good(number::DELETE, [moved, 0, 0, 0, 0]);
    script.good(number::MAP_TABLE, [table, space, far, 0, 0]);
    script.good(number::UNMAP, [table, 0, 0, 0, 0]);
    script.good(number::ATTACH, [other, 1, table_slot, 0, 0]);
    script.good(number::ATTACH, [other, 3, endpoint, 0, 0]);
    script.good(number::START, [other, 0, 0, 0, 0]);
    script.good(number::YIELD, [0; 5]);
    script.good(number::SET_PRIORITY, [other, 5, 0, 0, 0]);
    script.good(number::STOP, [other, 0, 0, 0, 0]);
    script.good(number::SET_REGISTERS, [other, 0x1000, 0, 0, 0]);
    script.good(number::SIGNAL, [notification, 0, 0, 0, 0]);
    script.good(number::WAIT, [notification, 0, 0, 0, 0]);
    script.good(number::SIGNAL, [notification, 0, 0, 0, 0]);
    let endpoint_slot = SlotName::from_raw(endpoint);
    let reply_slot = SlotName::from_raw(reply);
    let receive = passing(number::RECV, endpoint_slot, 0, [0; 4], reply, notification);
    script.add(receive, 0);
    script.good(number::SIGNAL, [notification, 0, 0, 0, 0]);
    // Nobody waits for this answer. That is an error only for `reply`.
    let mut receive = receive;
    receive[0] = number::REPLY_RECV;
    script.add(receive, 0);
    let answer = passing(number::REPLY, reply_slot, 0, [0; 4], 0, 0);
    script.add(answer, Error::NoCaller.number());
    script.good(number::REVOKE, [endpoint, 0, 0, 0, 0]);
    script.good(number::NARROW, [PORTS, part, 0x40, 4, 0]);
    script.good(number::PORT_IN, [PORTS, 0x61, 1, 0, 0]);
    // The mode in which the old timer waits.
    script.good(number::PORT_OUT, [part, 0x43, 1, 0x30, 0]);
    script.good(number::DELETE, [part, 0, 0, 0, 0]);
    script.good(number::BIND, [INTERRUPTS, TIMER, notification, 0, 0]);
    script.good(number::ACKNOWLEDGE, [INTERRUPTS, TIMER, 0, 0, 0]);
    script.good(number::BIND, [INTERRUPTS, TIMER, 0, 0, 0]);
    let device_space = kit.object(object::DEVICE_SPACE, 0).raw();
    let connect = |space| plain(number::CONNECT_DEVICE, [DEVICES, NO_DEVICE, space, 0, 0]);
    let (result, message) = match iommu {
        iommu::Kind::Amd => (0, 0),
        // QEMU's table names only devices that exist.
        iommu::Kind::Intel | iommu::Kind::RefusesAll => {
            let refused = Error::InvalidDevice.number();
            (refused, Error::NotConnected.number())
        }
        iommu::Kind::None => (Error::NoIommu.number(), 0),
    };
    script.add(connect(device_space), result);
    let message_of = plain(number::MESSAGE_OF, [INTERRUPTS, 128, DEVICES, NO_DEVICE, 0]);
    script.add(message_of, message);
    script.add(connect(0), result);
    // Nobody is connected, and the second one ends the time.
    script.good(number::SET_TIMER, [INTERRUPTS, 176, 1_000_000_000, 0, 0]);
    script.good(number::SET_TIMER, [INTERRUPTS, 176, 0, 0, 0]);
    for byte in b"ktest: this line was printed with values in all registers\n" {
        script.good(number::DEBUG_WRITE, [u64::from(*byte), 0, 0, 0, 0]);
    }

    FINISHED.store(0, Ordering::SeqCst);
    let plan = Plan {
        size,
        rounds: script.count as u64,
        seed: 0,
        work: Work::Script,
    };
    let thread = watcher(&mut kit, 1, HIGHEST, plan);
    assert_eq!(kernel::start(thread), Ok(()));
    wait_for_watchers(1);
    kit.finish();
}

// Tests of new Threads.

/// Where Threads report to the first Thread: messages and faults.
struct Desk {
    /// The Endpoint.
    endpoint: SlotName,
    /// A capability for it that carries faults, with the badge [`WATCHED`].
    faults: SlotName,
    /// The Reply for the faults.
    reply: SlotName,
}

/// The badge of faults.
const WATCHED: u64 = 7;
/// The label of a message from a Thread that has come to its end.
const DONE: u64 = 0xd0e;

/// The slot of the Endpoint to which [`finish`] sends.
static ENDPOINT: AtomicU64 = AtomicU64::new(0);

/// The end of Threads in assembly code. Sends the numbers in `rdx`, `r10`, `r8` and `r9`
/// to the first Thread, with the label [`DONE`].
#[unsafe(naked)]
extern "C" fn finish() -> ! {
    naked_asm!(
        "mov rdi, [rip + {endpoint}]",
        "mov esi, {DONE}",
        "xor r12d, r12d",
        "mov eax, {SEND}",
        "syscall",
        "2: mov eax, {YIELD}",
        "syscall",
        "jmp 2b",
        endpoint = sym ENDPOINT,
        DONE = const DONE,
        SEND = const number::SEND,
        YIELD = const number::YIELD,
    )
}

impl Desk {
    /// Makes the objects.
    fn new(kit: &mut Kit) -> Self {
        let endpoint = kit.object(object::ENDPOINT, 0);
        let reply = kit.object(object::REPLY, 0);
        let faults = kit.slot();
        let copy = kernel::copy(endpoint, faults, rights::WRITE, WATCHED);
        assert_eq!(copy, Ok(()));
        ENDPOINT.store(endpoint.raw(), Ordering::SeqCst);
        Self {
            endpoint,
            faults,
            reply,
        }
    }

    /// Starts a Thread and waits for what it reports.
    fn run(&self, thread: SlotName) -> Received {
        assert_eq!(kernel::attach(thread, 3, self.faults), Ok(()));
        assert_eq!(kernel::start(thread), Ok(()));
        self.next()
    }

    /// Prepares a Thread again and lets it run other code, without a stack.
    fn run_at(&self, thread: SlotName, entry: extern "C" fn(u64) -> !, argument: u64) -> Received {
        assert_eq!(kernel::stop(thread), Ok(()));
        let entry = entry as *const () as u64;
        assert_eq!(kernel::set_registers(thread, entry, 0, argument), Ok(()));
        self.run(thread)
    }

    /// Waits for the next report.
    fn next(&self) -> Received {
        match kernel::recv(self.endpoint, self.reply.raw(), 0) {
            Ok(received) => received,
            Err(error) => panic!("unexpected error {error:?}"),
        }
    }

    /// Answers a fault. The Thread continues if the label is 0.
    fn answer(&self, label: u64) {
        let answer = kernel::reply(self.reply, Message::new(label, &[]));
        assert_eq!(answer, Ok(()));
    }
}

/// Where the next forbidden instruction is, as the Thread itself has found out.
static CULPRIT: AtomicU64 = AtomicU64::new(0);

/// Checks that this is a fault of the watched Thread, at the address in [`CULPRIT`].
fn expect_fault(report: Received, fault: u64) {
    let culprit = CULPRIT.load(Ordering::SeqCst);
    assert_eq!(
        (report.badge, report.label, report.words),
        (WATCHED, FAULT, [fault, 0, 0, culprit]),
        "expected fault {fault} at {culprit:#x}"
    );
}

/// How many registers [`probe`] keeps: `rax`, `rbx`, `rcx`, `rdx`, `rsi`, `rdi`, `rbp`,
/// `rsp`, `r8` to `r15`, and the flags.
const PROBED: usize = 17;

/// What [`probe`] finds.
#[repr(C, align(64))]
struct Probe {
    /// The floating point and vector registers, and the bases.
    image: Image,
    /// What it should look at, as bits of [`what`].
    what: u64,
    /// The other registers.
    registers: [u64; PROBED],
    /// A small stack.
    stack: [u64; 16],
}

/// The result of [`probe`].
static PROBE: Shared<Probe> = Shared::new(Probe {
    image: Image([0; WORDS]),
    what: 0,
    registers: [0; PROBED],
    stack: [0; 16],
});

/// Stores all registers as the Thread finds them, before anything else can change them.
#[unsafe(naked)]
extern "C" fn probe(_: u64) -> ! {
    naked_asm!(
        "mov [rip + {probe} + {registers}], rax",
        "mov [rip + {probe} + {registers} + 8], rbx",
        "mov [rip + {probe} + {registers} + 16], rcx",
        "mov [rip + {probe} + {registers} + 24], rdx",
        "mov [rip + {probe} + {registers} + 32], rsi",
        "mov [rip + {probe} + {registers} + 40], rdi",
        "mov [rip + {probe} + {registers} + 48], rbp",
        "mov [rip + {probe} + {registers} + 56], rsp",
        "mov [rip + {probe} + {registers} + 64], r8",
        "mov [rip + {probe} + {registers} + 72], r9",
        "mov [rip + {probe} + {registers} + 80], r10",
        "mov [rip + {probe} + {registers} + 88], r11",
        "mov [rip + {probe} + {registers} + 96], r12",
        "mov [rip + {probe} + {registers} + 104], r13",
        "mov [rip + {probe} + {registers} + 112], r14",
        "mov [rip + {probe} + {registers} + 120], r15",
        "lea rsp, [rip + {probe} + {registers} + 128 + 8]",
        "pushfq",
        "lea rsp, [rip + {probe} + {stack} + 128]",
        "lea rbx, [rip + {probe}]",
        "mov rcx, [rbx + {what}]",
        "call {store}",
        "jmp {finish}",
        probe = sym PROBE,
        registers = const offset_of!(Probe, registers),
        stack = const offset_of!(Probe, stack),
        what = const offset_of!(Probe, what),
        store = sym store,
        finish = sym finish,
    )
}

/// Runs a prepared Thread, whose first instructions must be [`probe`], and checks that it
/// has the first values in all registers.
fn check_first_values(desk: &Desk, thread: SlotName, size: u64, stack: u64, argument: u64) {
    // `movq` also shows that no old mistake of x87 is left.
    let what = usable(size) | what::MMX;
    // SAFETY: the Thread that uses it does not run yet.
    let probe = unsafe { &mut *PROBE.0.get() };
    probe.what = what;
    probe.image.0.fill(u64::MAX);
    let report = desk.run(thread);
    assert_eq!((report.badge, report.label), (0, DONE), "{report:x?}");
    // SAFETY: the Thread has sent its message, and does not use it any more.
    let found = unsafe { &*PROBE.0.get() };
    if let Some(difference) = FIRST_VALUES.difference(&found.image, what) {
        panic!("a new Thread of size {size} has old values: {difference:x?}");
    }
    let mut expected = [0; PROBED];
    expected[5] = argument;
    expected[7] = stack;
    // Interrupts are on. Bit 1 is always 1.
    expected[16] = 1 << 9 | 1 << 1;
    assert_eq!(found.registers, expected, "registers of a new Thread");
}

/// Nothing in this program uses x87 or the bases before these tests, and no part uses
/// more than 128 bits of a vector register. So the first Thread still has its first
/// values there.
fn first_program() {
    let what = usable(11);
    let found = look(what);
    for part in &PARTS {
        // Compiled code can have used these.
        if ["mxcsr", "xmm", "ymm"].contains(&part.name) || part.needs & !what != 0 {
            continue;
        }
        for register in 0..part.count {
            let place = part.start + register * part.step;
            let [expected, found] = [FIRST_VALUES.0[place], found[place]].map(|v| v & part.bits);
            assert_eq!(
                found, expected,
                "{} {register} of the first Thread",
                part.name
            );
        }
    }
    // The lowest bits collect the mistakes that have happened.
    assert_eq!(found[MXCSR] & 0xffc0, 0x1f80);
    if features().has_avx {
        assert!((0..16).all(|register| found[ZMM + 8 * register + 2..][..2] == [0, 0]));
    }
    assert_eq!(
        xgetbv(),
        expected_xgetbv(11),
        "the first Thread has size 11"
    );
    if features().has_avx {
        assert!(features().has_xgetbv, "the kernel hides AVX");
    }
}

/// Lets two Threads fill all registers again and again, as numbers 6 and 7. They work
/// until the kit is finished.
fn start_neighbours(kit: &mut Kit) {
    for index in [6, 7] {
        let plan = Plan {
            size: mixed_size(index),
            rounds: FOR_EVER,
            seed: index * 1_000_002,
            work: Work::Yield,
        };
        let thread = watcher(kit, index, HIGHEST, plan);
        assert_eq!(kernel::start(thread), Ok(()));
    }
    wait_for_neighbours();
}

/// Waits until both neighbours have worked again. If one of them has lost a value, it has
/// ended the test, and if one has caused a fault, this takes too long.
fn wait_for_neighbours() {
    let rounds = || [6, 7].map(|index: usize| ROUNDS[index].load(Ordering::SeqCst));
    let before = rounds();
    // The first new round can have started before.
    wait_until("the neighbours have worked", || {
        rounds().iter().zip(before).all(|(now, old)| *now > old + 1)
    });
}

/// A new Thread has the specified values, whether it was prepared or not, and so has one
/// that is prepared again after it had others.
fn first_values(size: u64) {
    let mut kit = Kit::new();
    let desk = Desk::new(&mut kit);
    start_neighbours(&mut kit);

    // Prepared by `set_registers`.
    let thread = kit.thread_from(UNTYPED, size, HIGHEST, probe, 0x1234);
    let probe_address = probe as *const () as u64;
    let prepare = |thread, argument| {
        let stack = 0x5678;
        let result = kernel::set_registers(thread, probe_address, stack, argument);
        assert_eq!(result, Ok(()));
        check_first_values(&desk, thread, size, stack, argument);
    };
    prepare(thread, 1);

    // Again, after each way to use the registers.
    let mut plan = Plan {
        size,
        rounds: 1,
        seed: 0,
        work: Work::Do(plain(number::STOP, [kit.next_slot().raw(), 0, 0, 0, 0])),
    };
    let used = watcher(&mut kit, 1, HIGHEST, plan);
    let entry = watch as *const () as u64;
    // Its stack is the last thing that was mapped, one Page before the next address.
    let top = kit.address(0) - PAGE - 8;
    for style in 0..Style::ALL.len() as u64 {
        plan.seed = 2 * style;
        // SAFETY: the Thread is Stopped.
        unsafe { PLANS[1].0.get().write(plan) };
        assert_eq!(kernel::set_registers(used, entry, top, 1), Ok(()));
        assert_eq!(kernel::start(used), Ok(()));
        // It stops itself while its values are in the registers.
        wait_until("the Thread stops", || {
            kernel::set_registers(used, probe_address, 0x5678, 2) != Err(Error::NotStopped)
        });
        check_first_values(&desk, used, size, 0x5678, 2);
        assert_eq!(kernel::stop(used), Ok(()));
    }

    // Not prepared at all, so it starts at address 0 without a stack.
    let (page, address) = kit.page();
    // `jmp [rip]`, followed by the address to go to. This changes no register.
    let code = [0x0000_25ff_u64, probe_address];
    // SAFETY: the Page is mapped there, and nobody else uses it.
    unsafe { (address as *mut u64).write_volatile(code[0]) };
    // SAFETY: as above. The jump has 6 bytes.
    unsafe { ((address + 6) as *mut u64).write_unaligned(code[1]) };
    let executable = kit.slot();
    let access = rights::READ | rights::EXTRA;
    assert_eq!(kernel::copy(page, executable, access, 0), Ok(()));
    kit.map(executable, SPACE, 0, access);
    let raw = kit.object(object::THREAD, size);
    assert_eq!(kernel::attach(raw, 1, TABLE), Ok(()));
    assert_eq!(kernel::attach(raw, 2, SPACE), Ok(()));
    assert_eq!(kernel::set_priority(raw, HIGHEST), Ok(()));
    check_first_values(&desk, raw, size, 0, 0);
    assert_eq!(kernel::stop(raw), Ok(()));
    wait_for_neighbours();
    kit.finish();
}

/// 1.0 and 3.0 as numbers of 32 bits.
static ONE: u32 = 0x3f80_0000;
/// See [`ONE`].
static THREE: u32 = 0x4040_0000;
/// 0.0 as a number of 32 bits.
static ZERO: u32 = 0;
/// Where [`divide`] stores a number of 80 bits.
static QUOTIENT: Shared<[u64; 2]> = Shared::new([0; 2]);

/// Divides 1 by 0 and by 3, with SSE and x87. Reports both results of SSE, the status
/// word of x87, and 1 / 0 by x87.
#[unsafe(naked)]
extern "C" fn divide(_: u64) -> ! {
    naked_asm!(
        "movss xmm0, [rip + {one}]", "divss xmm0, [rip + {zero}]", "movd edx, xmm0",
        "movss xmm0, [rip + {one}]", "divss xmm0, [rip + {three}]", "movd r10d, xmm0",
        "fld1", "fdiv dword ptr [rip + {three}]",
        "fstp tbyte ptr [rip + {quotient}]",
        "fld1", "fdiv dword ptr [rip + {zero}]",
        "fwait",
        "fnstsw ax", "movzx r8d, ax",
        "fstp dword ptr [rip + {quotient} + 12]",
        "mov r9d, [rip + {quotient} + 12]",
        "jmp {finish}",
        one = sym ONE, zero = sym ZERO, three = sym THREE,
        quotient = sym QUOTIENT,
        finish = sym finish,
    )
}

/// Without any setup, dividing by zero gives infinity and no fault, and results have all
/// the bits that the registers can hold.
fn default_settings(size: u64) {
    let mut kit = Kit::new();
    let desk = Desk::new(&mut kit);
    let thread = kit.thread_from(UNTYPED, size, HIGHEST, divide, 0);
    let report = desk.run(thread);
    assert_eq!(report.label, DONE, "{report:x?}");
    let infinity = 0x7f80_0000;
    let [by_zero, by_three, status, x87_by_zero] = report.words;
    assert_eq!((by_zero, by_three), (infinity, 0x3eaa_aaab));
    // A division by zero (bit 2) and a rounded result (bit 5), but no fault (bit 7).
    assert_eq!((status & 0xff, x87_by_zero), (1 << 2 | 1 << 5, infinity));
    // SAFETY: the Thread does not use it any more.
    let quotient = unsafe { QUOTIENT.0.get().read() };
    let expected = (0xaaaa_aaaa_aaaa_aaab, 0x3ffd);
    assert_eq!((quotient[0], quotient[1] & 0xffff), expected);
    kit.finish();
}

// Tests of the size of a Thread.

/// `retype` accepts exactly the specified sizes, and each object takes that much RAM.
fn sizes_of_threads() {
    let mut kit = Kit::new();
    let slot = kit.slot();
    let has_large = features().has_large_threads;
    for size in (0..=64).chain([1 << 8 | 11, 1 << 32 | 11, 1 << 32, 1 << 63, u64::MAX]) {
        let result = kernel::retype(UNTYPED, object::THREAD, size, 1, slot);
        let is_allowed = matches!(size, 0 | 11) || size == 12 && has_large;
        let expected = if is_allowed {
            Ok(())
        } else {
            Err(Error::InvalidSize)
        };
        assert_eq!(result, expected, "a Thread of size {size}");
        assert_eq!(kernel::delete(slot), Ok(()));
    }
    // The size is checked before the slots are looked at.
    let empty = kit.slot();
    let result = kernel::retype(empty, object::THREAD, 12, 1, slot);
    let expected = if has_large {
        Error::EmptySlot
    } else {
        Error::InvalidSize
    };
    assert_eq!(result, Err(expected));

    // How many fit into an Untyped.
    let mut fits = |bytes: u64, sizes: &[u64]| {
        let block = kit.object(object::UNTYPED, bytes);
        for size in sizes {
            kit.object_from(block, object::THREAD, *size);
        }
        // Not even the smallest object fits after them.
        let slot = kit.slot();
        let full = kernel::retype(block, object::ENDPOINT, 0, 1, slot);
        assert_eq!(full, Err(Error::NotEnoughRam), "after Threads of {sizes:?}");
        assert_eq!(kernel::revoke(block), Ok(()));
    };
    fits(11, &[11]);
    fits(11, &[0]);
    fits(12, &[0, 11]);
    fits(13, &[11, 11, 0, 0]);
    if has_large {
        fits(12, &[12]);
        fits(13, &[12, 12]);
        // The second one starts at a multiple of its size.
        fits(13, &[11, 12]);
        fits(13, &[12, 11, 11]);
        let block = kit.object(object::UNTYPED, 11);
        let result = kernel::retype(block, object::THREAD, 12, 1, slot);
        assert_eq!(result, Err(Error::NotEnoughRam));
    }
    kit.finish();
}

/// Threads of every size are handled in the same way.
fn like_any_thread(size: u64) {
    let mut kit = Kit::new();
    let desk = Desk::new(&mut kit);
    let thread = kit.object(object::THREAD, size);
    assert_eq!(kernel::start(thread), Err(Error::NotConfigured));
    assert_eq!(kernel::attach(thread, 1, TABLE), Ok(()));
    assert_eq!(kernel::start(thread), Err(Error::NotConfigured));
    assert_eq!(kernel::attach(thread, 2, TABLE), Err(Error::WrongKind));
    assert_eq!(kernel::attach(thread, 2, SPACE), Ok(()));
    for index in [0, 4, 5, 63] {
        let result = kernel::attach(thread, index, TABLE);
        assert_eq!(result, Err(Error::InvalidSlot));
    }
    let inside = SlotName::new(thread.index() as u32, 1);
    assert_eq!(kernel::delete(inside), Err(Error::WrongKind));
    let result = kernel::set_priority(thread, HIGHEST + 1);
    assert_eq!(result, Err(Error::InvalidPriority));
    assert_eq!(kernel::set_priority(thread, HIGHEST), Ok(()));

    // A capability for it can be copied and moved, and the Thread lives on.
    let [copy, moved] = [(); 2].map(|()| kit.slot());
    assert_eq!(kernel::copy(thread, copy, 0, 0), Ok(()));
    assert_eq!(kernel::move_cap(copy, moved), Ok(()));
    let entry = divide as *const () as u64;
    for round in 0..2 {
        let name = [thread, moved][round];
        assert_eq!(kernel::set_registers(name, entry, 0, 0), Ok(()));
        assert_eq!(desk.run(name).label, DONE);
        let refused = kernel::set_registers(thread, entry, 0, 0);
        assert_eq!(refused, Err(Error::NotStopped));
        assert_eq!(kernel::start(name), Ok(()), "it runs already");
        assert_eq!(kernel::stop(name), Ok(()));
        assert!(is_stopped(thread));
    }
    assert_eq!(kernel::delete(moved), Ok(()));
    assert!(is_stopped(thread));
    // The copy is a child, but not the only capability.
    assert_eq!(kernel::delete(thread), Ok(()));
    assert_eq!(kernel::start(thread), Err(Error::EmptySlot));
    kit.finish();
}

/// Makes a Thread that writes the address of an instruction to [`CULPRIT`], executes it,
/// and reports `rax` and `rdx`.
macro_rules! attempt {
    ($($code:literal),+) => {{
        /// See [`attempt`].
        #[unsafe(naked)]
        extern "C" fn attempt(_: u64) -> ! {
            naked_asm!(
                "lea rax, [rip + 2f]",
                "mov [rip + {culprit}], rax",
                "xor eax, eax", "xor ecx, ecx", "xor edx, edx",
                "2:",
                $($code,)+
                "mov r10, rdx",
                "mov rdx, rax",
                "jmp {finish}",
                culprit = sym CULPRIT,
                finish = sym finish,
            )
        }
        attempt as extern "C" fn(u64) -> !
    }};
}

/// A Thread can use what `xgetbv` shows, and gets fault 6 for the rest. That does not harm
/// others.
fn what_can_be_used(size: u64) {
    let mut kit = Kit::new();
    let desk = Desk::new(&mut kit);
    start_neighbours(&mut kit);
    let thread = kit.thread_from(UNTYPED, size, HIGHEST, probe, 0);
    let features = features();
    let usable = usable(size);
    let [has_avx, has_avx512] = [what::AVX, what::AVX512].map(|bit| usable & bit != 0);
    let attempts = [
        ("x87", true, attempt!("fld1")),
        ("MMX", true, attempt!("paddb mm7, mm7")),
        ("SSE", true, attempt!("xorps xmm15, xmm15")),
        ("SSE2", true, attempt!("paddb xmm15, xmm15")),
        ("AVX", has_avx, attempt!("vxorps ymm15, ymm15, ymm15")),
        (
            "AVX with 128 bits",
            has_avx,
            attempt!("vxorps xmm1, xmm1, xmm1"),
        ),
        ("AVX without a register", has_avx, attempt!("vzeroupper")),
        (
            "AVX2",
            has_avx && features.has_avx2,
            attempt!("vpaddb ymm3, ymm3, ymm3"),
        ),
        ("zmm0", has_avx512, attempt!("vpxord zmm0, zmm0, zmm0")),
        ("zmm31", has_avx512, attempt!("vpxord zmm31, zmm31, zmm31")),
        ("k1", has_avx512, attempt!("kmovw k1, eax")),
        ("xgetbv", features.has_xgetbv, attempt!("xgetbv")),
        ("wrfsbase", features.has_bases, attempt!("wrfsbase rax")),
        ("wrgsbase", features.has_bases, attempt!("wrgsbase rax")),
        ("rdfsbase", features.has_bases, attempt!("rdfsbase rax")),
        ("rdgsbase", features.has_bases, attempt!("rdgsbase rax")),
        // The specification says that nobody can use these three.
        (
            "tilerelease of AMX",
            false,
            attempt!(".byte 0xc4, 0xe2, 0x78, 0x49, 0xc0"),
        ),
        (
            "mov r16, rax of APX",
            false,
            attempt!(".byte 0xd5, 0x18, 0x89, 0xc0"),
        ),
        ("rdpkru", false, attempt!(".byte 0x0f, 0x01, 0xee")),
    ];
    for (name, is_allowed, code) in attempts {
        let report = desk.run_at(thread, code, 0);
        if is_allowed {
            let is_done = (report.badge, report.label) == (0, DONE);
            assert!(
                is_done,
                "a Thread of size {size} cannot use {name}: {report:x?}"
            );
            if name == "xgetbv" {
                let [low, high, ..] = report.words;
                assert_eq!(Some(high << 32 | low), expected_xgetbv(size));
            }
        } else {
            assert_eq!(
                report.label, FAULT,
                "a Thread of size {size} can use {name}"
            );
            expect_fault(report, 6);
            desk.answer(1);
            assert!(is_stopped(thread));
        }
        wait_for_neighbours();
    }
    kit.finish();
}

// Tests of Threads that end.

/// A Thread that is stopped with values in the registers has them when it is started
/// again, whoever has stopped it.
fn stopped() {
    // They stop themselves.
    let mut kit = Kit::new();
    start_neighbours(&mut kit);
    FINISHED.store(0, Ordering::SeqCst);
    const ROUNDS: u64 = 8;
    let threads = [1, 2].map(|index| {
        let itself = kit.next_slot().raw();
        let plan = Plan {
            size: mixed_size(index),
            rounds: ROUNDS,
            seed: index * 1_000_002,
            work: Work::Do(plain(number::STOP, [itself, 0, 0, 0, 0])),
        };
        watcher(&mut kit, index, HIGHEST, plan)
    });
    wait_until("the Threads have been started often enough", || {
        for thread in threads {
            assert_eq!(kernel::start(thread), Ok(()));
        }
        FINISHED.load(Ordering::SeqCst) >= 2
    });
    kit.finish();

    // This Thread stops them, right after their signal has woken it.
    let mut kit = Kit::new();
    FINISHED.store(0, Ordering::SeqCst);
    let notification = kit.object(object::NOTIFICATION, 0);
    let threads = [1, 2, 3].map(|index| {
        let plan = Plan {
            size: mixed_size(index),
            rounds: ROUNDS,
            seed: index * 1_000_002,
            work: Work::Do(plain(number::SIGNAL, [notification.raw(), 0, 0, 0, 0])),
        };
        watcher(&mut kit, index, 10, plan)
    });
    for seed in 0..ROUNDS * threads.len() as u64 {
        let thread = threads[seed as usize % threads.len()];
        let after = call_from_main(
            seed,
            &[
                plain(number::START, [thread.raw(), 0, 0, 0, 0]),
                plain(number::WAIT, [notification.raw(), 0, 0, 0, 0]),
                plain(number::STOP, [thread.raw(), 0, 0, 0, 0]),
            ],
        );
        assert!(after[..3].iter().all(|registers| registers[0] == 0));
    }
    // Each of them still has to compare its last values.
    for thread in threads {
        assert_eq!(kernel::set_priority(thread, HIGHEST), Ok(()));
        assert_eq!(kernel::start(thread), Ok(()));
    }
    wait_for_watchers(3);
    kit.finish();
}

/// How a Thread ends in [`ram_of_the_dead`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// It deletes the last capability for itself.
    DeletesItself,
    /// It revokes the Untyped that it was made from.
    RevokesItself,
    /// It is deleted right after it has woken the first Thread.
    WhileItsValuesAreThere,
    /// It is deleted while it waits for a signal.
    WhileItWaits,
}

/// A new Thread in the RAM of a dead one has the first values, however the old one has
/// ended and whatever it had in its registers. Others keep theirs.
fn ram_of_the_dead() {
    let ends = [
        End::DeletesItself,
        End::RevokesItself,
        End::WhileItsValuesAreThere,
        End::WhileItWaits,
    ];
    for (first, second) in sizes()
        .iter()
        .flat_map(|first| sizes().iter().map(move |second| (*first, *second)))
    {
        for (number, end) in (0..).zip(ends) {
            // Not blank.
            for style in [0, 1, 2] {
                reuse_ram(first, second, end, 8 * number + 2 * style);
            }
        }
    }
}

/// One case of [`ram_of_the_dead`]. `first` and `second` are the sizes.
fn reuse_ram(first: u64, second: u64, end: End, seed: u64) {
    let mut kit = Kit::new();
    let desk = Desk::new(&mut kit);
    let notification = kit.object(object::NOTIFICATION, 0);
    let neighbour = Plan {
        size: mixed_size(seed / 2),
        rounds: FOR_EVER,
        seed: 6_000_012,
        work: Work::Yield,
    };
    let neighbour = watcher(&mut kit, 6, HIGHEST, neighbour);
    assert_eq!(kernel::start(neighbour), Ok(()));
    let block = kit.object(object::UNTYPED, first.max(second));
    let itself = kit.next_slot();
    let (number, slot) = match end {
        End::DeletesItself => (number::DELETE, itself),
        End::RevokesItself => (number::REVOKE, block),
        End::WhileItsValuesAreThere => (number::SIGNAL, notification),
        End::WhileItWaits => (number::WAIT, notification),
    };
    let plan = Plan {
        size: first,
        rounds: 1,
        seed,
        work: Work::Do(plain(number, [slot.raw(), 0, 0, 0, 0])),
    };
    let priority = match end {
        End::WhileItsValuesAreThere | End::WhileItWaits => 10,
        _ => HIGHEST,
    };
    let old = watcher_from(&mut kit, block, 1, priority, plan);
    assert_eq!(old, itself);
    assert_eq!(kernel::start(old), Ok(()));
    match end {
        End::DeletesItself | End::RevokesItself => wait_until("the Thread has ended", || {
            kernel::set_priority(old, HIGHEST) == Err(Error::EmptySlot)
        }),
        End::WhileItsValuesAreThere => {
            // The neighbour would keep the Thread from running.
            assert_eq!(kernel::stop(neighbour), Ok(()));
            assert_eq!(kernel::wait(notification), Ok(1));
            assert_eq!(kernel::delete(old), Ok(()));
            assert_eq!(kernel::start(neighbour), Ok(()));
        }
        End::WhileItWaits => {
            assert_eq!(kernel::stop(neighbour), Ok(()));
            // This one can only run when the other one waits.
            let last = kit.object(object::NOTIFICATION, 0);
            let signals = Plan {
                size: second,
                work: Work::Do(plain(number::SIGNAL, [last.raw(), 0, 0, 0, 0])),
                ..plan
            };
            let below = watcher(&mut kit, 2, 5, signals);
            assert_eq!(kernel::start(below), Ok(()));
            assert_eq!(kernel::wait(last), Ok(1));
            assert_eq!(kernel::delete(old), Ok(()));
            assert_eq!(kernel::start(neighbour), Ok(()));
        }
    }
    assert_eq!(kernel::revoke(block), Ok(()));
    // Nothing is left in the block, so the new Thread starts where the old one did.
    let new = kit.thread_from(block, second, HIGHEST, probe, 0);
    let entry = probe as *const () as u64;
    assert_eq!(kernel::set_registers(new, entry, 0x5678, 3), Ok(()));
    check_first_values(&desk, new, second, 0x5678, 3);
    assert_eq!(ROUNDS[1].load(Ordering::SeqCst), 0, "it survived: {end:?}");
    let rounds = ROUNDS[6].load(Ordering::SeqCst);
    wait_until("the neighbour has worked", || {
        ROUNDS[6].load(Ordering::SeqCst) > rounds + 1
    });
    kit.finish();
}

// Tests of what x87 remembers, and of mistakes in calculations.

/// What [`remember`] reads.
static OPERANDS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Where [`remember`] stores the result of `fnstenv`, 32 bytes for each Thread.
static RECORDS: Shared<[u64; 8]> = Shared::new([0; 8]);

/// Executes one x87 instruction, a different one for each `index`, and gives up its turn
/// three times. Then it reports the processor's record of the last one: its address, the
/// address of its data, and its opcode. The last number is the true address, with the
/// index in the upper 8 bits.
#[unsafe(naked)]
extern "C" fn remember(index: u64) -> ! {
    naked_asm!(
        "fninit",
        "test edi, edi", "jnz 4f",
        "lea r14, [rip + 2f]",
        "2: fld dword ptr [rip + {operands}]",
        "jmp 5f",
        "4: lea r14, [rip + 3f]",
        "3: fild qword ptr [rip + {operands} + 8]",
        "5: mov r13d, 3",
        "6: mov eax, {YIELD}", "syscall",
        "dec r13d", "jnz 6b",
        "mov eax, edi", "shl eax, 5",
        "lea rbx, [rip + {records}]", "add rbx, rax",
        "fnstenv [rbx]",
        "mov edx, [rbx + 12]",
        "mov r10d, [rbx + 20]",
        "mov r8d, [rbx + 16]", "shr r8d, 16", "and r8d, 0x7ff",
        "mov r9, rdi", "shl r9, 56", "or r9, r14",
        "jmp {finish}",
        operands = sym OPERANDS,
        records = sym RECORDS,
        YIELD = const number::YIELD,
        finish = sym finish,
    )
}

/// The record of the last x87 instruction shows one of the Thread itself, or 0, but never
/// one of another Thread. Those that have executed none see only zeros: the neighbours
/// check that.
fn last_instruction() {
    let mut kit = Kit::new();
    let desk = Desk::new(&mut kit);
    start_neighbours(&mut kit);
    let threads =
        [0, 1].map(|index| kit.thread_from(UNTYPED, mixed_size(index), HIGHEST, remember, index));
    for thread in threads {
        assert_eq!(kernel::attach(thread, 3, desk.faults), Ok(()));
        assert_eq!(kernel::start(thread), Ok(()));
    }
    for _ in threads {
        let report = desk.next();
        assert_eq!(report.label, DONE, "{report:x?}");
        let [address, data, opcode, truth] = report.words;
        let index = (truth >> 56) as usize;
        let own_data = &raw const OPERANDS[index] as u64;
        // `fnstenv` stores the lower halves of the addresses.
        let own = [
            truth & 0xffff_ffff,
            own_data & 0xffff_ffff,
            [0x105, 0x72d][index],
        ];
        for (found, own) in [address, data, opcode].into_iter().zip(own) {
            assert!(
                found == 0 || found == own,
                "{found:#x} is not from {own:#x}"
            );
        }
    }
    wait_for_neighbours();
    kit.finish();
}

/// `mxcsr` for a Thread that wants a fault when it divides by zero.
static STRICT_MXCSR: u32 = 0x1f80 & !(1 << 9);
/// The x87 control word for the same.
static STRICT_CONTROL: u16 = 0x037f & !(1 << 2);

/// Sixteen numbers of 32 bits, for one vector register.
#[repr(C, align(64))]
struct Lanes([AtomicU64; 8]);

/// 1.0, sixteen times.
static ONES: Lanes = Lanes([const { AtomicU64::new(0x3f80_0000_3f80_0000) }; 8]);
/// What [`divide_strictly`] divides by.
static DIVISORS: Lanes = Lanes([const { AtomicU64::new(0) }; 8]);
/// Its results.
static QUOTIENTS: Lanes = Lanes([const { AtomicU64::new(0) }; 8]);

/// Divides [`ONES`] by [`DIVISORS`], and wants a fault for a division by zero. `width` is
/// 0 for SSE, 1 for AVX and 2 for AVX-512.
#[unsafe(naked)]
extern "C" fn divide_strictly(width: u64) -> ! {
    naked_asm!(
        "ldmxcsr [rip + {strict}]",
        "cmp edi, 1", "je 3f", "ja 4f",
        "movaps xmm9, [rip + {ones}]",
        "lea rax, [rip + 6f]", "mov [rip + {culprit}], rax",
        "6: divps xmm9, [rip + {divisors}]",
        "movaps [rip + {quotients}], xmm9",
        "jmp 5f",
        "3:",
        "vmovaps ymm9, [rip + {ones}]",
        "lea rax, [rip + 7f]", "mov [rip + {culprit}], rax",
        "7: vdivps ymm8, ymm9, [rip + {divisors}]",
        "vmovaps [rip + {quotients}], ymm8",
        "jmp 5f",
        "4:",
        "vmovaps zmm19, [rip + {ones}]",
        "lea rax, [rip + 8f]", "mov [rip + {culprit}], rax",
        "8: vdivps zmm18, zmm19, [rip + {divisors}]",
        "vmovaps [rip + {quotients}], zmm18",
        "5: jmp {finish}",
        strict = sym STRICT_MXCSR,
        ones = sym ONES, divisors = sym DIVISORS, quotients = sym QUOTIENTS,
        culprit = sym CULPRIT,
        finish = sym finish,
    )
}

/// A mistake in a calculation with vectors is fault 19, at the instruction that made it. It
/// comes again until the handler has repaired its cause.
fn vector_mistakes() {
    if features().is_emulated {
        // QEMU never causes this fault. `Features::report` says so.
        return;
    }
    let mut kit = Kit::new();
    let desk = Desk::new(&mut kit);
    start_neighbours(&mut kit);
    for size in sizes() {
        let usable = usable(*size);
        let has_width = [true, usable & what::AVX != 0, usable & what::AVX512 != 0];
        let thread = kit.thread_from(UNTYPED, *size, HIGHEST, probe, 0);
        for (width, _) in (0..).zip(has_width).filter(|(_, is_there)| *is_there) {
            for divisor in &DIVISORS.0 {
                divisor.store(0, Ordering::SeqCst);
            }
            // The handler repairs nothing at first.
            expect_fault(desk.run_at(thread, divide_strictly, width), 19);
            for _ in 0..3 {
                desk.answer(0);
                expect_fault(desk.next(), 19);
                wait_for_neighbours();
            }
            // Now it changes 0.0 to 2.0, and the same instruction succeeds.
            for divisor in &DIVISORS.0 {
                divisor.store(0x4000_0000_4000_0000, Ordering::SeqCst);
            }
            desk.answer(0);
            let report = desk.next();
            assert_eq!(report.label, DONE, "{report:x?}");
            let half = 0x3f00_0000_3f00_0000;
            let words = 2 << width;
            for quotient in &QUOTIENTS.0[..words] {
                assert_eq!(quotient.load(Ordering::SeqCst), half);
            }
        }
        for divisor in &DIVISORS.0 {
            divisor.store(0, Ordering::SeqCst);
        }
        // With another answer it is Stopped, and it can be used again.
        expect_fault(desk.run_at(thread, divide_strictly, 0), 19);
        give_up_and_reuse(&desk, thread, *size, 19);
        fault_without_handler(&mut kit, *size, divide_strictly, 0);
    }
    wait_for_neighbours();
    kit.finish();
}

/// Answers a fault with a label that is not 0. The Thread is Stopped then. Started without
/// new registers it has the same fault, and with new ones it has the first values.
fn give_up_and_reuse(desk: &Desk, thread: SlotName, size: u64, fault: u64) {
    desk.answer(1);
    // `start` does something only for a Stopped Thread. This one repeats its fault.
    expect_fault(desk.run(thread), fault);
    desk.answer(1);
    assert!(is_stopped(thread));
    let entry = probe as *const () as u64;
    assert_eq!(kernel::set_registers(thread, entry, 0, 9), Ok(()));
    check_first_values(desk, thread, size, 0, 9);
}

/// Lets a new Thread run code that causes a fault, with no Endpoint for it. The kernel
/// stops the Thread, and nobody else.
fn fault_without_handler(kit: &mut Kit, size: u64, code: extern "C" fn(u64) -> !, argument: u64) {
    say!("ktest: a Thread makes a mistake in a calculation now");
    let thread = kit.thread_from(UNTYPED, size, HIGHEST, code, argument);
    assert_eq!(kernel::start(thread), Ok(()));
    wait_until("the kernel stops the Thread", || is_stopped(thread));
}

/// Divides by zero with x87, which wants a fault for that. Then it gives up its turn three
/// times, and executes an instruction that waits for the mistake: `fwait`, `fld1`, `movq`
/// or `emms`, as `way` says. For 4 it clears the mistake before `fwait`. Reports the status
/// word right after the mistake, and after the turns.
#[unsafe(naked)]
extern "C" fn mistake_with_x87(way: u64) -> ! {
    naked_asm!(
        "fninit",
        "fldcw word ptr [rip + {strict}]",
        "fld1",
        "fdiv dword ptr [rip + {zero}]",
        "fnstsw ax", "movzx r14d, ax",
        "mov r13d, 3",
        "2: mov eax, {YIELD}", "syscall",
        "dec r13d", "jnz 2b",
        "fnstsw ax", "movzx r15d, ax",
        "cmp edi, 1", "je 3f",
        "cmp edi, 2", "je 4f",
        "cmp edi, 3", "je 5f",
        "cmp edi, 4", "je 6f",
        "lea rax, [rip + 22f]", "mov [rip + {culprit}], rax",
        "22: fwait",
        "jmp 9f",
        "3: lea rax, [rip + 23f]", "mov [rip + {culprit}], rax",
        "23: fld1",
        "jmp 9f",
        "4: lea rax, [rip + 24f]", "mov [rip + {culprit}], rax",
        "24: movq mm3, rax",
        "jmp 9f",
        "5: lea rax, [rip + 25f]", "mov [rip + {culprit}], rax",
        "25: emms",
        "jmp 9f",
        "6: fnclex", "fwait", "fld1",
        "9: mov edx, r14d", "mov r10d, r15d", "xor r8d, r8d", "xor r9d, r9d",
        "jmp {finish}",
        strict = sym STRICT_CONTROL,
        zero = sym ZERO,
        YIELD = const number::YIELD,
        culprit = sym CULPRIT,
        finish = sym finish,
    )
}

/// How often [`use_x87`] has worked.
static X87_ROUNDS: AtomicU64 = AtomicU64::new(0);

/// Uses instructions that wait for x87 mistakes, for ever. Its own calculations have none.
#[unsafe(naked)]
extern "C" fn use_x87(_: u64) -> ! {
    naked_asm!(
        "2: fwait",
        "fld1", "fadd st(0), st(0)", "fstp st(0)",
        "fwait",
        "movq mm0, rax", "emms",
        "lock inc qword ptr [rip + {rounds}]",
        "mov eax, {YIELD}", "syscall",
        "jmp 2b",
        rounds = sym X87_ROUNDS,
        YIELD = const number::YIELD,
    )
}

/// A mistake with x87 is fault 16, but only at the next instruction that waits for it. It
/// belongs to its Thread until then, and no other Thread gets it.
fn x87_mistakes() {
    let mut kit = Kit::new();
    let desk = Desk::new(&mut kit);
    start_neighbours(&mut kit);
    // A fault of this one would arrive with another badge.
    let other = kit.thread_from(UNTYPED, mixed_size(1), HIGHEST, use_x87, 0);
    let badge = kit.slot();
    let copy = kernel::copy(desk.endpoint, badge, rights::WRITE, WATCHED + 1);
    assert_eq!(copy, Ok(()));
    assert_eq!(kernel::attach(other, 3, badge), Ok(()));
    assert_eq!(kernel::start(other), Ok(()));

    // QEMU's emulation reports the mistake only at `fwait`.
    let ways = if features().is_emulated { 1 } else { 4 };
    for size in sizes() {
        let thread = kit.thread_from(UNTYPED, *size, HIGHEST, probe, 0);
        for way in 0..ways {
            let before = X87_ROUNDS.load(Ordering::SeqCst);
            expect_fault(desk.run_at(thread, mistake_with_x87, way), 16);
            let after = X87_ROUNDS.load(Ordering::SeqCst);
            assert!(after > before, "no other Thread ran before the fault");
            // The handler can repair nothing here.
            for _ in 0..3 {
                desk.answer(0);
                expect_fault(desk.next(), 16);
                wait_for_neighbours();
            }
            give_up_and_reuse(&desk, thread, *size, 16);
        }
        let report = desk.run_at(thread, mistake_with_x87, 4);
        assert_eq!((report.badge, report.label), (0, DONE), "{report:x?}");
        let [first, later, ..] = report.words;
        // A division by zero that is not quiet, which bits 7 and 15 say.
        assert_eq!(first & 0x80ff, 1 << 15 | 1 << 7 | 1 << 2);
        assert_eq!(first, later, "the turns of others changed the status word");
        fault_without_handler(&mut kit, *size, mistake_with_x87, 0);
    }
    wait_for_neighbours();
    kit.finish();
}

// Tests of the bases of `fs` and `gs`.

/// Blocks of memory for the bases of Threads, two for each.
static BLOCKS: [[AtomicU64; 4]; 8] = [const { [const { AtomicU64::new(0) }; 4] }; 8];

/// What a place in a block holds.
const fn block_word(block: usize, place: u64) -> u64 {
    scramble(1 << 40 | (block as u64) << 8 | place)
}

/// The tests of the bases that need the instructions for them, and those that do not.
fn bases() {
    without_a_base();
    if !features().has_bases {
        // `what_can_be_used` has checked that the four instructions are fault 6.
        return;
    }
    through_the_bases();
    numbers_in_segments();
    kernel_base();
    bad_bases();
}

/// With base 0, an access through `fs` or `gs` goes to the address itself, also after a
/// program has put a number into them.
fn without_a_base() {
    let value = AtomicU64::new(0x1234_5678_9abc);
    for selector in [0, 0x1b] {
        let mut found = [0_u64; 2];
        // SAFETY: 0 and the data segment of programs are allowed in these registers, and
        // compiled code does not depend on them. The accesses only read the variable.
        unsafe {
            core::arch::asm!(
                "mov fs, {selector:e}", "mov gs, {selector:e}",
                "mov eax, {YIELD}", "syscall",
                "mov {fs}, fs:[{address}]",
                "mov {gs}, gs:[{address}]",
                selector = in(reg) selector,
                address = in(reg) &raw const value,
                fs = out(reg) found[0],
                gs = out(reg) found[1],
                YIELD = const number::YIELD,
                out("rax") _, out("rcx") _, out("r11") _,
            );
        };
        assert_eq!(found, [0x1234_5678_9abc; 2]);
    }
}

/// Threads read and write their own memory with the same instructions.
fn through_the_bases() {
    let mut kit = Kit::new();
    for (block, words) in BLOCKS.iter().enumerate() {
        for (place, word) in (0..).zip(words) {
            word.store(block_word(block, place), Ordering::SeqCst);
        }
    }
    const THREADS: u64 = 4;
    start_watchers(&mut kit, THREADS, 16, 0, |_| Work::Bases);
    wait_for_watchers(THREADS);
    kit.finish();
}

/// Runs code that sets both bases to `base`, puts `selector` into `fs` and `gs`, and
/// returns the bases right after that, and again after other Threads have run. The last
/// number is what is in `fs` and `gs` then.
fn bases_with_selector(base: u64, selector: u64) -> [u64; 5] {
    let mut found = [0; 5];
    // SAFETY: the caller chooses numbers that are allowed. Compiled code does not depend
    // on these registers here. The bases are 0 again at the end.
    unsafe {
        core::arch::asm!(
            "wrfsbase {base}", "wrgsbase {base}",
            "mov fs, {selector:e}", "mov gs, {selector:e}",
            "rdfsbase {a}", "rdgsbase {b}",
            "mov eax, {YIELD}", "syscall",
            "mov eax, {YIELD}", "syscall",
            "rdfsbase {c}", "rdgsbase {d}",
            "mov {selector:e}, fs", "mov {base:e}, gs", "or {selector}, {base}",
            "xor eax, eax", "wrfsbase rax", "wrgsbase rax",
            base = inout(reg) base => _,
            selector = inout(reg) selector => found[4],
            a = out(reg) found[0], b = out(reg) found[1],
            c = out(reg) found[2], d = out(reg) found[3],
            YIELD = const number::YIELD,
            out("rax") _, out("rcx") _, out("r11") _,
        );
    };
    found
}

/// A program that puts a number into `fs` or `gs` may lose the base, but only at that
/// moment. The kernel clears the number, and not the base.
fn numbers_in_segments() {
    let mut kit = Kit::new();
    start_neighbours(&mut kit);
    let base = 0x1234_5678_9000;
    // The four numbers that stand for no segment, and the data segment of programs.
    for selector in [0, 1, 2, 3, 0x1b] {
        let [fs, gs, later_fs, later_gs, numbers] = bases_with_selector(base, selector);
        for (now, later) in [(fs, later_fs), (gs, later_gs)] {
            assert!(
                now == 0 || now == base,
                "{selector:#x} made the base {now:#x}"
            );
            assert_eq!(now, later, "the kernel changed a base after {selector:#x}");
        }
        assert_eq!(numbers, 0, "the kernel has not cleared `fs` and `gs`");
    }
    wait_for_neighbours();
    kit.finish();
}

/// The lowest address of the upper half, which belongs to the kernel.
const KERNEL_HALF: u64 = 0xffff_8000_0000_0000;

/// Lets a base lead to the kernel and reads through it: `fs` for 0, `gs` for 1.
#[unsafe(naked)]
extern "C" fn read_kernel(which: u64) -> ! {
    naked_asm!(
        "mov rbx, {KERNEL_HALF}",
        "test edi, edi", "jnz 3f",
        "wrfsbase rbx",
        "lea rax, [rip + 22f]", "mov [rip + {culprit}], rax",
        "22: mov rdx, fs:[16]",
        "jmp {finish}",
        "3: wrgsbase rbx",
        "lea rax, [rip + 23f]", "mov [rip + {culprit}], rax",
        "23: mov rdx, gs:[16]",
        "jmp {finish}",
        KERNEL_HALF = const KERNEL_HALF,
        culprit = sym CULPRIT,
        finish = sym finish,
    )
}

/// A base can be an address of the kernel. Using it is a page fault.
fn kernel_base() {
    let mut kit = Kit::new();
    let desk = Desk::new(&mut kit);
    let thread = kit.thread(HIGHEST, probe, 0);
    for which in [0, 1] {
        let report = desk.run_at(thread, read_kernel, which);
        let [fault, address, code, culprit] = report.words;
        assert_eq!((report.badge, report.label), (WATCHED, FAULT));
        assert_eq!((fault, address), (14, KERNEL_HALF + 16));
        // By a program (bit 2), reading (bit 1). Bit 0 depends on the kernel's own map.
        assert_eq!(code & 0b110, 0b100);
        assert_eq!(culprit, CULPRIT.load(Ordering::SeqCst));
        desk.answer(1);
    }
    kit.finish();
}

/// The bases that [`try_base`] sets, a good one and then a bad one.
static BASES_TO_TRY: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Sets the base of `fs` for 0, or `gs` for 1, to the first of [`BASES_TO_TRY`]. Then it
/// jumps to the code at [`CULPRIT`], with the second one in `rax`. Reports the base.
#[unsafe(naked)]
extern "C" fn try_base(which: u64) -> ! {
    naked_asm!(
        "mov rax, [rip + {tries} + 8]",
        "mov rbx, [rip + {tries}]",
        "test edi, edi", "jnz 3f",
        "wrfsbase rbx",
        "lea rsi, [rip + 2f]",
        "jmp [rip + {culprit}]",
        "2: rdfsbase rdx",
        "jmp {finish}",
        "3: wrgsbase rbx",
        "lea rsi, [rip + 4f]",
        "jmp [rip + {culprit}]",
        "4: rdgsbase rdx",
        "jmp {finish}",
        tries = sym BASES_TO_TRY,
        culprit = sym CULPRIT,
        finish = sym finish,
    )
}

/// `wrfsbase rax` and `jmp rsi`.
const SET_FS: u64 = u64::from_le_bytes([0xf3, 0x48, 0x0f, 0xae, 0xd0, 0xff, 0xe6, 0]);
/// `wrgsbase rax` and `jmp rsi`.
const SET_GS: u64 = u64::from_le_bytes([0xf3, 0x48, 0x0f, 0xae, 0xd8, 0xff, 0xe6, 0]);
/// An instruction of the same length that does nothing, and `jmp rsi`.
const SKIP: u64 = u64::from_le_bytes([0x0f, 0x1f, 0x44, 0, 0, 0xff, 0xe6, 0]);

/// A bad base is fault 13, and the old one stays. This tries every address that is one bit
/// away from being good, and some others.
///
/// To see the base after the fault, the Thread must go on. So the handler replaces the
/// instruction by one that does nothing.
fn bad_bases() {
    if features().is_emulated {
        // QEMU accepts every base. `Features::report` says so.
        return;
    }
    let mut kit = Kit::new();
    let desk = Desk::new(&mut kit);
    start_neighbours(&mut kit);
    let (page, writable) = kit.page();
    let executable = kit.slot();
    let access = rights::READ | rights::EXTRA;
    assert_eq!(kernel::copy(page, executable, access, 0), Ok(()));
    let code = kit.address(1);
    kit.map(executable, SPACE, code, access);
    let thread = kit.thread(HIGHEST, probe, 0);
    let write_code = |instructions: u64| {
        // SAFETY: the Page is mapped there, and the Thread does not run now.
        unsafe { (writable as *mut u64).write_volatile(instructions) };
    };

    // The processor checks the bits that its longest addresses do not have, also if the
    // kernel does not use such long ones.
    let has_long_addresses = __cpuid_count(7, 0).ecx & 1 << 16 != 0;
    let first = if has_long_addresses { 56 } else { 47 };
    let one_wrong_bit = (first..64).flat_map(|bit| [1 << bit, !(1 << bit)]);
    let others = [
        0x7fff_ffff_ffff_ffff,
        0x8000_0000_0000_1000,
        0xfe00_0000_0000_0000,
        0xdead_beef_dead_beef,
    ];
    let good = [0x1111_2222_3333, u64::MAX - 0xfff];
    for (number, bad) in one_wrong_bit.chain(others).enumerate() {
        for (which, instruction) in [(0, SET_FS), (1, SET_GS)] {
            let old = good[number % 2];
            for (place, base) in BASES_TO_TRY.iter().zip([old, bad]) {
                place.store(base, Ordering::SeqCst);
            }
            CULPRIT.store(code, Ordering::SeqCst);
            write_code(instruction);
            expect_fault(desk.run_at(thread, try_base, which), 13);
            write_code(SKIP);
            desk.answer(0);
            let report = desk.next();
            assert_eq!(
                (report.label, report.words[0]),
                (DONE, old),
                "after {bad:#x}"
            );
        }
    }
    // The last good ones on both sides, and 0.
    for base in [0, 1, (1 << 47) - 1, KERNEL_HALF, u64::MAX] {
        for (which, instruction) in [(0, SET_FS), (1, SET_GS)] {
            BASES_TO_TRY[1].store(base, Ordering::SeqCst);
            write_code(instruction);
            let report = desk.run_at(thread, try_base, which);
            assert_eq!((report.label, report.words[0]), (DONE, base));
        }
    }
    wait_for_neighbours();
    kit.finish();
}
