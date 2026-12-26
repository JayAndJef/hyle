//! Untrusted programs: who can be marked, and how often the processor forgets for them.
//!
//! Nobody can test that nothing leaks. These tests count how often the kernel lets the
//! processor forget its guesses, and how often it clears the buffers. Whether it can do that at
//! all depends on the processor. QEMU imitates none that is good enough, so without hardware
//! virtualisation only the errors are tested.
//!
//! **An interrupt also enters the kernel,** and can come at any time. So a count can be higher
//! than what the test itself causes, but never lower. Where the exact number matters, the
//! smallest one of many tries counts.

use core::arch::asm;
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

use abi::{BootInfo, Error, SlotName, object, rights};
use ktest::kernel::{self, Message};
use ktest::say;

use crate::kit::{HIGHEST, Kit, MAIN, TABLE};

/// How often a test repeats something and counts all of it.
const ROUNDS: u64 = 1000;
/// How often a test tries something of which the smallest count matters.
const TRIES: u64 = 100;
/// The most that interrupts can add during [`ROUNDS`]. A turn takes 10 ms, and so many rounds
/// need less than one, if the computer that runs QEMU does not stop it for seconds.
const INTERRUPTED: u64 = ROUNDS / 2;

/// All interrupts.
const INTERRUPTS: SlotName = SlotName::own(BootInfo::INTERRUPTS);
/// The number of the timer.
const TIMER: u64 = 176;
/// How long the processor sleeps in a test, in billionths of a second.
const SLEEP: u64 = 200_000;

/// Whether the forgetting could be tested. The last line of `ktest` says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forgetting {
    /// It was, and everything was right.
    Tested,
    /// The kernel cannot protect others from untrusted programs on this processor.
    NotTested,
}

impl fmt::Display for Forgetting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Tested => "",
            Self::NotTested => ", forgetting NOT TESTED (no protection)",
        })
    }
}

/// Runs all tests of this module that this processor allows.
pub fn run(info: &BootInfo) -> Forgetting {
    assert!(info.protection <= 1, "`protection` is {}", info.protection);
    let is_possible = info.protection == 1;
    errors(is_possible);
    if !is_possible {
        assert_eq!(counts(), Counts::default(), "nobody can be marked");
        return Forgetting::NotTested;
    }
    let clears = asks_a_server();
    trusted_programs_pay_nothing();
    calls_that_return_at_once(clears);
    a_mark_is_passed_on();
    marked_later();
    debug_calls(clears);
    asleep();
    registers_survive();
    // `xtask` compares this with the line of the kernel.
    let buffers = if clears {
        "are cleared"
    } else {
        "need no clearing"
    };
    say!("ktest: untrusted programs tested, and buffers {buffers}");
    Forgetting::Tested
}

/// Mistakes give the specified errors, in the specified order.
fn errors(is_possible: bool) {
    let mut kit = Kit::new();
    let empty = kit.slot();
    assert_eq!(kernel::distrust(empty), Err(Error::EmptySlot));
    assert_eq!(kernel::distrust(SlotName::own(0)), Err(Error::InvalidSlot));
    assert_eq!(kernel::distrust(TABLE), Err(Error::WrongKind));
    assert_eq!(kernel::distrust(MAIN), Err(Error::NotStopped));
    let thread = kit.thread(HIGHEST, serve, 0);
    let expected = if is_possible {
        Ok(())
    } else {
        Err(Error::NoProtection)
    };
    // The second time changes nothing.
    for _ in 0..2 {
        assert_eq!(kernel::distrust(thread), expected);
    }
    kit.finish();
}

/// What `debug_forgotten` returns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    /// How often the processor has forgotten its guesses.
    forgotten: u64,
    /// How often its buffers have been cleared.
    cleared: u64,
}

impl Counts {
    /// Returns how much was added since `before`.
    const fn since(self, before: Self) -> Self {
        Self {
            forgotten: self.forgotten - before.forgotten,
            cleared: self.cleared - before.cleared,
        }
    }
}

/// Asks the kernel for both counts since boot.
fn counts() -> Counts {
    match kernel::debug_forgotten() {
        Ok((forgotten, cleared)) => Counts { forgotten, cleared },
        Err(error) => panic!("no counts: {error:?}"),
    }
}

/// The slots that the Threads of a test use. A Thread gets only one number when it starts, and
/// that is its own slot.
static SLOTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// The place of the Endpoint of the server in [`SLOTS`].
const ENDPOINT: usize = 0;
/// The place of its Reply.
const REPLY: usize = 1;
/// The place of the Notification with which a Thread says that it is done.
const DONE: usize = 2;
/// The place of a Thread that another one starts, or of the Notification of the timer.
const OTHER: usize = 3;

/// Returns the slot at a place of [`SLOTS`].
fn slot(place: usize) -> SlotName {
    SlotName::from_raw(SLOTS[place].load(Ordering::SeqCst))
}

/// The smallest counts that a Thread has seen: as in [`Counts`].
static SMALLEST: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Lets a Thread do its work once each time when it is started.
fn work_when_started(own_slot: u64, work: impl Fn()) -> ! {
    loop {
        work();
        assert_eq!(kernel::signal(slot(DONE)), Ok(()));
        assert_eq!(kernel::stop(SlotName::from_raw(own_slot)), Ok(()));
    }
}

/// Answers every message.
extern "C" fn serve(_: u64) -> ! {
    let (endpoint, reply) = (slot(ENDPOINT), slot(REPLY));
    let mut received = kernel::recv(endpoint, reply.raw(), 0);
    loop {
        assert!(received.is_ok(), "no message: {received:?}");
        received = kernel::reply_recv(endpoint, reply, Message::new(0, &[]), 0);
    }
}

/// Asks the server many times.
extern "C" fn ask(own_slot: u64) -> ! {
    work_when_started(own_slot, || {
        for _ in 0..ROUNDS {
            let answer = kernel::call_endpoint(slot(ENDPOINT), Message::new(1, &[]), 0);
            assert!(answer.is_ok(), "no answer: {answer:?}");
        }
    })
}

/// Makes many calls that return at once.
extern "C" fn enter_often(own_slot: u64) -> ! {
    work_when_started(own_slot, || {
        for _ in 0..ROUNDS {
            enter_once();
        }
    })
}

/// Makes a call that returns at once, because it does not exist.
fn enter_once() {
    assert_eq!(kernel::raw(999), Err(Error::InvalidCall));
}

/// Starts another Thread, and leaves it to that one to say that it is done.
extern "C" fn start_other(own_slot: u64) -> ! {
    assert_eq!(kernel::start(slot(OTHER)), Ok(()));
    loop {
        assert_eq!(kernel::stop(SlotName::from_raw(own_slot)), Ok(()));
    }
}

/// Counts what `work` adds, many times, and keeps the smallest counts in [`SMALLEST`].
fn count_smallest(work: impl Fn()) {
    let mut smallest = [u64::MAX; 2];
    for _ in 0..TRIES {
        let before = counts();
        work();
        let added = counts().since(before);
        smallest[0] = smallest[0].min(added.forgotten);
        smallest[1] = smallest[1].min(added.cleared);
    }
    for (place, value) in SMALLEST.iter().zip(smallest) {
        place.store(value, Ordering::SeqCst);
    }
}

/// Asks for the counts twice, with nothing in between.
extern "C" fn count_nothing(own_slot: u64) -> ! {
    work_when_started(own_slot, || count_smallest(|| {}))
}

/// Asks for the counts twice, with one call in between.
extern "C" fn count_one_call(own_slot: u64) -> ! {
    work_when_started(own_slot, || count_smallest(enter_once))
}

/// Asks for the counts twice, and lets the processor sleep in between.
extern "C" fn count_sleep(own_slot: u64) -> ! {
    work_when_started(own_slot, || {
        count_smallest(|| {
            assert!(kernel::set_timer(INTERRUPTS, TIMER, SLEEP).is_ok());
            assert!(kernel::wait(slot(OTHER)).is_ok(), "no signal of the timer");
        });
    })
}

/// The objects of one test.
struct Test {
    /// Everything that it has made.
    kit: Kit,
    /// The Notification that it waits at.
    done: SlotName,
}

impl Test {
    /// Makes the objects that every test needs.
    fn new() -> Self {
        let mut kit = Kit::new();
        let done = kit.object(object::NOTIFICATION, 0);
        let source = with_badge(&mut kit, done);
        SLOTS[DONE].store(source.raw(), Ordering::SeqCst);
        Self { kit, done }
    }

    /// Starts a server without a mark, and lets it run until it waits.
    fn add_server(&mut self) {
        let endpoint = self.kit.object(object::ENDPOINT, 0);
        let reply = self.kit.object(object::REPLY, 0);
        SLOTS[ENDPOINT].store(endpoint.raw(), Ordering::SeqCst);
        SLOTS[REPLY].store(reply.raw(), Ordering::SeqCst);
        let server = self.kit.thread(HIGHEST, serve, 0);
        assert_eq!(kernel::start(server), Ok(()));
        kernel::yield_now();
    }

    /// Makes a Thread that is not started yet.
    fn thread(&mut self, entry: extern "C" fn(u64) -> !) -> SlotName {
        let own_slot = self.kit.next_slot().raw();
        self.kit.thread(HIGHEST, entry, own_slot)
    }

    /// The same, with a mark.
    fn untrusted(&mut self, entry: extern "C" fn(u64) -> !) -> SlotName {
        let thread = self.thread(entry);
        assert_eq!(kernel::distrust(thread), Ok(()));
        thread
    }

    /// Starts a Thread, waits until it or another one is done, and returns what was added to
    /// the counts meanwhile.
    fn run(&self, thread: SlotName) -> Counts {
        let before = counts();
        assert_eq!(kernel::start(thread), Ok(()));
        assert!(kernel::wait(self.done).is_ok(), "nobody is done");
        let added = counts().since(before);
        // It stops itself right after its signal. If its turn has ended in between, it does
        // that now.
        kernel::yield_now();
        kernel::yield_now();
        added
    }

    /// Runs a Thread that counts by itself, and returns its smallest counts.
    fn smallest(&self, thread: SlotName) -> Counts {
        self.run(thread);
        let [forgotten, cleared] =
            [0, 1].map(|index: usize| SMALLEST[index].load(Ordering::SeqCst));
        Counts { forgotten, cleared }
    }
}

/// Makes a capability for signals to this Notification, with a badge.
fn with_badge(kit: &mut Kit, notification: SlotName) -> SlotName {
    let source = kit.slot();
    assert_eq!(kernel::copy(notification, source, rights::WRITE, 1), Ok(()));
    source
}

/// Checks a count of [`ROUNDS`] times `each`, to which interrupts can have added something.
fn about(count: u64, each: u64) {
    let least = ROUNDS * each;
    let expected = least..least + INTERRUPTED;
    assert!(expected.contains(&count), "{count} is not in {expected:?}");
}

/// Checks how often the buffers were cleared, if this processor needs that.
fn about_if(clears: bool, count: u64) {
    if clears {
        about(count, 1);
    } else {
        assert_eq!(count, 0, "the buffers need no clearing");
    }
}

/// An untrusted program asks a trusted one. The processor forgets when the kernel is entered,
/// and again before the answer arrives. Returns whether the buffers were cleared.
fn asks_a_server() -> bool {
    let mut test = Test::new();
    test.add_server();
    let client = test.untrusted(ask);
    let added = test.run(client);
    say!("ktest: {ROUNDS} questions of an untrusted program: {added:?}");
    about(added.forgotten, 2);
    let clears = added.cleared != 0;
    about_if(clears, added.cleared);
    test.kit.finish();
    clears
}

/// The same without a mark adds nothing at all, although untrusted programs have run before.
fn trusted_programs_pay_nothing() {
    let mut test = Test::new();
    test.add_server();
    for entry in [ask, enter_often] {
        let thread = test.thread(entry);
        assert_eq!(test.run(thread), Counts::default());
    }
    test.kit.finish();
}

/// If no other Thread runs in between, the processor forgets once in each call and not twice.
fn calls_that_return_at_once(clears: bool) {
    let mut test = Test::new();
    let thread = test.untrusted(enter_often);
    // The second time, it goes on where it has stopped.
    for _ in 0..2 {
        let added = test.run(thread);
        about(added.forgotten, 1);
        about_if(clears, added.cleared);
    }
    test.kit.finish();
}

/// What an untrusted program starts is untrusted too, and stays so.
fn a_mark_is_passed_on() {
    let mut test = Test::new();
    let other = test.thread(enter_often);
    SLOTS[OTHER].store(other.raw(), Ordering::SeqCst);
    let first = test.untrusted(start_other);
    about(test.run(first).forgotten, 1);
    // Now this Thread, which has no mark, starts it.
    about(test.run(other).forgotten, 1);
    test.kit.finish();
}

/// A Thread that has run without a mark can get one.
fn marked_later() {
    let mut test = Test::new();
    let thread = test.thread(enter_often);
    assert_eq!(test.run(thread), Counts::default());
    assert_eq!(kernel::distrust(thread), Ok(()));
    about(test.run(thread).forgotten, 1);
    test.kit.finish();
}

/// The kernel answers `debug_forgotten` without choosing a Thread. The first count has the entry
/// of the call, and the second one does not have the return.
fn debug_calls(clears: bool) {
    let mut test = Test::new();
    for (entry, calls) in [
        (count_nothing as extern "C" fn(u64) -> !, 1),
        (count_one_call, 2),
    ] {
        let thread = test.untrusted(entry);
        let expected = Counts {
            forgotten: calls,
            cleared: if clears { calls } else { 0 },
        };
        assert_eq!(test.smallest(thread), expected);
    }
    test.kit.finish();
}

/// The interrupt that wakes the processor comes from no program. So the processor forgets
/// nothing then, and also nothing before the same Thread goes on.
fn asleep() {
    let mut test = Test::new();
    let bell = test.kit.object(object::NOTIFICATION, 0);
    SLOTS[OTHER].store(bell.raw(), Ordering::SeqCst);
    let timer = with_badge(&mut test.kit, bell);
    assert_eq!(kernel::bind(INTERRUPTS, TIMER, timer.raw()), Ok(()));
    let thread = test.untrusted(count_sleep);
    // The calls are `set_timer`, `wait` and the second `debug_forgotten`.
    assert_eq!(test.smallest(thread).forgotten, 3);
    assert_eq!(kernel::bind(INTERRUPTS, TIMER, 0), Ok(()));
    test.kit.finish();
}

/// The flags that a program can set and that no other test needs: carry, parity, adjust, zero,
/// sign and overflow.
const FLAGS: u64 = 0x8d5;

/// Makes a call with these flags and with numbers in all other registers that a call keeps.
/// Fails if one of them has changed.
fn keeps_registers(flags: u64) {
    let mut kept = [
        0x1111, 0x2222, 0x3333, 0x4444, 0x5555, 0x6666, 0x7777, 0x8888, 0x9999, 0xaaaa,
    ]
    .map(|value: u64| value << 40 | value);
    let before = kept;
    let (result, after): (u64, u64);
    let [a, b, c, d, e, f, g, h, i, j] = &mut kept;
    // SAFETY: the call does not exist, so the kernel changes nothing but `rax`, `rcx` and `r11`.
    unsafe {
        asm!(
            "push r11",
            "popfq",
            "syscall",
            "pushfq",
            "pop r11",
            inlateout("rax") 999_u64 => result,
            // Bits 1 and 9 are always set in a program.
            inlateout("r11") flags | 1 << 1 | 1 << 9 => after,
            inlateout("rdi") *a, inlateout("rsi") *b, inlateout("rdx") *c, inlateout("r8") *d,
            inlateout("r9") *e, inlateout("r10") *f, inlateout("r12") *g, inlateout("r13") *h,
            inlateout("r14") *i, inlateout("r15") *j,
            lateout("rcx") _,
        );
    };
    assert_eq!(result, Error::InvalidCall.number());
    assert_eq!(kept, before);
    assert_eq!(after & FLAGS, flags);
}

/// Lets each flag be on and off in some call.
extern "C" fn use_registers(own_slot: u64) -> ! {
    work_when_started(own_slot, || {
        for flags in [0, FLAGS, 0x040, 0x895, 0x001, 0x8d4] {
            keeps_registers(flags);
        }
    })
}

/// What the kernel does before it returns to an untrusted program changes no register and no
/// flag, neither after a call nor after an interrupt.
fn registers_survive() {
    let mut test = Test::new();
    let thread = test.untrusted(use_registers);
    test.run(thread);
    test.kit.finish();
    crate::threads::registers_survive(true);
}
