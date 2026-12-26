//! Measures how long the kernel needs for the most common things.
//!
//! `cargo xtask measure` boots this program and prints its table. It is no test: no number
//! here is too large. It fails only if the kernel does something wrong.
//!
//! **What the numbers mean:** `rdtsc` counts at a speed that never changes, but a laptop changes
//! the speed of its processor all the time. The same work then takes 40,000 ticks once, and
//! 60,000 a moment later. So before each round, the program measures a loop that takes a fixed
//! number of cycles on any processor of today. With that, it turns ticks into real cycles. Only
//! the last column has the time as it was. An interrupt or another program of the host can make
//! single rounds much longer. That is why the table has no average.
//!
//! **A virtual computer makes some steps slower.** The host has to carry out each access to the
//! timer, which a real computer does not need. If the counter is not steady, the kernel reads
//! the timer at each entry. In any case it sets the timer now and then. The row about `cpuid`
//! shows about how much one such trip to the host costs, because that instruction always needs
//! one.
//!
//! **Everything is measured twice** if this processor can protect others from untrusted programs:
//! by a Thread without a mark, and by a marked one. Those who serve it are never marked.
#![no_std]
#![no_main]
#![expect(
    clippy::missing_panics_doc,
    reason = "a measurement fails by panicking"
)]

use core::arch::x86_64::__cpuid;
use core::arch::{asm, naked_asm};
use core::hint::black_box;
use core::sync::atomic::{AtomicU64, Ordering};

use abi::{BootInfo, Error, SlotName, number, object, rights};
use ktest::kernel::{self, Message};
use ktest::kit::{DATA, HIGHEST, Kit, MAIN, SPACE, TABLE};
use ktest::{program, say};

program!(main);

/// How often each thing is measured. The number is odd, so that there is a middle one.
const ROUNDS: usize = 10_001;

/// How often each thing is done before that, so that the caches are filled.
const WARM_UP: usize = 1_000;

/// How many cycles [`yardstick`] takes.
const YARD: u64 = STEPS * 10 * 3;

/// How often the loop in [`yardstick`] runs.
const STEPS: u64 = 400;

/// The results of the thing that is being measured, in cycles. They are too many for the stack.
static mut CYCLES: [u64; ROUNDS] = [0; ROUNDS];

/// The same results, in ticks of `rdtsc`.
static mut TICKS: [u64; ROUNDS] = [0; ROUNDS];

/// Measures everything and prints a table.
fn main(info: &'static BootInfo) -> ! {
    let [cycles, ticks] = [&raw mut CYCLES, &raw mut TICKS];
    let table = Table {
        // SAFETY: nothing else in this program names the variable, and `main` runs once.
        cycles: unsafe { &mut *cycles },
        // SAFETY: as above.
        ticks: unsafe { &mut *ticks },
        clock_rate: info.clock_rate,
    };
    let mut kit = Kit::new();

    // Those who serve have a higher priority than those who ask, as in the real system.
    let near = Server::new(&mut kit);
    let thread = kit.thread(HIGHEST, serve, near.slots);
    assert_eq!(kernel::start(thread), Ok(()));
    let far = Server::new(&mut kit);
    let thread = far_thread(&mut kit, far.slots);
    assert_eq!(kernel::start(thread), Ok(()));
    let notification = kit.object(object::NOTIFICATION, 0);
    let thread = kit.thread(HIGHEST, note_time, notification.raw());
    assert_eq!(kernel::start(thread), Ok(()));
    let page = kit.object(object::PAGE, 0);
    let address = kit.address(1);
    // This also makes the PageTables, which stay.
    kit.map(page, SPACE, address, DATA);
    assert_eq!(kernel::unmap(page), Ok(()));
    // It goes on when this one waits.
    let mut subjects = Subjects {
        table,
        near,
        far,
        notification,
        page,
        address,
    };
    let argument = (&raw mut subjects) as u64;
    let untrusted = kit.thread(HIGHEST - 2, measure_untrusted, argument);
    // Now the others run, until each of them waits.
    assert_eq!(kernel::set_priority(MAIN, HIGHEST - 1), Ok(()));

    say!("measure: {ROUNDS} rounds each, after {WARM_UP} to warm up");
    say!("measure: rdtsc counts {} times per second", info.clock_rate);
    say!(
        "measure: {:<47} {:>10} {:>10} {:>10}",
        "cycles, and the time at the speed of the moment",
        "smallest",
        "middle",
        "middle ns"
    );
    subjects.measure();
    if info.protection == 1 {
        assert_eq!(kernel::distrust(untrusted), Ok(()));
        assert_eq!(kernel::start(untrusted), Ok(()));
        // Nobody ever signals here. The other Thread ends the program.
        let silence = kit.object(object::NOTIFICATION, 0);
        let result = kernel::wait(silence);
        assert!(result.is_err(), "a signal of nobody: {result:?}");
    }
    say!("ktest: passed");
    kernel::debug_exit(true)
}

/// Measures everything again as an untrusted program, and ends this one. `subjects` is the address of
/// the [`Subjects`].
extern "C" fn measure_untrusted(subjects: u64) -> ! {
    // SAFETY: `main` has made them, never returns, and waits now for ever. So only this Thread uses
    // them.
    let subjects = unsafe { &mut *(subjects as *mut Subjects) };
    say!("measure: the same as an untrusted program");
    subjects.measure();
    say!("ktest: passed");
    kernel::debug_exit(true)
}

/// What the measurements need.
struct Subjects {
    /// Prints the results.
    table: Table,
    /// A server in the same AddressSpace.
    near: Server,
    /// A server in another one.
    far: Server,
    /// Another Thread waits here.
    notification: SlotName,
    /// A Page to map.
    page: SlotName,
    /// Where it goes.
    address: u64,
}

impl Subjects {
    /// Measures everything as the current Thread, and prints one row for each thing.
    fn measure(&mut self) {
        let Self {
            table,
            near,
            far,
            notification,
            page,
            address,
        } = self;
        let (page, address) = (*page, *address);
        table.add("nothing, which is part of all others", || time(|| {}));
        table.add("cpuid: one trip to the host, if virtual", || {
            time(|| {
                black_box(__cpuid(0));
            })
        });
        table.add("system call: one that does not exist", || {
            time(|| assert_eq!(kernel::raw(0), Err(Error::InvalidCall)))
        });
        table.add("system call: yield, with nobody else", || {
            time(kernel::yield_now)
        });
        table.add("call and answer, in one AddressSpace", || near.ask());
        table.add("call and answer, between two AddressSpaces", || far.ask());
        table.add("signal, until the woken Thread runs", || {
            wake(*notification)
        });
        let map = || assert_eq!(kernel::map_page(page, SPACE, address, DATA), Ok(()));
        let unmap = || assert_eq!(kernel::unmap(page), Ok(()));
        table.add("map a Page", || {
            let taken = time(map);
            touch(address);
            unmap();
            taken
        });
        table.add("unmap a Page that was used", || {
            map();
            touch(address);
            time(unmap)
        });
    }
}

/// Prints the results.
struct Table {
    /// The place for the results of one row, in cycles.
    cycles: &'static mut [u64; ROUNDS],
    /// The same in ticks.
    ticks: &'static mut [u64; ROUNDS],
    /// How often `rdtsc` counts in a second.
    clock_rate: u64,
}

impl Table {
    /// Measures one thing and prints its row. `round` does it once, and returns how many
    /// ticks it took.
    fn add(&mut self, name: &str, mut round: impl FnMut() -> u64) {
        for _ in 0..WARM_UP {
            round();
        }
        for (cycles, ticks) in self.cycles.iter_mut().zip(self.ticks.iter_mut()) {
            let yard = time(yardstick);
            *ticks = round();
            *cycles = ticks.saturating_mul(YARD) / yard.max(1);
        }
        self.cycles.sort_unstable();
        self.ticks.sort_unstable();
        // An interrupt during the yardstick makes a round look short. So the smallest one is that
        // of the shortest hundredth, without those before it.
        let [smallest, middle] = [ROUNDS / 100, ROUNDS / 2].map(|place| self.cycles[place]);
        // More than 18 billion ticks do not fit. No middle number is that large.
        let ns = self.ticks[ROUNDS / 2].saturating_mul(1_000_000_000) / self.clock_rate;
        say!("measure: {name:<47} {smallest:>10} {middle:>10} {ns:>10}");
    }
}

/// Reads the counter, after everything before it has finished and before anything after it
/// starts. Without `lfence`, the processor may read it earlier or later.
#[inline(always)]
fn counter() -> u64 {
    let (low, high): (u64, u64);
    // SAFETY: every processor with 64-bit mode has these instructions, and the kernel allows
    // them. They change only the two registers.
    unsafe {
        asm!("lfence", "rdtsc", "lfence", out("rax") low, out("rdx") high,
            options(nostack, preserves_flags));
    };
    high << 32 | low
}

/// Takes [`YARD`] cycles: each of the ten multiplications needs the result of the one before, and
/// takes 3 cycles on the processors of Intel and AMD of the last ten years. The core mostly waits
/// meanwhile, so another program on the same core hardly slows it down.
fn yardstick() {
    // SAFETY: the loop changes only the registers that it names, and the flags.
    unsafe {
        asm!(".balign 64", "2:", ".rept 10", "imul {number}, {number}", ".endr",
            "dec {left}", "jnz 2b", left = inout(reg) STEPS => _, number = inout(reg) 3_u64 => _,
            options(nomem, nostack));
    };
}

/// Returns how many ticks `work` takes.
#[inline(always)]
fn time(work: impl FnOnce()) -> u64 {
    let start = counter();
    work();
    counter() - start
}

/// Writes to a Page, so that the processor knows its address.
fn touch(address: u64) {
    // SAFETY: the caller has mapped a Page there that nothing else uses.
    unsafe { (address as *mut u64).write_volatile(1) };
}

/// Somebody who answers.
struct Server {
    /// The slot of its Endpoint, and that of its Reply in the upper half, for [`serve`].
    slots: u64,
    /// The capability for those who ask.
    client: SlotName,
}

impl Server {
    /// Makes the objects for a server, but not its Thread.
    fn new(kit: &mut Kit) -> Self {
        let endpoint = kit.object(object::ENDPOINT, 0);
        let reply = kit.object(object::REPLY, 0);
        let client = kit.slot();
        assert_eq!(kernel::copy(endpoint, client, rights::WRITE, 1), Ok(()));
        Self {
            slots: reply.raw() << 32 | endpoint.raw(),
            client,
        }
    }

    /// Asks once, and returns how many ticks pass until the answer is there.
    fn ask(&self) -> u64 {
        time(|| {
            let answer = kernel::call_endpoint(self.client, Message::new(1, &[2, 3, 4, 5]), 0);
            assert!(answer.is_ok(), "no answer: {answer:?}");
        })
    }
}

/// The size of [`serve`] in bytes.
const SERVE_SIZE: usize = 128;

/// Answers every message with the same words, for ever. `slots` is that of [`Server`].
///
/// It uses no memory and does not depend on where it is, so it runs in any AddressSpace. The
/// two measurements then differ only in the AddressSpace, and not in the code.
#[unsafe(naked)]
extern "C" fn serve(slots: u64) -> ! {
    naked_asm!(
        "2:",
        // The Reply, and the Endpoint.
        "mov r14, rdi",
        "shr r14, 32",
        "mov ebx, edi",
        "mov eax, {recv}",
        "3:",
        "mov rdi, rbx",
        // No capability to send, no slot for one, and no Notification.
        "xor r12d, r12d",
        "xor r13d, r13d",
        "xor r15d, r15d",
        "syscall",
        "test rax, rax",
        "jnz 4f",
        // The label and the words go back as they have come.
        "mov eax, {reply_recv}",
        "jmp 3b",
        "4:",
        "ud2",
        // Fills the rest. The assembler refuses this if the code is longer.
        ".org 2b + {size}, 0xcc",
        recv = const number::RECV,
        reply_recv = const number::REPLY_RECV,
        size = const SERVE_SIZE,
    )
}

/// Makes a Thread that runs [`serve`] in an AddressSpace of its own.
fn far_thread(kit: &mut Kit, slots: u64) -> SlotName {
    /// Where it finds its code.
    const CODE: u64 = 0x40_0000;

    let (code, address) = kit.page();
    // SAFETY: the Page is mapped there and nothing else uses it. `serve` has exactly this
    // size.
    unsafe {
        core::ptr::copy_nonoverlapping(serve as *const u8, address as *mut u8, SERVE_SIZE);
    };
    let space = kit.object(object::ADDRESS_SPACE, 0);
    let copy = kit.slot();
    let executable = rights::READ | rights::EXTRA;
    assert_eq!(kernel::copy(code, copy, executable, 0), Ok(()));
    kit.map(copy, space, CODE, executable);

    let thread = kit.object(object::THREAD, 0);
    assert_eq!(kernel::attach(thread, 1, TABLE), Ok(()));
    assert_eq!(kernel::attach(thread, 2, space), Ok(()));
    assert_eq!(kernel::set_registers(thread, CODE, 0, slots), Ok(()));
    assert_eq!(kernel::set_priority(thread, HIGHEST), Ok(()));
    thread
}

/// When [`note_time`] was woken last.
static WOKEN: AtomicU64 = AtomicU64::new(0);

/// Waits for signals for ever, and notes when each one has woken it. `notification` is the
/// slot.
extern "C" fn note_time(notification: u64) -> ! {
    let notification = SlotName::from_raw(notification);
    loop {
        let result = kernel::wait(notification);
        WOKEN.store(counter(), Ordering::SeqCst);
        assert!(result.is_ok(), "no signal: {result:?}");
    }
}

/// Wakes [`note_time`], and returns how many ticks pass until it runs.
fn wake(notification: SlotName) -> u64 {
    let start = counter();
    assert_eq!(kernel::signal(notification), Ok(()));
    // It has the higher priority, so it has run already, and waits again.
    let woken = WOKEN.load(Ordering::SeqCst);
    assert!(woken > start, "the woken Thread did not run at once");
    woken - start
}
