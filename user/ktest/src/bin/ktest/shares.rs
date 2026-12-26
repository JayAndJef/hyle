//! Shares of the processor's time, on a real clock.
//!
//! `kcore`'s own tests check who runs and who pays, to the tick. These check that the time
//! arrives at the right Threads. The tests measure with the counter of the processor. If that
//! one is steady, as with KVM, the kernel does so too. Then all times grow together if the host
//! is busy, and a test sees that only if the host stops QEMU for a large part of a period. The
//! limits leave room for that. They are far away from what would happen without shares. Two tests
//! also check the exact part with a steady counter: one of [`TRIES`] measurements must be
//! [within 2 %](Stage::measure_exactly).
//!
//! **Without KVM, these tests need a host that is not busy.** The timer is the kernel's clock
//! then. It stands still once it has reached 0, so the kernel loses the time for which the host
//! stops QEMU, and all shares together have less than 1,000 thousandths.

use core::arch::naked_asm;
use core::ops::RangeInclusive;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use abi::{BootInfo, SlotName, number, object};
use ktest::kernel::{self, Message, read_counter};
use ktest::say;

use crate::kit::{HIGHEST, Kit, MAIN, SPACE, TABLE, UNTYPED};

/// Runs all tests of this module.
pub fn run(info: &BootInfo) {
    RATE.store(info.clock_rate, Ordering::Relaxed);
    IS_STEADY.store(info.clock_is_steady == 1, Ordering::Relaxed);
    one_thread_gets_the_spare_time();
    a_hundred_threads_against_one();
    a_client_pays_for_the_terminal();
    a_server_hangs();
    a_chain_loses_its_client();
    two_threads_call_each_other();
    a_thousand_threads_without_time();
    set_share_with_a_thousand_threads();
}

/// This program's capability for all shares.
const SHARES: SlotName = SlotName::own(BootInfo::SHARES);
/// The share of this program's first Thread during these tests.
const OWN: u64 = 0;
/// How many shares the tests use besides [`OWN`]: the numbers from 1 on.
const USED: usize = 4;

/// The priority of a tool.
const TOOL: u64 = 20;
/// The priority of a server.
const SERVER: u64 = 50;
/// A lower priority than that of all others here.
const LOW: u64 = 5;

/// How often the counter of the processor counts in one second.
static RATE: AtomicU64 = AtomicU64::new(0);
/// Whether that speed never changes.
static IS_STEADY: AtomicBool = AtomicBool::new(false);
/// When the measurement ends, as a value of the counter.
static END: AtomicU64 = AtomicU64::new(u64::MAX);
/// The slot of the Notification that gets a signal then.
static DONE: AtomicU64 = AtomicU64::new(0);

/// How often a test measures again if the host may have disturbed it.
const TRIES: u32 = 5;

/// Returns how much the counter counts in so many thousandths of a second.
fn ticks(milliseconds: u64) -> u64 {
    RATE.load(Ordering::Relaxed) / 1000 * milliseconds
}

/// The Threads and shares of one test.
struct Stage {
    kit: Kit,
    /// Gets a signal at the end of a measurement.
    done: SlotName,
}

impl Stage {
    /// Gives the shares from 1 on these amounts.
    ///
    /// The first Thread gets a share with all of the time. So nobody else runs before it
    /// waits. It does nothing during a measurement, so the others can count on their amounts.
    fn new(amounts: [u64; USED]) -> Self {
        assert_eq!(kernel::set_share(SHARES, OWN, 1000), Ok(()));
        assert_eq!(kernel::use_share(MAIN, SHARES, OWN), Ok(()));
        for (number, amount) in (1..).zip(amounts) {
            assert_eq!(kernel::set_share(SHARES, number, amount), Ok(()));
        }
        let mut kit = Kit::new();
        let done = kit.object(object::NOTIFICATION, 0);
        DONE.store(done.raw(), Ordering::SeqCst);
        Self { kit, done }
    }

    /// Starts a Thread with a share.
    fn thread(
        &mut self,
        share: u64,
        priority: u64,
        entry: extern "C" fn(u64) -> !,
        argument: u64,
    ) -> SlotName {
        let thread = self.kit.thread(priority, entry, argument);
        assert_eq!(kernel::use_share(thread, SHARES, share), Ok(()));
        assert_eq!(kernel::start(thread), Ok(()));
        thread
    }

    /// Starts up to 1,000 Threads that compute, all with one share.
    fn crowd(&mut self, count: u32, share: u64, priority: u64) {
        // The most objects that one call can make.
        const MOST: u32 = 256;
        // 2^16 bytes hold 1,023 slots.
        let table = self.kit.object(object::CAP_TABLE, 16);
        let inside = |index| SlotName::new(table.index() as u32, index);
        for first in (0..count).step_by(MOST as usize) {
            let part = MOST.min(count - first);
            let target = inside(1 + first);
            let made = kernel::retype(UNTYPED, object::THREAD, 0, u64::from(part), target);
            assert_eq!(made, Ok(()));
        }
        for thread in (1..=count).map(inside) {
            assert_eq!(kernel::attach(thread, 1, TABLE), Ok(()));
            assert_eq!(kernel::attach(thread, 2, SPACE), Ok(()));
            // `compute` needs no stack.
            let entry = compute as *const () as u64;
            assert_eq!(kernel::set_registers(thread, entry, 0, 0), Ok(()));
            assert_eq!(kernel::set_priority(thread, priority), Ok(()));
            assert_eq!(kernel::use_share(thread, SHARES, share), Ok(()));
            assert_eq!(kernel::start(thread), Ok(()));
        }
    }

    /// Lets the others run for some time. Returns how long the shares from 1 on stood for
    /// the Thread that ran, in thousandths of this time.
    fn measure(&self, milliseconds: u64) -> [u64; USED] {
        let before = times_used();
        let start = read_counter();
        END.store(start + ticks(milliseconds), Ordering::SeqCst);
        assert!(kernel::wait(self.done).is_ok());
        // Thousandths of a microsecond, as `time_used` returns them.
        let passed = (read_counter() - start) * 1000 / (RATE.load(Ordering::Relaxed) / 1_000_000);
        let after = times_used();
        let mut parts = [0; USED];
        for ((part, before), after) in parts.iter_mut().zip(before).zip(after) {
            *part = (after - before) * 1000 / passed;
        }
        parts
    }

    /// Measures until the part of the share with this number is in the range `exact`, but at most
    /// [`TRIES`] times. Without a steady counter, `rough` counts instead. Returns the last result.
    ///
    /// Each measurement takes 2 s. It can catch the time of one more period than it lasts, which is
    /// then a twentieth too much.
    fn measure_exactly(
        &self,
        number: usize,
        exact: RangeInclusive<u64>,
        rough: RangeInclusive<u64>,
    ) -> [u64; USED] {
        let is_steady = IS_STEADY.load(Ordering::Relaxed);
        let (range, milliseconds) = if is_steady {
            (exact, 2000)
        } else {
            (rough, 1000)
        };
        let mut parts = self.measure(milliseconds);
        for _ in 1..TRIES {
            if range.contains(&parts[number - 1]) {
                break;
            }
            parts = self.measure(milliseconds);
        }
        expect("a share that is measured", parts[number - 1], range);
        parts
    }

    /// Ends all Threads, and takes the shares back.
    fn finish(self) {
        for number in (1..).take(USED) {
            assert_eq!(kernel::set_share(SHARES, number, 0), Ok(()));
        }
        self.kit.finish();
        // The first Thread uses no share any more after this, as in the other tests.
        assert_eq!(kernel::set_share(SHARES, OWN, 0), Ok(()));
    }
}

/// Reads how much time the shares from 1 on have used, in nanoseconds.
fn times_used() -> [u64; USED] {
    let mut times = [0; USED];
    for (number, time) in (1..).zip(&mut times) {
        match kernel::time_used(SHARES, number) {
            Ok(used) => *time = used,
            Err(error) => panic!("`time_used` failed: {error:?}"),
        }
    }
    times
}

/// Checks that the part of a share is in a range. Both are in thousandths.
fn expect(what: &str, part: u64, range: RangeInclusive<u64>) {
    assert!(
        range.contains(&part),
        "{what}: {part} thousandths of the time instead of {range:?}"
    );
}

/// What a share with the amount 200 gets if spare time goes to others.
const A_FIFTH: RangeInclusive<u64> = 120..=350;

/// Computes for ever, without a stack. If a measurement is over, it sends the signal.
#[unsafe(naked)]
extern "C" fn compute(_: u64) -> ! {
    naked_asm!(
        "2:",
        "rdtsc",
        "shl rdx, 32",
        "or rax, rdx",
        "cmp rax, [rip + {end}]",
        "jb 2b",
        // Nobody else needs to send it after this.
        "mov qword ptr [rip + {end}], -1",
        "mov rdi, [rip + {done}]",
        "mov eax, {signal}",
        "syscall",
        "jmp 2b",
        end = sym END,
        done = sym DONE,
        signal = const number::SIGNAL,
    )
}

/// Puts up to four slots of this program's own table into one argument.
fn pack(slots: [SlotName; 4]) -> u64 {
    slots.iter().fold(0, |all, slot| {
        assert!(slot.raw() < 1 << 16);
        all << 16 | slot.raw()
    })
}

/// Undoes [`pack`].
fn unpack(argument: u64) -> [SlotName; 4] {
    [48, 32, 16, 0].map(|shift| SlotName::from_raw(argument >> shift & 0xffff))
}

/// The slot that is always empty.
const NONE: SlotName = SlotName::own(0);

/// A program that computes alone gets nearly all of the time, however small its share is.
fn one_thread_gets_the_spare_time() {
    let mut stage = Stage::new([100, 0, 0, 0]);
    stage.thread(1, TOOL, compute, 0);
    let [one, ..] = stage.measure_exactly(1, 900..=1000, 600..=1000);
    say!("ktest: one Thread with a tenth had {one} thousandths of the time alone");
    stage.finish();
}

/// The first example of the specification: a terminal with one program keeps its share, however
/// many programs compute in the other one.
fn a_hundred_threads_against_one() {
    let mut stage = Stage::new([200, 200, 0, 0]);
    stage.crowd(100, 1, TOOL);
    // It is the last one in the queue.
    stage.thread(2, TOOL, compute, 0);
    // Its amount is 200. Without shares, it would have about 10.
    let [many, one, ..] = stage.measure_exactly(2, 180..=220, A_FIFTH);
    say!("ktest: 100 Threads had {many} thousandths of the time, and one had {one}");
    expect("100 Threads against one", many, 600..=900);
    stage.finish();
}

/// Prints one line after the other, as fast as it can. The server draws them.
extern "C" fn print_lines(slots: u64) -> ! {
    let [endpoint, ..] = unpack(slots);
    loop {
        let answer = kernel::call_endpoint(endpoint, Message::default(), 0);
        assert!(answer.is_ok(), "{answer:?}");
        if read_counter() >= END.load(Ordering::SeqCst) {
            END.store(u64::MAX, Ordering::SeqCst);
            let done = SlotName::from_raw(DONE.load(Ordering::SeqCst));
            assert_eq!(kernel::signal(done), Ok(()));
        }
    }
}

/// Works for 10 ms on each request, for ever. That is long, because the client also pays for
/// the kernel's work on each request, which takes long in a debug build without KVM.
extern "C" fn draw_lines(slots: u64) -> ! {
    let [endpoint, reply, ..] = unpack(slots);
    let mut next = kernel::recv(endpoint, reply.raw(), 0);
    loop {
        assert!(next.is_ok(), "{next:?}");
        let start = read_counter();
        while read_counter() - start < ticks(10) {
            core::hint::spin_loop();
        }
        next = kernel::reply_recv(endpoint, reply, Message::default(), 0);
    }
}

/// The second example: the share of the client pays for the server until it is used up, and
/// again in the next period. The share of the server pays for the rest.
fn a_client_pays_for_the_terminal() {
    let mut stage = Stage::new([200, 200, 0, 0]);
    let endpoint = stage.kit.object(object::ENDPOINT, 0);
    let reply = stage.kit.object(object::REPLY, 0);
    let slots = pack([endpoint, reply, NONE, NONE]);
    stage.thread(2, SERVER, draw_lines, slots);
    stage.thread(1, TOOL, print_lines, slots);
    let [client, server, ..] = stage.measure(500);
    say!("ktest: a client paid {client} thousandths of the time, and its server {server}");
    // The client does almost nothing itself. If servers paid for themselves, it would have 0.
    // If it paid for all, it would have 1,000.
    expect("a client that lets a server work", client, A_FIFTH);
    expect("a server without time of its client", server, 600..=900);
    stage.finish();
}

/// Calls a server.
extern "C" fn ask(slots: u64) -> ! {
    let [endpoint, ..] = unpack(slots);
    let answer = kernel::call_endpoint(endpoint, Message::default(), 0);
    panic!("a server that hangs has answered: {answer:?}");
}

/// Receives a request, and never answers it.
extern "C" fn hang(slots: u64) -> ! {
    let [endpoint, reply, ..] = unpack(slots);
    let request = kernel::recv(endpoint, reply.raw(), 0);
    assert!(request.is_ok(), "{request:?}");
    compute(0)
}

/// Receives a request, and asks another server for it.
extern "C" fn ask_on(slots: u64) -> ! {
    let [endpoint, reply, next, _] = unpack(slots);
    let request = kernel::recv(endpoint, reply.raw(), 0);
    assert!(request.is_ok(), "{request:?}");
    ask(pack([next, NONE, NONE, NONE]))
}

/// A server that hangs takes the shares of its client and of itself, but not those of others.
/// If the client is stopped, only its own.
fn a_server_hangs() {
    let mut stage = Stage::new([200, 100, 200, 0]);
    let endpoint = stage.kit.object(object::ENDPOINT, 0);
    let reply = stage.kit.object(object::REPLY, 0);
    let slots = pack([endpoint, reply, NONE, NONE]);
    stage.thread(2, SERVER, hang, slots);
    let client = stage.thread(1, TOOL, ask, slots);
    stage.thread(3, LOW, compute, 0);
    let [paid, server, other, _] = stage.measure(500);
    say!("ktest: a server hangs: its client paid {paid}, it {server}, and another had {other}");
    expect("the client of a server that hangs", paid, A_FIFTH);
    expect("a server that hangs", server, 350..=800);
    // Without shares, it would have nothing, because the server has a higher priority.
    expect("a Thread beside a server that hangs", other, A_FIFTH);

    assert_eq!(kernel::stop(client), Ok(()));
    let [paid, server, other, _] = stage.measure(500);
    say!("ktest: its client is stopped, and paid {paid}, it {server}, and another had {other}");
    assert_eq!(paid, 0, "a stopped client pays");
    expect("a server without a client", server, 600..=900);
    expect("a Thread beside a server without a client", other, A_FIFTH);
    stage.finish();
}

/// If the client of a chain is stopped, the first server is the client of the second one.
fn a_chain_loses_its_client() {
    let mut stage = Stage::new([200, 200, 100, 200]);
    let [first, second] = [(); 2].map(|()| stage.kit.object(object::ENDPOINT, 0));
    let [one, two] = [(); 2].map(|()| stage.kit.object(object::REPLY, 0));
    stage.thread(3, SERVER, hang, pack([second, two, NONE, NONE]));
    stage.thread(2, SERVER, ask_on, pack([first, one, second, NONE]));
    let client = stage.thread(1, TOOL, ask, pack([first, NONE, NONE, NONE]));
    stage.thread(4, LOW, compute, 0);
    let before = stage.measure(500);
    assert_eq!(kernel::stop(client), Ok(()));
    let after = stage.measure(500);
    say!("ktest: a chain of a client and two servers paid {before:?}, and then {after:?}");
    expect("the client of a chain", before[0], A_FIFTH);
    expect("the server in the middle", before[1], 0..=50);
    assert_eq!(after[0], 0, "a stopped client pays");
    expect("the server that is the client now", after[1], A_FIFTH);
    for other in [before[3], after[3]] {
        expect("a Thread beside a chain", other, A_FIFTH);
    }
    stage.finish();
}

/// Calls the other one, and then answers its call, for ever. The slots are the Endpoint of the
/// other one, the own one, the own Reply, and any slot but 0 if this Thread begins.
extern "C" fn call_each_other(slots: u64) -> ! {
    let [other, own, reply, begins] = unpack(slots);
    let call = || {
        let answer = kernel::call_endpoint(other, Message::default(), 0);
        assert!(answer.is_ok(), "{answer:?}");
    };
    if begins != NONE {
        call();
    }
    loop {
        let request = kernel::recv(own, reply.raw(), 0);
        assert!(request.is_ok(), "{request:?}");
        assert_eq!(kernel::reply(reply, Message::default()), Ok(()));
        call();
    }
}

/// Two Threads that call each other all the time are always at the front of their queue. They
/// cannot take the time of others that way.
fn two_threads_call_each_other() {
    let mut stage = Stage::new([200, 100, 200, 0]);
    let [a, b] = [(); 2].map(|()| stage.kit.object(object::ENDPOINT, 0));
    let [reply_a, reply_b] = [(); 2].map(|()| stage.kit.object(object::REPLY, 0));
    stage.thread(1, SERVER, call_each_other, pack([b, a, reply_a, MAIN]));
    stage.thread(2, SERVER, call_each_other, pack([a, b, reply_b, NONE]));
    stage.thread(3, LOW, compute, 0);
    let [first, second, other, _] = stage.measure(500);
    say!("ktest: two Threads that call each other had {first} and {second}, another {other}");
    expect("a Thread beside two that call each other", other, A_FIFTH);
    expect("two that call each other", first + second, 600..=900);
    stage.finish();
}

/// 1,000 Threads whose share is used up do not hold up one that has time left, although their
/// priority is higher.
fn a_thousand_threads_without_time() {
    let mut stage = Stage::new([1, 500, 0, 0]);
    stage.crowd(1000, 1, HIGHEST - 1);
    stage.thread(2, LOW, compute, 0);
    let [many, one, ..] = stage.measure(1000);
    say!("ktest: 1,000 Threads with a tiny share had {many}, and one with half the time {one}");
    expect("a Thread against 1,000", one, 350..=700);
    expect("1,000 Threads with a tiny share", many, 300..=650);
    stage.finish();
}

/// `set_share` takes a share away from 1,000 Ready Threads, which needs many steps. They lose
/// it, and all go on without one.
fn set_share_with_a_thousand_threads() {
    let mut stage = Stage::new([400, 500, 0, 0]);
    stage.crowd(1000, 1, HIGHEST - 1);
    stage.thread(2, LOW, compute, 0);
    let [many, ..] = stage.measure(300);
    expect("1,000 Threads with a share", many, 250..=700);

    let start = read_counter();
    assert_eq!(kernel::set_share(SHARES, 1, 400), Ok(()));
    let time = (read_counter() - start) / ticks(1).div_ceil(1000);
    assert_eq!(kernel::time_used(SHARES, 1), Ok(0));
    let [many, one, ..] = stage.measure(500);
    say!("ktest: `set_share` took {time} us for 1,000 Threads. One had {one} after that");
    assert_eq!(many, 0, "Threads have kept a share that was set");
    // They take all of the spare time. If the kernel had lost them, this one would have it.
    expect("a Thread beside 1,000 without a share", one, 350..=700);
    stage.finish();
}
