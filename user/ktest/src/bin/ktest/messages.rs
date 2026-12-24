//! Messages, signals and faults between real Threads.
//!
//! `kcore`'s own tests check the rules. These check that messages pass through
//! the real registers, that a Thread sleeps while it waits, and that a fault
//! handler can repair what a Thread needs.

use core::arch::x86_64::_rdtsc;
use core::sync::atomic::{AtomicU64, Ordering};

use abi::{Error, FAULT, SlotName, object, rights};
use ktest::kernel::{self, Message, Received};
use ktest::say;

use crate::kit::{DATA, HIGHEST, Kit, SPACE, is_stopped};

/// Runs all tests of this module.
pub fn run() {
    let mut kit = Kit::new();
    let world = World::new(&mut kit);
    add_numbers(&world);
    all_registers_pass(&world);
    many_clients(&mut kit, &world);
    send_a_page(&mut kit, &world);
    kit.finish();
    signals();
    message_or_signal();
    pager();
    server_goes_away();
    server_goes_away_with_a_lent_reply();
    nobody_starves();
    kernel_time_counts();
    everybody_waits();
}

/// The objects that most tests here use.
struct World {
    /// The first capability for the server's Endpoint, without a badge.
    endpoint: SlotName,
    /// A copy with badge 42.
    client: SlotName,
}

/// What the server does with a message, by its label.
mod request {
    /// Answers with the sum of the first two words, and the badge.
    pub const ADD: u64 = 1;
    /// Answers with all words, each plus 1, and the label plus 1.
    pub const COUNT_UP: u64 = 2;
    /// Maps the Page that comes with the message, and answers with the number in
    /// it. Word 1 is the address.
    pub const READ_PAGE: u64 = 3;
}

/// The slot where the server takes capabilities. No [`Kit`] uses it.
const GIFT: SlotName = SlotName::own(590);

/// Answers requests for ever. `slots` holds the slot of its Endpoint, and that of
/// its Reply in the upper half.
extern "C" fn serve(slots: u64) -> ! {
    let endpoint = SlotName::from_raw(slots & 0xffff_ffff);
    let reply = SlotName::from_raw(slots >> 32);
    let mut next = kernel::recv(endpoint, reply.raw(), GIFT.raw());
    loop {
        let answer = match next {
            Ok(message) => match message.label {
                request::ADD => {
                    let [a, b, ..] = message.words;
                    Message::new(0, &[a + b, message.badge])
                }
                request::COUNT_UP => {
                    Message::new(message.label + 1, &message.words.map(|word| word + 1))
                }
                request::READ_PAGE => read_page(message.words[0], message.has_capability),
                label => Message::new(u64::MAX, &[label]),
            },
            Err(error) => panic!("the server cannot receive: {error:?}"),
        };
        next = kernel::reply_recv(endpoint, reply, answer, GIFT.raw());
    }
}

/// Maps the Page in [`GIFT`], reads the number at its start and gives it back.
fn read_page(address: u64, has_capability: bool) -> Message {
    assert!(has_capability, "the Page did not arrive");
    assert_eq!(kernel::map_page(GIFT, SPACE, address, rights::READ), Ok(()));
    // SAFETY: the Page is mapped there, and its owner waits for the answer.
    let number = unsafe { (address as *const u64).read_volatile() };
    assert_eq!(kernel::delete(GIFT), Ok(()));
    Message::new(0, &[number])
}

impl World {
    /// Starts a server with the priority of the first Thread.
    fn new(kit: &mut Kit) -> Self {
        let endpoint = kit.object(object::ENDPOINT, 0);
        let reply = kit.object(object::REPLY, 0);
        let slots = reply.raw() << 32 | endpoint.raw();
        let server = kit.thread(HIGHEST, serve, slots);
        assert_eq!(kernel::start(server), Ok(()));
        let client = kit.slot();
        let sender = rights::WRITE | rights::EXTRA;
        assert_eq!(kernel::copy(endpoint, client, sender, 42), Ok(()));
        Self { endpoint, client }
    }
}

/// The example of the specification.
fn add_numbers(world: &World) {
    for round in 0..100 {
        let question = Message::new(request::ADD, &[20, round]);
        let answer = kernel::call_endpoint(world.client, question, 0).unwrap_or_else(fail);
        assert_eq!((answer.badge, answer.label), (0, 0));
        assert_eq!(answer.words, [20 + round, 42, 0, 0]);
        assert!(!answer.has_capability);
    }
}

/// Ends the test with an error that must not happen.
fn fail<T>(error: Error) -> T {
    panic!("unexpected error {error:?}")
}

/// Every word arrives where it belongs, in both directions.
fn all_registers_pass(world: &World) {
    let words = [0x1111 << 48, 0x2222 << 32, 0x3333 << 16, 0x4444];
    let question = Message::new(request::COUNT_UP, &words);
    let answer = kernel::call_endpoint(world.client, question, 0).unwrap_or_else(fail);
    assert_eq!(answer.label, request::COUNT_UP + 1);
    assert_eq!(answer.words, words.map(|word| word + 1));
}

/// How many clients have the right answers.
static SERVED: AtomicU64 = AtomicU64::new(0);

/// Asks the server many times. `argument` holds the slot of its capability, and
/// its own number in the upper half.
extern "C" fn ask_often(argument: u64) -> ! {
    let endpoint = SlotName::from_raw(argument & 0xffff_ffff);
    let number = argument >> 32;
    for round in 0..200 {
        let question = Message::new(request::ADD, &[number, round]);
        let answer = kernel::call_endpoint(endpoint, question, 0).unwrap_or_else(fail);
        // The badge says who has asked.
        assert_eq!(answer.words, [number + round, 100 + number, 0, 0]);
    }
    SERVED.fetch_add(1, Ordering::SeqCst);
    loop {
        kernel::yield_now();
    }
}

/// Several clients use one server at the same time, and nobody gets the answer of
/// somebody else.
fn many_clients(kit: &mut Kit, world: &World) {
    SERVED.store(0, Ordering::SeqCst);
    const CLIENTS: u64 = 5;
    for number in 0..CLIENTS {
        let client = kit.slot();
        let badge = 100 + number;
        let copy = kernel::copy(world.endpoint, client, rights::WRITE, badge);
        assert_eq!(copy, Ok(()));
        let thread = kit.thread(HIGHEST, ask_often, number << 32 | client.raw());
        assert_eq!(kernel::start(thread), Ok(()));
    }
    while SERVED.load(Ordering::SeqCst) < CLIENTS {
        kernel::yield_now();
    }
}

/// A capability passes with a message, and only with the right for it.
fn send_a_page(kit: &mut Kit, world: &World) {
    let (page, address) = kit.page();
    // SAFETY: the Page is mapped there, and nobody else uses it yet.
    unsafe { (address as *mut u64).write_volatile(0xcafe) };
    let mut question = Message::new(request::READ_PAGE, &[kit.address(1)]);
    question.capability = page.raw();
    let answer = kernel::call_endpoint(world.client, question, 0).unwrap_or_else(fail);
    assert_eq!(answer.words[0], 0xcafe);

    let weak = kit.slot();
    let copy = kernel::copy(world.endpoint, weak, rights::WRITE, 1);
    assert_eq!(copy, Ok(()));
    let refused = kernel::call_endpoint(weak, question, 0);
    assert_eq!(refused, Err(Error::MissingRight));
}

/// Signals once, and then only gives up its turns.
extern "C" fn signal_once(notification: u64) -> ! {
    let result = kernel::signal(SlotName::from_raw(notification));
    assert_eq!(result, Ok(()));
    loop {
        kernel::yield_now();
    }
}

/// A Thread sleeps until a signal comes, and signals before that are not lost.
fn signals() {
    let mut kit = Kit::new();
    let notification = kit.object(object::NOTIFICATION, 0);
    let [one, four] = [1, 4].map(|badge| {
        let copy = kit.slot();
        let result = kernel::copy(notification, copy, rights::WRITE, badge);
        assert_eq!(result, Ok(()));
        copy
    });
    for source in [one, four, one] {
        assert_eq!(kernel::signal(source), Ok(()));
    }
    assert_eq!(kernel::wait(notification), Ok(5));
    let late = kit.thread(HIGHEST, signal_once, four.raw());
    assert_eq!(kernel::start(late), Ok(()));
    assert_eq!(kernel::wait(notification), Ok(4));
    assert_eq!(kernel::wait(one), Err(Error::MissingRight));
    kit.finish();
}

/// Waits for signals, and stores the number of the error. `argument` holds the slot of
/// a Notification.
extern "C" fn wait_once(notification: u64) -> ! {
    let result = kernel::wait(SlotName::from_raw(notification));
    let error = result.err().map_or(u64::MAX, Error::number);
    WAITED.store(error, Ordering::SeqCst);
    loop {
        kernel::yield_now();
    }
}

/// The result of [`wait_once`].
static WAITED: AtomicU64 = AtomicU64::new(0);

/// A Thread receives messages and signals with one call, and can tell them apart.
fn message_or_signal() {
    let mut kit = Kit::new();
    let endpoint = kit.object(object::ENDPOINT, 0);
    let reply = kit.object(object::REPLY, 0);
    let notification = kit.object(object::NOTIFICATION, 0);
    let [client, source] = [(); 2].map(|()| kit.slot());
    assert_eq!(kernel::copy(endpoint, client, rights::WRITE, 42), Ok(()));
    let result = kernel::copy(notification, source, rights::WRITE, 0x50);
    assert_eq!(result, Ok(()));
    let receive = || {
        let [reply, notification] = [reply, notification].map(SlotName::raw);
        kernel::recv_or_signal(endpoint, reply, 0, notification).unwrap_or_else(fail)
    };
    let signal = Received {
        badge: 0x50,
        label: 0,
        words: [0; 4],
        has_capability: false,
        is_signal: true,
    };

    // The signal is there already.
    assert_eq!(kernel::signal(source), Ok(()));
    assert_eq!(receive(), signal);

    // It comes while this Thread waits.
    let late = kit.thread(HIGHEST, signal_once, source.raw());
    assert_eq!(kernel::start(late), Ok(()));
    assert_eq!(receive(), signal);

    // Both are there, and the signal comes first.
    let asking = kit.thread(HIGHEST, ask_with_words, client.raw());
    assert_eq!(kernel::start(asking), Ok(()));
    for _ in 0..3 {
        kernel::yield_now();
    }
    assert_eq!(kernel::signal(source), Ok(()));
    assert_eq!(receive(), signal);
    let message = receive();
    assert_eq!((message.badge, message.is_signal), (42, false));
    assert_eq!((message.label, message.words), (5, [6, 7, 8, 9]));

    // The answer passes, although a signal is there for this Thread.
    assert_eq!(kernel::signal(source), Ok(()));
    let answer = Message::new(0, &[1]);
    let next = kernel::reply_recv_or_signal(endpoint, reply, answer, 0, notification.raw());
    assert_eq!(next, Ok(signal));
    while ANSWERED.load(Ordering::SeqCst) == 0 {
        kernel::yield_now();
    }

    // Two Threads cannot wait for the same signals in different ways.
    let other = kit.thread(HIGHEST, wait_once, notification.raw());
    assert_eq!(kernel::start(other), Ok(()));
    for _ in 0..3 {
        kernel::yield_now();
    }
    assert_eq!(WAITED.load(Ordering::SeqCst), 0, "it did not wait");
    let refused = kernel::recv_or_signal(endpoint, 0, 0, notification.raw());
    assert_eq!(refused, Err(Error::NotificationInUse));
    kit.finish();
}

/// Whether [`ask_with_words`] has its answer.
static ANSWERED: AtomicU64 = AtomicU64::new(0);

/// Asks once, with a different number in each part of the message.
extern "C" fn ask_with_words(endpoint: u64) -> ! {
    let question = Message::new(5, &[6, 7, 8, 9]);
    let endpoint = SlotName::from_raw(endpoint);
    let answer = kernel::call_endpoint(endpoint, question, 0).unwrap_or_else(fail);
    assert_eq!((answer.label, answer.words), (0, [1, 0, 0, 0]));
    ANSWERED.store(1, Ordering::SeqCst);
    loop {
        kernel::yield_now();
    }
}

/// What [`read_number`] has read.
static NUMBER: AtomicU64 = AtomicU64::new(0);

/// Reads a number from an address where nothing may be mapped yet.
extern "C" fn read_number(address: u64) -> ! {
    // SAFETY: the kernel does not let this continue before the address is mapped.
    let number = unsafe { (address as *const u64).read_volatile() };
    NUMBER.store(number, Ordering::SeqCst);
    loop {
        kernel::yield_now();
    }
}

/// The address of the jump in [`jump_nowhere`].
static JUMP: AtomicU64 = AtomicU64::new(0);

/// Stores the address of its jump, and jumps to an address that cannot exist.
extern "C" fn jump_nowhere(_: u64) -> ! {
    // SAFETY: none. The kernel tells the handler.
    unsafe {
        core::arch::asm!(
            "lea {jump}, [rip + 2f]",
            "mov [rip + {place}], {jump}",
            "2: jmp {target}",
            jump = in(reg) 0_u64,
            place = sym JUMP,
            target = in(reg) 1_u64 << 63,
            options(noreturn),
        )
    }
}

/// A handler maps the Page that a Thread needs, and the Thread notices nothing.
/// This is how a memory server works.
fn pager() {
    let mut kit = Kit::new();
    let endpoint = kit.object(object::ENDPOINT, 0);
    let reply = kit.object(object::REPLY, 0);
    let faults = kit.slot();
    assert_eq!(kernel::copy(endpoint, faults, rights::WRITE, 7), Ok(()));
    let (page, filled) = kit.page();
    // SAFETY: the Page is mapped there, and nobody else uses it.
    unsafe { (filled as *mut u64).write_volatile(1234) };
    assert_eq!(kernel::unmap(page), Ok(()));

    let missing = kit.address(1);
    let thread = kit.thread(HIGHEST, read_number, missing);
    assert_eq!(kernel::attach(thread, 3, faults), Ok(()));
    assert_eq!(kernel::start(thread), Ok(()));
    let fault = kernel::recv(endpoint, reply.raw(), 0).unwrap_or_else(fail);
    assert_eq!((fault.badge, fault.label), (7, FAULT));
    // A page fault, by reading in a program, of a Page that is not there.
    assert_eq!(fault.words[..3], [14, missing, 4]);
    kit.map(page, SPACE, missing, DATA);
    assert_eq!(kernel::reply(reply, Message::default()), Ok(()));
    while NUMBER.load(Ordering::SeqCst) == 0 {
        kernel::yield_now();
    }
    assert_eq!(NUMBER.load(Ordering::SeqCst), 1234);

    // The handler can also give up. Asked to go on, this Thread has a problem again.
    let lost = kit.thread(HIGHEST, jump_nowhere, 0);
    assert_eq!(kernel::attach(lost, 3, faults), Ok(()));
    assert_eq!(kernel::start(lost), Ok(()));
    let first = kernel::recv(endpoint, reply.raw(), 0).unwrap_or_else(fail);
    let again = kernel::reply_recv(endpoint, reply, Message::default(), 0);
    let again = again.unwrap_or_else(fail);
    assert_eq!((first.label, first.words[0]), (FAULT, 13));
    if first.words[3] == 1 << 63 {
        // This processor has jumped before it noticed. The kernel does not go back to an
        // address that cannot exist. It chooses one where nothing can be mapped.
        let nowhere = 0x7fff_ffff_f000;
        assert_eq!(
            (again.label, again.words),
            (FAULT, [14, nowhere, 0x14, nowhere])
        );
    } else {
        // This one has not jumped, so it tries again.
        assert_eq!(first.words[3], JUMP.load(Ordering::SeqCst));
        assert_eq!((again.label, again.words), (FAULT, first.words));
    }
    assert_eq!(kernel::reply(reply, Message::new(1, &[])), Ok(()));
    assert!(is_stopped(lost));
    kit.finish();
}

/// The results of Threads that run [`ask_once`].
static RESULTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Asks once and stores the number of the error. `argument` holds the slot of its
/// capability, and its own number in the upper half.
extern "C" fn ask_once(argument: u64) -> ! {
    let endpoint = SlotName::from_raw(argument & 0xffff_ffff);
    let number = usize::from(argument >> 32 != 0);
    let result = kernel::call_endpoint(endpoint, Message::default(), 0);
    let error = result.err().map_or(u64::MAX, Error::number);
    RESULTS[number].store(error, Ordering::SeqCst);
    loop {
        kernel::yield_now();
    }
}

/// Clients do not wait for ever if the objects of their server are taken back.
fn server_goes_away() {
    let mut kit = Kit::new();
    let service = kit.object(object::UNTYPED, 12);
    let [endpoint, reply, client] = [(); 3].map(|()| kit.slot());
    let make = |kind, slot| kernel::retype(service, kind, 0, 1, slot);
    assert_eq!(make(object::ENDPOINT, endpoint), Ok(()));
    assert_eq!(make(object::REPLY, reply), Ok(()));
    assert_eq!(kernel::copy(endpoint, client, rights::WRITE, 1), Ok(()));
    for number in 0..2 {
        let thread = kit.thread(HIGHEST, ask_once, number << 32 | client.raw());
        assert_eq!(kernel::start(thread), Ok(()));
    }
    // One client waits for its answer now, and the other one in the queue.
    assert!(kernel::recv(endpoint, reply.raw(), 0).is_ok());
    let wait = || {
        for _ in 0..3 {
            kernel::yield_now();
        }
        [0, 1].map(|number: usize| RESULTS[number].load(Ordering::SeqCst))
    };
    assert_eq!(wait(), [0, 0], "a client did not wait");
    assert_eq!(kernel::revoke(service), Ok(()));
    let mut results = wait();
    results.sort_unstable();
    let expected = [Error::Cancelled.number(), Error::NoReply.number()];
    assert_eq!(results, expected);
    kit.finish();
}

/// A client and a Thread with a fault do not wait for ever if their server is gone and
/// has received with Replies that live on, because they belong to somebody else.
fn server_goes_away_with_a_lent_reply() {
    let mut kit = Kit::new();
    let service = kit.object(object::UNTYPED, 12);
    let [endpoint, client] = [(); 2].map(|()| kit.slot());
    let made = kernel::retype(service, object::ENDPOINT, 0, 1, endpoint);
    assert_eq!(made, Ok(()));
    assert_eq!(kernel::copy(endpoint, client, rights::WRITE, 1), Ok(()));
    let lent = [(); 2].map(|()| kit.object(object::REPLY, 0));

    RESULTS[0].store(0, Ordering::SeqCst);
    let asks = kit.thread(HIGHEST, ask_once, client.raw());
    // Nothing is mapped at this address.
    let nowhere = kit.address(1);
    let fails = kit.thread(HIGHEST, read_number, nowhere);
    assert_eq!(kernel::attach(fails, 3, client), Ok(()));
    for (thread, reply) in [asks, fails].into_iter().zip(lent) {
        assert_eq!(kernel::start(thread), Ok(()));
        assert!(kernel::recv(endpoint, reply.raw(), 0).is_ok());
    }
    let wait = || {
        for _ in 0..3 {
            kernel::yield_now();
        }
        RESULTS[0].load(Ordering::SeqCst)
    };
    assert_eq!(wait(), 0, "the client did not wait");
    assert!(!is_stopped(fails), "the fault did not wait");

    assert_eq!(kernel::revoke(service), Ok(()));
    assert_eq!(wait(), Error::NoReply.number());
    assert!(is_stopped(fails));
    // The Replies are free, and an answer comes too late.
    for reply in lent {
        let answer = kernel::reply(reply, Message::default());
        assert_eq!(answer, Err(Error::NoCaller));
    }
    kit.finish();
}

/// Computes for ever.
extern "C" fn compute(_: u64) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

/// Calls the server for ever, without doing anything else.
extern "C" fn only_ask(endpoint: u64) -> ! {
    let endpoint = SlotName::from_raw(endpoint);
    let question = Message::new(request::COUNT_UP, &[]);
    loop {
        let answer = kernel::call_endpoint(endpoint, question, 0);
        assert!(answer.is_ok(), "the server is gone");
    }
}

/// Returns how many processor cycles pass while this Thread gives up 5 turns.
fn five_turns() -> u64 {
    kernel::yield_now();
    // SAFETY: every processor with 64-bit mode has this counter.
    let start = unsafe { _rdtsc() };
    for _ in 0..5 {
        kernel::yield_now();
    }
    // SAFETY: as above.
    let end = unsafe { _rdtsc() };
    end - start
}

/// The time that the kernel needs for calls counts too. A client and a server that
/// do nothing but pass messages keep the processor no longer than two Threads that
/// compute.
fn kernel_time_counts() {
    let mut kit = Kit::new();
    for _ in 0..2 {
        let thread = kit.thread(HIGHEST, compute, 0);
        assert_eq!(kernel::start(thread), Ok(()));
    }
    let computing = five_turns();
    kit.finish();

    let mut kit = Kit::new();
    let world = World::new(&mut kit);
    let client = kit.thread(HIGHEST, only_ask, world.client.raw());
    assert_eq!(kernel::start(client), Ok(()));
    let passing = five_turns();
    let percent = passing * 100 / computing;
    say!("ktest: two Threads that only pass messages take {percent} % of the usual time");
    assert!(percent < 150, "the kernel's time is for free");
    kit.finish();
}

/// Deletes the capability in one slot and then stops itself. `argument` holds that
/// slot, and that of its own Thread in the upper half.
extern "C" fn delete_and_stop(argument: u64) -> ! {
    let endpoint = SlotName::from_raw(argument & 0xffff_ffff);
    let itself = SlotName::from_raw(argument >> 32);
    assert_eq!(kernel::delete(endpoint), Ok(()));
    loop {
        assert_eq!(kernel::stop(itself), Ok(()));
    }
}

/// For a moment no Thread can run. The kernel must go on cleaning up, because
/// that wakes the first Thread.
fn everybody_waits() {
    let mut kit = Kit::new();
    let endpoint = kit.object(object::ENDPOINT, 0);
    let argument = kit.next_slot().raw() << 32 | endpoint.raw();
    // With a lower priority, it cannot run before this Thread waits.
    let other = kit.thread(HIGHEST - 1, delete_and_stop, argument);
    assert_eq!(kernel::start(other), Ok(()));
    assert_eq!(kernel::recv(endpoint, 0, 0), Err(Error::Cancelled));
    kit.finish();
}

/// How often Threads that run [`wake_each_other`] have worked.
static ROUNDS: AtomicU64 = AtomicU64::new(0);

/// Wakes a partner, works for a while and waits to be woken by it, for ever.
/// `argument` holds the slot for its own signals, and that of the partner's in the
/// upper half.
///
/// The work comes right before the call that waits. A kernel that charges a Thread
/// only after its call would let this one have the time for nothing.
extern "C" fn wake_each_other(argument: u64) -> ! {
    let own = SlotName::from_raw(argument & 0xffff_ffff);
    let partner = SlotName::from_raw(argument >> 32);
    loop {
        assert_eq!(kernel::signal(partner), Ok(()));
        // SAFETY: every processor with 64-bit mode has this counter.
        let start = unsafe { _rdtsc() };
        // SAFETY: as above.
        while unsafe { _rdtsc() } - start < 1_000_000 {
            core::hint::spin_loop();
        }
        ROUNDS.fetch_add(1, Ordering::Relaxed);
        assert_eq!(kernel::wait(own), Ok(1));
    }
}

/// Two Threads that wake each other all the time still use up their turns, so the
/// first Thread gets its own.
fn nobody_starves() {
    let mut kit = Kit::new();
    let [a, b] = [(); 2].map(|()| kit.object(object::NOTIFICATION, 0));
    for (own, partner) in [(a, b), (b, a)] {
        let argument = partner.raw() << 32 | own.raw();
        let thread = kit.thread(HIGHEST, wake_each_other, argument);
        assert_eq!(kernel::start(thread), Ok(()));
    }
    for _ in 0..5 {
        kernel::yield_now();
    }
    let rounds = ROUNDS.load(Ordering::Relaxed);
    say!("ktest: two Threads that wake each other worked {rounds} times in 5 turns");
    // Each of the two has a turn of 10 ms for each turn of this Thread. A round
    // takes a million cycles, so even at 5 GHz that makes 500.
    assert!(rounds < 1000, "the two took more than their share");
    kit.finish();
}
