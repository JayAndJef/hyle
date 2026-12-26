//! Threads: switching between them, the timer, and faults.

use core::arch::x86_64::_rdtsc;
use core::sync::atomic::{AtomicU64, Ordering};

use abi::{BootInfo, Error, SlotName, object};
use ktest::{kernel, say};

use crate::kit::{HIGHEST, Kit, MAIN, is_stopped};

/// Runs all tests of this module.
pub fn run(info: &BootInfo) {
    priorities();
    taking_turns();
    registers_survive(false);
    segments_are_cleared();
    computing_ends_with_the_turn(info.clock_rate);
    unfair_yielding();
    faults();
    ending();
    background_work();
    long_call_is_interrupted(info.clock_rate);
}

/// What Threads have done, in order: one digit for each step.
static TRACE: AtomicU64 = AtomicU64::new(0);

/// Adds a digit to [`TRACE`].
fn trace(digit: u64) {
    TRACE.store(TRACE.load(Ordering::SeqCst) * 10 + digit, Ordering::SeqCst);
}

/// Adds a digit, stops itself, and repeats that.
extern "C" fn trace_and_stop(digit: u64) -> ! {
    let own_slot = SlotName::from_raw(digit >> 8);
    loop {
        trace(digit & 0xff);
        assert_eq!(kernel::stop(own_slot), Ok(()), "`stop` must return 0");
    }
}

/// Makes a Thread that runs [`trace_and_stop`].
fn tracer(kit: &mut Kit, priority: u64, digit: u64) -> SlotName {
    let argument = kit.next_slot().raw() << 8 | digit;
    kit.thread(priority, trace_and_stop, argument)
}

/// The Thread with the highest priority runs first.
fn priorities() {
    let mut kit = Kit::new();
    TRACE.store(0, Ordering::SeqCst);
    let low = tracer(&mut kit, 5, 1);
    let middle = tracer(&mut kit, 6, 2);
    let equal = tracer(&mut kit, HIGHEST, 3);
    for thread in [low, middle, equal] {
        assert_eq!(kernel::start(thread), Ok(()));
    }
    // The third one may have run already, if the turn of this Thread has ended.
    kernel::yield_now();
    // Only the one with the same priority had its turn.
    assert_eq!(TRACE.load(Ordering::SeqCst), 3);
    assert_eq!(
        kernel::set_priority(low, HIGHEST + 1),
        Err(Error::InvalidPriority)
    );
    assert_eq!(kernel::set_priority(low, HIGHEST), Ok(()));
    kernel::yield_now();
    assert_eq!(TRACE.load(Ordering::SeqCst), 31);
    kit.finish();
}

/// Counts for ever, in the counter with this index.
extern "C" fn count(index: u64) -> ! {
    loop {
        COUNTERS[index as usize].fetch_add(1, Ordering::Relaxed);
    }
}

/// The counters of Threads that run [`count`].
static COUNTERS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Reads all counters.
fn counters() -> [u64; 3] {
    [0, 1, 2].map(|index: usize| COUNTERS[index].load(Ordering::Relaxed))
}

/// The timer lets Threads take turns, although none of them gives up its own.
fn taking_turns() {
    let mut kit = Kit::new();
    for index in 0..3 {
        COUNTERS[index as usize].store(0, Ordering::Relaxed);
        let thread = kit.thread(HIGHEST, count, index);
        assert_eq!(kernel::start(thread), Ok(()));
    }
    // This Thread never gives up its turn either.
    while counters().contains(&0) {}
    let before = counters();
    // Everybody gets further turns.
    while counters().iter().zip(before).any(|(now, old)| *now == old) {}
    let counts = counters();
    say!("ktest: the counters reached {counts:?}");
    kit.finish();
    let after = counters();
    kernel::yield_now();
    assert_eq!(counters(), after, "a dead Thread still runs");
}

/// Fills all registers with numbers made from `rdi`, and checks them for ever.
/// Counts the rounds in the first counter. A changed register ends in `ud2`.
#[unsafe(naked)]
extern "C" fn guard_registers(seed: u64) -> ! {
    core::arch::naked_asm!(
        "lea rax, [rdi + 1]", "lea rbx, [rdi + 2]", "lea rcx, [rdi + 3]",
        "lea rdx, [rdi + 4]", "lea rsi, [rdi + 5]", "lea rbp, [rdi + 6]",
        "lea r8, [rdi + 7]", "lea r9, [rdi + 8]", "lea r10, [rdi + 9]",
        "lea r11, [rdi + 10]", "lea r12, [rdi + 11]", "lea r13, [rdi + 12]",
        "lea r14, [rdi + 13]", "lea r15, [rdi + 14]",
        "2:",
        // Each one must be 1 more than the one before it.
        "inc rdi", "cmp rdi, rax", "jne 3f", "dec rdi",
        "inc rax", "cmp rax, rbx", "jne 3f", "dec rax",
        "inc rbx", "cmp rbx, rcx", "jne 3f", "dec rbx",
        "inc rcx", "cmp rcx, rdx", "jne 3f", "dec rcx",
        "inc rdx", "cmp rdx, rsi", "jne 3f", "dec rdx",
        "inc rsi", "cmp rsi, rbp", "jne 3f", "dec rsi",
        "inc rbp", "cmp rbp, r8", "jne 3f", "dec rbp",
        "inc r8", "cmp r8, r9", "jne 3f", "dec r8",
        "inc r9", "cmp r9, r10", "jne 3f", "dec r9",
        "inc r10", "cmp r10, r11", "jne 3f", "dec r10",
        "inc r11", "cmp r11, r12", "jne 3f", "dec r11",
        "inc r12", "cmp r12, r13", "jne 3f", "dec r12",
        "inc r13", "cmp r13, r14", "jne 3f", "dec r13",
        "inc r14", "cmp r14, r15", "jne 3f", "dec r14",
        "lock inc qword ptr [rip + {rounds}]",
        "jmp 2b",
        "3:",
        "ud2",
        rounds = sym COUNTERS,
    )
}

/// The timer interrupts Threads between any two instructions, and they keep all
/// their registers. The same goes for untrusted ones.
pub fn registers_survive(untrusted: bool) {
    let mut kit = Kit::new();
    let threads = [0x1000, 0x2000_0000, 0x3000_0000_0000].map(|seed| {
        let thread = kit.thread(HIGHEST, guard_registers, seed);
        if untrusted {
            assert_eq!(kernel::distrust(thread), Ok(()));
        }
        assert_eq!(kernel::start(thread), Ok(()));
        thread
    });
    let start = COUNTERS[0].load(Ordering::Relaxed);
    // About 20 turns, during which this Thread is interrupted too.
    let mut turns = 0;
    let mut last = start;
    while turns < 20 {
        let now = COUNTERS[0].load(Ordering::Relaxed);
        turns += u64::from(now != last);
        last = now;
    }
    for thread in threads {
        assert_eq!(
            kernel::set_registers(thread, 0, 0, 0),
            Err(Error::NotStopped)
        );
    }
    kit.finish();
}

/// Puts a value into the four segment registers that no Thread keeps, makes a
/// system call, and returns what they hold then, all combined.
fn segments_after_call() -> u64 {
    let after;
    // SAFETY: 0x1b is the data segment of programs, which every program may use.
    // Compiled code does not depend on these registers.
    unsafe {
        core::arch::asm!(
            "mov {value:e}, 0x1b",
            "mov ds, {value:e}", "mov es, {value:e}",
            "mov fs, {value:e}", "mov gs, {value:e}",
            // `yield`.
            "mov eax, 14",
            "syscall",
            "mov {value:e}, ds",
            "mov {other:e}, es", "or {value:e}, {other:e}",
            "mov {other:e}, fs", "or {value:e}, {other:e}",
            "mov {other:e}, gs", "or {value:e}, {other:e}",
            value = out(reg) after,
            other = out(reg) _,
            out("rax") _, out("rcx") _, out("r11") _,
        );
    };
    after
}

/// No Thread can leave a message for another one in a segment register.
fn segments_are_cleared() {
    assert_eq!(segments_after_call(), 0);
}

/// A Thread that computes and never enters the kernel is interrupted when its turn is over:
/// after 10 ms, and not at some time after that. `second` is how often the processor's
/// counter counts in one second.
fn computing_ends_with_the_turn(second: u64) {
    let mut kit = Kit::new();
    let thread = kit.thread(HIGHEST, count, 0);
    assert_eq!(kernel::start(thread), Ok(()));
    // This Thread has a whole turn after this, so its turn does not end below.
    kernel::yield_now();
    // Other programs of the host can only make a turn look longer. So the shortest counts.
    let mut shortest = u64::MAX;
    for _ in 0..10 {
        // SAFETY: every processor with 64-bit mode has this counter.
        let start = unsafe { _rdtsc() };
        kernel::yield_now();
        // SAFETY: as above.
        shortest = shortest.min(unsafe { _rdtsc() } - start);
    }
    // In thousandths of a millisecond. The speed of the counter is not exact.
    let turn = shortest / (second / 1_000_000).max(1);
    say!("ktest: a Thread that computes was interrupted after {turn} us");
    assert!(
        (8_000..15_000).contains(&turn),
        "a turn does not take 10 ms"
    );
    kit.finish();
}

/// Uses most of its turn and then yields, for ever.
extern "C" fn yield_late(_: u64) -> ! {
    loop {
        // SAFETY: every processor with 64-bit mode has this counter.
        let start = unsafe { _rdtsc() };
        // SAFETY: as above.
        while unsafe { _rdtsc() } - start < LATE.load(Ordering::Relaxed) {
            core::hint::spin_loop();
        }
        kernel::yield_now();
    }
}

/// How many cycles [`yield_late`] waits.
static LATE: AtomicU64 = AtomicU64::new(0);

/// A Thread that yields shortly before the end of its turn does not take the time
/// of others away.
fn unfair_yielding() {
    let mut kit = Kit::new();
    // Finds out how long a turn is. A Thread that never yields runs in between.
    let counting = kit.thread(HIGHEST, count, 0);
    assert_eq!(kernel::start(counting), Ok(()));
    // This Thread has a whole turn after this, so its turn does not end between
    // the next steps.
    kernel::yield_now();
    COUNTERS[0].store(0, Ordering::Relaxed);
    // SAFETY: as in `yield_late`.
    let start = unsafe { _rdtsc() };
    kernel::yield_now();
    // SAFETY: as above.
    let turn = unsafe { _rdtsc() } - start;
    let fair = COUNTERS[0].swap(0, Ordering::Relaxed);
    LATE.store(turn / 10 * 9, Ordering::Relaxed);
    let greedy = kit.thread(HIGHEST, yield_late, 0);
    assert_eq!(kernel::start(greedy), Ok(()));
    const TURNS: u64 = 5;
    for _ in 0..TURNS {
        kernel::yield_now();
    }
    let counted = COUNTERS[0].load(Ordering::Relaxed);
    say!("ktest: {counted} steps in {TURNS} turns, {fair} in one before");
    // Half of a fair share, because the emulated speed varies.
    assert!(counted > fair * TURNS / 2, "the other Thread took its time");
    kit.finish();
}

/// Reads address 0.
extern "C" fn read_null(_: u64) -> ! {
    // SAFETY: none. The kernel must stop this Thread.
    unsafe { core::arch::asm!("mov rax, [0]", options(noreturn)) }
}

/// Jumps to an address that cannot exist.
extern "C" fn jump_nowhere(_: u64) -> ! {
    // SAFETY: none. The kernel must stop this Thread.
    unsafe { core::arch::asm!("jmp {}", in(reg) 1_u64 << 63, options(noreturn)) }
}

/// Executes the instruction for debuggers that needs no permission.
extern "C" fn debug_trap(_: u64) -> ! {
    // SAFETY: none. The kernel must stop this Thread.
    unsafe { core::arch::asm!(".byte 0xf1", "2: jmp 2b", options(noreturn)) }
}

/// Uses more stack than it has.
extern "C" fn use_much_stack(_: u64) -> ! {
    // SAFETY: none. The kernel must stop this Thread.
    unsafe { core::arch::asm!("2: push 0", "jmp 2b", options(noreturn)) }
}

/// A fault stops the Thread that caused it, and nobody else.
fn faults() {
    let mut kit = Kit::new();
    say!("ktest: four Threads do something wrong now");
    for wrong in [read_null, jump_nowhere, debug_trap, use_much_stack] {
        let thread = kit.thread(HIGHEST, wrong, 0);
        assert_eq!(kernel::start(thread), Ok(()));
        kernel::yield_now();
        assert!(is_stopped(thread));
    }
    // A stopped Thread can be used again, also after a jump to nowhere.
    TRACE.store(0, Ordering::SeqCst);
    let thread = tracer(&mut kit, HIGHEST, 7);
    for expected in [7, 77, 777] {
        assert_eq!(kernel::start(thread), Ok(()));
        kernel::yield_now();
        assert_eq!(TRACE.load(Ordering::SeqCst), expected);
    }
    // Whatever a fault left behind, starting it again must not hurt the kernel.
    let thread = kit.thread(HIGHEST, jump_nowhere, 0);
    for _ in 0..3 {
        assert_eq!(kernel::start(thread), Ok(()));
        kernel::yield_now();
    }
    assert!(is_stopped(thread));
    kit.finish();
}

/// Deletes the last capability for itself.
extern "C" fn end_itself(slot: u64) -> ! {
    let _ = kernel::delete(SlotName::from_raw(slot));
    say!("ERROR a dead Thread still runs");
    kernel::debug_exit(false)
}

/// Threads can be ended while they run, wait for their turn or end themselves,
/// and their RAM can be used again.
fn ending() {
    for _ in 0..3 {
        let mut kit = Kit::new();
        let first = kit.thread(HIGHEST, count, 0);
        let second = kit.thread(HIGHEST, count, 1);
        assert_eq!(kernel::start(first), Ok(()));
        assert_eq!(kernel::start(second), Ok(()));
        kernel::yield_now();
        assert_eq!(kernel::delete(first), Ok(()));
        assert_eq!(kernel::stop(second), Ok(()));
        let before = counters();
        kernel::yield_now();
        assert_eq!(counters(), before);

        let own_slot = kit.next_slot();
        let itself = kit.thread(HIGHEST, end_itself, own_slot.raw());
        assert_eq!(kernel::start(itself), Ok(()));
        kernel::yield_now();
        assert_eq!(kernel::start(itself), Err(Error::EmptySlot));
        kit.finish();
    }
    assert_eq!(kernel::start(MAIN), Ok(()), "it runs already");
}

/// A Thread whose last capability is in a dying CapTable ends some time later,
/// although nobody revokes anything and no Thread uses up its turn.
fn background_work() {
    let mut kit = Kit::new();
    COUNTERS[0].store(0, Ordering::Relaxed);
    let table = kit.object(object::CAP_TABLE, 12);
    let thread = kit.thread(HIGHEST, count_turns, 0);
    assert_eq!(kernel::start(thread), Ok(()));
    let inside = SlotName::new(table.index() as u32, 5);
    assert_eq!(kernel::move_cap(thread, inside), Ok(()));
    assert_eq!(kernel::delete(table), Ok(()));
    // The other Thread runs once for each round, unless it has ended.
    const MOST_ROUNDS: u64 = 10_000_000;
    let mut last = COUNTERS[0].load(Ordering::Relaxed);
    for _ in 0..MOST_ROUNDS {
        kernel::yield_now();
        let now = COUNTERS[0].load(Ordering::Relaxed);
        if now == last {
            kit.finish();
            return;
        }
        last = now;
    }
    panic!("the kernel never emptied the table");
}

/// Counts how often it gets a turn, in the first counter, and gives up each one.
extern "C" fn count_turns(_: u64) -> ! {
    loop {
        COUNTERS[0].fetch_add(1, Ordering::Relaxed);
        kernel::yield_now();
    }
}

/// Others run again and again while a long call is not finished. `second` is how often
/// the processor's counter counts in one second.
fn long_call_is_interrupted(second: u64) {
    let mut kit = Kit::new();
    COUNTERS[0].store(0, Ordering::Relaxed);
    let thread = kit.thread(HIGHEST, count_turns, 0);
    assert_eq!(kernel::start(thread), Ok(()));
    // The second largest Untyped. Nothing has used it, so the kernel must clear
    // all of it, which takes much longer than a turn.
    let untyped = SlotName::own(BootInfo::FIRST_UNTYPED + 1);
    let target = kit.slot();
    // SAFETY: every processor with 64-bit mode has this counter.
    let start = unsafe { _rdtsc() };
    let result = kernel::retype(untyped, object::CAP_TABLE, 12, 1, target);
    // SAFETY: as above.
    let end = unsafe { _rdtsc() };
    assert_eq!(result, Ok(()));
    let turns = COUNTERS[0].load(Ordering::Relaxed);
    // A turn is 10 ms, and the other Thread gives up each of its own at once.
    let possible = (end - start) / (second / 100);
    say!("ktest: another Thread had {turns} of {possible} turns during a long call");
    // If the call was not interrupted, there is one turn at its end, and maybe one
    // before it.
    assert!(turns > 2, "a long call kept others from running");
    // The computer that runs QEMU can stop it for a while, so not all have to be there.
    assert!(turns * 2 >= possible, "others had too few turns");
    assert_eq!(kernel::revoke(untyped), Ok(()));
    kit.finish();
}
