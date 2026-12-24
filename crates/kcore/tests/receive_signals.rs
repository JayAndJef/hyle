//! Tests of `recv` and `reply_recv` with a Notification, against `docs/spec/messages.md`,
//! `syscalls.md`, `abi.md`, `objects.md` and `invariants.md`. They were written from these
//! pages alone, without looking at the code or its design.
//!
//! Every call goes through the registers of x86-64 and `kcore::calls::handle`, as a program
//! makes it. After every step, `check_all` runs. A test sees the kernel as programs do: by
//! the registers of the Threads, by who can run, and by what later calls return.
//!
//! `AMBIGUOUS` marks where the specification leaves something open and the test had to
//! choose.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a helper that fails must stop the test"
)]

#[path = "common/machine.rs"]
#[expect(dead_code, reason = "only the format of x86-64 is needed here")]
mod machine;
#[path = "common/mem.rs"]
mod mem;
#[path = "common/wires.rs"]
#[expect(dead_code, reason = "only the list of sources is needed here")]
mod wires;

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use abi::{Error, FAULT, SlotName, arrived, number, object, rights};
use kcore::addr::{PhysAddr, SizeBits};
use kcore::calls::handle;
use kcore::cap::Cap;
use kcore::invariants::check_all;
use kcore::machine::{REGISTERS, RegisterFormat};
use kcore::ops::{BootObject, Budget, Core, Progress};
use kcore::slot::SlotAddr;
use kcore::thread::Priority;

use machine::{BootSpace, X86, fill_boot_tables};
use mem::Ram;
use wires::{interrupt, sources};

// Where boot puts things.

const RAM: u64 = 0x4a_0000;
/// The first program's Thread.
const FIRST_START: u64 = RAM + 0x800;
const TABLE_START: u64 = RAM + 0x4000;
const CONNECTIONS: u64 = RAM + 0x1_0000;
/// An Untyped of 64 KiB, from which all objects of the tests are made.
const POOL_START: u64 = RAM + 0x2_0000;
const SPACE_START: BootSpace = BootSpace {
    slot: SPACE,
    tables: [RAM + 0x2000, RAM + 0x8000, RAM + 0xa000, RAM + 0xc000],
    pages: &[(0x1000, RAM + 0xe000, 2)],
};

// The slots of the table that all Threads share.

const TABLE: u64 = 1;
/// The first program. It prepares everything, signals, and never waits.
const FIRST: u64 = 2;
const SPACE: u64 = 3;
const INTERRUPTS: u64 = 4;
const POOL: u64 = 6;

/// Four Threads with the same priority as the first program. Each slot holds the only
/// capability for its Thread.
const SERVER: u64 = 10;
const CLIENT: u64 = 11;
const OTHER: u64 = 12;
const FOURTH: u64 = 13;
const THREADS: [u64; 4] = [SERVER, CLIENT, OTHER, FOURTH];

const ENDPOINT: u64 = 20;
const SECOND_ENDPOINT: u64 = 21;
const REPLIES: [u64; 3] = [22, 23, 24];
const REPLY: u64 = REPLIES[0];
const BELLS: [u64; 3] = [25, 26, 27];
/// The Notification that most tests use.
const BELL: u64 = BELLS[0];

/// A copy of the Endpoint with the badge 42, without the Read right.
const CALLING: u64 = 30;
const BADGE: u64 = 42;
/// A copy of `BELL` with only the Read right and the badge 8.
///
/// AMBIGUOUS: no page says what the badge of the capability that a receiver names means.
/// These tests expect that it means nothing, because the bits come from those who signal.
const LISTENING: u64 = 31;

/// Slots that are empty at first.
const EMPTY: u64 = 40;
const TARGET: u64 = 41;
const SCRATCH: u64 = 42;

/// Each object lies in an Untyped of its own, whose slot is this much further on. So
/// revoking that Untyped destroys one object and nothing else.
const UNTYPED_OF: u64 = 60;

/// The last slot of the table.
const LAST: u64 = 127;

/// Where the instruction after the `syscall` is.
const RETURN: u64 = 0x5000;

const FORMAT: RegisterFormat = X86.registers;

type Registers = [u64; REGISTERS];

/// Slot `index` of the table in the caller's slot `table`.
fn inside(table: u64, index: u64) -> u64 {
    let half = |number| u32::try_from(number).unwrap();
    SlotName::new(half(table), half(index)).raw()
}

/// Shortens a list of cases for Miri, which is several hundred times slower.
fn some<T>(cases: impl IntoIterator<Item = T>) -> impl Iterator<Item = T> {
    cases
        .into_iter()
        .take(if cfg!(miri) { 2 } else { usize::MAX })
}

/// A call as a program makes it.
#[derive(Clone, Copy, Debug, Default)]
struct Ask {
    number: u64,
    /// `rdi`: an Endpoint, a Notification, or the Reply for `reply`.
    first: u64,
    label: u64,
    words: [u64; 4],
    /// `r12`
    capability: u64,
    /// `r13`
    target: u64,
    /// `r14`
    reply: u64,
    /// `r15`
    notification: u64,
}

impl Ask {
    /// Returns all registers. Those that the call ignores hold rubbish that is different in
    /// each, so a test sees when one changes. For `recv`, these include the label, the words
    /// and `r12`.
    fn registers(&self) -> Registers {
        let mut registers = [0; REGISTERS];
        for (value, index) in registers.iter_mut().zip(1..) {
            *value = 0xbad0_0000_0000_0000 | index << 32 | self.number << 8;
        }
        let sends = [
            number::SEND,
            number::CALL,
            number::REPLY,
            number::REPLY_RECV,
        ];
        let receives = [number::RECV, number::REPLY_RECV];
        if sends.contains(&self.number) {
            registers[FORMAT.label] = self.label;
            for (place, word) in FORMAT.words.into_iter().zip(self.words) {
                registers[place] = word;
            }
            registers[FORMAT.capability] = self.capability;
        }
        if receives.contains(&self.number) || self.number == number::CALL {
            registers[FORMAT.target] = self.target;
        }
        if receives.contains(&self.number) {
            registers[FORMAT.reply] = self.reply;
            // abi.md gives `r15` two meanings: this one before the call, and what has
            // arrived afterwards. `RegisterFormat` has one position for it so far.
            registers[FORMAT.arrived] = self.notification;
        }
        registers[FORMAT.arguments[0]] = self.first;
        registers[FORMAT.number] = self.number;
        registers[FORMAT.instruction] = RETURN;
        registers
    }
}

/// `send(CALLING, …)` with a label and words that start at `word`.
fn send(word: u64) -> Ask {
    Ask {
        number: number::SEND,
        first: CALLING,
        label: word + 100,
        words: [word, word + 1, word + 2, word + 3],
        ..Ask::default()
    }
}

/// `call(CALLING, …)`, as [`send`].
fn call(word: u64) -> Ask {
    Ask {
        number: number::CALL,
        ..send(word)
    }
}

/// `recv(ENDPOINT, REPLY, 0, notification)`
fn recv(notification: u64) -> Ask {
    Ask {
        number: number::RECV,
        first: ENDPOINT,
        reply: REPLY,
        notification,
        ..Ask::default()
    }
}

/// `reply_recv(ENDPOINT, REPLY, …, 0, 0, notification)`. The words of the answer start at
/// 500, so none of them is 0.
fn reply_recv(notification: u64) -> Ask {
    Ask {
        number: number::REPLY_RECV,
        label: 600,
        words: [500, 501, 502, 503],
        ..recv(notification)
    }
}

/// The two calls that receive, both with the same Endpoint, Reply and Notification.
fn receives(notification: u64) -> [Ask; 2] {
    [recv(notification), reply_recv(notification)]
}

fn wait(first: u64) -> Ask {
    Ask {
        number: number::WAIT,
        first,
        ..Ask::default()
    }
}

fn signal(first: u64) -> Ask {
    Ask {
        number: number::SIGNAL,
        first,
        ..Ask::default()
    }
}

fn reply(first: u64) -> Ask {
    Ask {
        number: number::REPLY,
        first,
        label: 700,
        words: [701, 702, 703, 704],
        ..Ask::default()
    }
}

/// What a program finds after a call.
#[derive(Clone, Copy, Debug)]
enum Got {
    /// `recv` or `reply_recv` has returned a signal with these bits.
    Signal(u64),
    /// A message has arrived, or an answer, whose badge is 0.
    Message {
        badge: u64,
        label: u64,
        words: [u64; 4],
        with_capability: bool,
    },
    /// `wait` has returned these bits.
    Bits(u64),
    /// The call has succeeded and returns nothing.
    Done,
    Failed(Error),
}

impl Got {
    /// What arrives if the sender has made this call, through a capability with this badge.
    fn from(ask: &Ask, badge: u64) -> Self {
        Self::Message {
            badge,
            label: ask.label,
            words: ask.words,
            with_capability: false,
        }
    }

    /// Returns all registers after the call, if they were `before` when it was made. This is
    /// the table in abi.md, "Messages", and the text below it.
    fn after(self, before: Registers) -> Registers {
        let mut registers = before;
        registers[FORMAT.number] = 0;
        let mut arrive = |badge, label, words: [u64; 4], what| {
            registers[FORMAT.badge] = badge;
            registers[FORMAT.label] = label;
            for (place, word) in FORMAT.words.into_iter().zip(words) {
                registers[place] = word;
            }
            registers[FORMAT.capability] = 0;
            registers[FORMAT.arrived] = what;
        };
        match self {
            Self::Signal(bits) => arrive(bits, 0, [0; 4], arrived::SIGNAL),
            Self::Message {
                badge,
                label,
                words,
                with_capability,
            } => {
                let what = if with_capability {
                    arrived::CAPABILITY
                } else {
                    0
                };
                arrive(badge, label, words, what);
            }
            Self::Bits(bits) => registers[FORMAT.badge] = bits,
            Self::Done => {}
            Self::Failed(error) => registers[FORMAT.number] = error.number(),
        }
        registers
    }
}

/// A kernel with the objects above.
struct Os {
    core: Core,
    /// Slot 1 of the table.
    table: SlotAddr,
    /// Where in a Thread its registers are saved. Learned at boot.
    saved_at: u64,
    /// The address of each object, by its slot. It stays when the slot becomes empty.
    objects: BTreeMap<u64, u64>,
    /// Declared after `core`, and so dropped after it.
    ram: Ram,
}

impl Os {
    fn boot() -> Self {
        let (ram, window) = Ram::new(48, RAM);
        fill_boot_tables(&ram, &X86.tables, &SPACE_START);
        let mut core = Core::new(window, PhysAddr::new(RAM), X86);
        let bits = |bits| SizeBits::new(bits).unwrap();
        let table = core.boot_table(PhysAddr::new(TABLE_START), bits(13));
        let slot = |core: &Core, index| core.slot(table, index).unwrap();
        let thread = slot(&core, FIRST);
        core.boot_object(thread, BootObject::Thread, PhysAddr::new(FIRST_START));
        let space = slot(&core, SPACE);
        let top = PhysAddr::new(SPACE_START.tables[0]);
        core.boot_object(space, BootObject::AddressSpace, top);
        let pool = slot(&core, POOL);
        core.boot_untyped(pool, PhysAddr::new(POOL_START), bits(16), false);
        core.boot_interrupts(PhysAddr::new(CONNECTIONS), sources());
        let (interrupts, ports) = (slot(&core, INTERRUPTS), slot(&core, 5));
        core.boot_ranges(interrupts, ports);
        core.attach(thread, 1, table).unwrap();
        core.attach(thread, 2, space).unwrap();
        core.boot_start(thread, Priority::HIGHEST).unwrap();
        assert_eq!(core.schedule(), Some(PhysAddr::new(FIRST_START)));
        let _ = core.take_flush();
        // Where the registers are is no business of a test, so it looks for them.
        let pattern = Ask::default().registers();
        core.save_registers(&pattern);
        let is_there = |start: &u64| {
            let words = pattern.iter().zip((*start..).step_by(8));
            words.into_iter().all(|(word, at)| ram.read(at) == *word)
        };
        let end = FIRST_START + 2048 - 8 * u64::try_from(REGISTERS).unwrap();
        let found = (FIRST_START..=end).step_by(8).find(is_there);
        let mut os = Self {
            core,
            table,
            saved_at: found.unwrap() - FIRST_START,
            objects: BTreeMap::from([(FIRST, FIRST_START)]),
            ram,
        };
        os.check();
        os.furnish();
        os
    }

    /// Makes the objects and starts the Threads.
    fn furnish(&mut self) {
        for slot in THREADS {
            self.make(slot, object::THREAD, 11);
            self.does(number::ATTACH, &[slot, 1, TABLE]);
            self.does(number::ATTACH, &[slot, 2, SPACE]);
            self.does(number::SET_PRIORITY, &[slot, 63]);
            self.does(number::START, &[slot]);
        }
        for slot in [ENDPOINT, SECOND_ENDPOINT] {
            self.make(slot, object::ENDPOINT, 6);
        }
        for slot in REPLIES {
            self.make(slot, object::REPLY, 6);
        }
        for slot in BELLS {
            self.make(slot, object::NOTIFICATION, 6);
        }
        let sending = rights::WRITE | rights::EXTRA;
        self.does(number::COPY, &[ENDPOINT, CALLING, sending, BADGE]);
        self.does(number::COPY, &[BELL, LISTENING, rights::READ, 8]);
    }

    /// Makes an object in an Untyped of its own.
    fn make(&mut self, slot: u64, kind: u64, bits: u64) {
        let untyped = slot + UNTYPED_OF;
        self.does(number::RETYPE, &[POOL, object::UNTYPED, bits, 1, untyped]);
        self.does(number::RETYPE, &[untyped, kind, 0, 1, slot]);
        let object = object_of(self.cap(slot)).unwrap();
        self.objects.insert(slot, object);
    }

    /// Checks the invariants, except under Miri, which is too slow for it.
    fn check(&self) {
        if !cfg!(miri) {
            assert_eq!(check_all(&self.core), Ok(()));
        }
    }

    fn cap(&self, slot: u64) -> Cap {
        self.core.cap(self.core.slot(self.table, slot).unwrap())
    }

    /// Returns what all slots hold.
    fn caps(&self) -> Vec<Cap> {
        (1..=LAST).map(|slot| self.cap(slot)).collect()
    }

    /// Returns the registers of a Thread, which need not be current.
    fn registers(&self, thread: u64) -> Registers {
        let start = self.objects[&thread] + self.saved_at;
        let mut registers = [0; REGISTERS];
        for (value, at) in registers.iter_mut().zip((start..).step_by(8)) {
            *value = self.ram.read(at);
        }
        registers
    }

    /// Checks all registers of a Thread, and names the first one that differs.
    #[track_caller]
    fn has(&self, thread: u64, expected: Registers) {
        for (index, (actual, value)) in self.registers(thread).iter().zip(expected).enumerate() {
            assert_eq!(
                *actual, value,
                "register {index} of the Thread in slot {thread}: {actual:#x}, not {value:#x}"
            );
        }
    }

    // Who runs.

    /// Lets the kernel choose who runs. Returns the slot of that Thread.
    fn schedule(&mut self) -> Option<u64> {
        let next = self.core.schedule()?.raw();
        self.check();
        let mut objects = self.objects.iter();
        let (slot, _) = objects.find(|(_, object)| **object == next).unwrap();
        Some(*slot)
    }

    /// Ends the turn of the current Thread, as the timer does. No register changes.
    fn end_turn(&mut self) {
        self.core.charge(X86.turn);
        self.check();
    }

    /// Returns all Threads that can run, in the order in which they take turns. Works only
    /// while they have the same priority. The first one is current afterwards.
    fn runnable(&mut self) -> Vec<u64> {
        let mut seen = Vec::new();
        while let Some(next) = self.schedule() {
            if seen.contains(&next) {
                assert_eq!(seen[0], next, "the turns do not go round");
                break;
            }
            seen.push(next);
            self.end_turn();
        }
        seen
    }

    /// Lets the others take their turns until this Thread is current.
    #[track_caller]
    fn run(&mut self, thread: u64) {
        for _ in 0..8 {
            if self.schedule() == Some(thread) {
                return;
            }
            self.end_turn();
        }
        panic!("the Thread in slot {thread} cannot run");
    }

    #[track_caller]
    fn sleeps(&mut self, thread: u64) {
        let runnable = self.runnable();
        assert!(!runnable.contains(&thread), "{thread} does not wait");
    }

    /// Checks that a wait has ended, and all registers.
    #[track_caller]
    fn woke(&mut self, thread: u64, before: Registers, got: Got) {
        let runnable = self.runnable();
        assert!(runnable.contains(&thread), "{thread} still waits");
        self.has(thread, got.after(before));
    }

    // Calls.

    /// Handles the call in these registers as the current Thread, in one run.
    fn enter(&mut self, registers: &Registers) {
        self.core.save_registers(registers);
        let mut budget = Budget::new(NonZeroU32::new(1000).unwrap());
        // What is left to do for a device does not matter here.
        let _ = handle(&mut self.core, &mut budget);
        let _ = self.core.take_flush();
        self.check();
    }

    /// Lets a Thread make a call. Returns its registers from before.
    #[track_caller]
    fn ask(&mut self, thread: u64, ask: &Ask) -> Registers {
        self.run(thread);
        let registers = ask.registers();
        self.enter(&registers);
        registers
    }

    /// Lets a Thread make a call that returns at once, and checks all its registers.
    #[track_caller]
    fn returns(&mut self, thread: u64, ask: &Ask, got: Got) {
        let before = self.ask(thread, ask);
        let current = self.core.current().map(PhysAddr::raw);
        assert_eq!(current, Some(self.objects[&thread]), "{ask:?} waits");
        self.has(thread, got.after(before));
    }

    /// Lets a Thread make a call that has to wait. Returns its registers from before.
    #[track_caller]
    fn waits(&mut self, thread: u64, ask: &Ask) -> Registers {
        let before = self.ask(thread, ask);
        assert_eq!(self.core.current(), None, "{ask:?} does not wait");
        self.sleeps(thread);
        before
    }

    /// Lets the first program make a call with these arguments, until it succeeds.
    #[track_caller]
    fn does(&mut self, number: u64, arguments: &[u64]) {
        let mut registers = Ask {
            number,
            ..Ask::default()
        }
        .registers();
        for (place, argument) in FORMAT.arguments.iter().zip(arguments) {
            registers[*place] = *argument;
        }
        self.run(FIRST);
        for _ in 0..1000 {
            self.enter(&registers);
            let after = self.registers(FIRST);
            if after[FORMAT.instruction] == RETURN {
                assert_eq!(after[FORMAT.number], 0, "call {number} {arguments:x?}");
                return;
            }
        }
        panic!("call {number} never ends");
    }

    /// The first program signals `bell` with this badge, where 0 stands for none.
    #[track_caller]
    fn ring(&mut self, bell: u64, badge: u64) {
        if badge == 0 {
            return self.does(number::SIGNAL, &[bell]);
        }
        self.does(number::COPY, &[bell, SCRATCH, rights::WRITE, badge]);
        self.does(number::SIGNAL, &[SCRATCH]);
        self.does(number::DELETE, &[SCRATCH]);
    }

    /// The client asks with `call`, and the server receives it. So `REPLY` is connected to
    /// the client. Returns the client's registers from before.
    #[track_caller]
    fn connect(&mut self) -> Registers {
        let before = self.waits(CLIENT, &call(200));
        self.returns(SERVER, &recv(0), Got::from(&call(200), BADGE));
        before
    }

    /// Checks which bits are set in a Notification that nobody waits for, and clears them.
    #[track_caller]
    fn has_bits(&mut self, bell: u64, bits: u64) {
        // A bit of its own, because a `wait` without any would not return.
        const MARK: u64 = 1 << 40;
        self.ring(bell, MARK);
        self.returns(FIRST, &wait(bell), Got::Bits(bits | MARK));
    }

    // Ends of objects.

    /// Ends the life of the object that was made in this slot. After `Way::Delete`, an
    /// Endpoint where Threads wait is dying.
    fn destroy(&mut self, slot: u64, way: Way) {
        match way {
            Way::Revoke => self.does(number::REVOKE, &[slot + UNTYPED_OF]),
            Way::Delete => {
                let object = self.objects[&slot];
                for slot in 1..=LAST {
                    if object_of(self.cap(slot)) == Some(object) {
                        self.does(number::DELETE, &[slot]);
                    }
                }
            }
        }
        assert_eq!(self.cap(slot), Cap::Empty);
    }

    /// Empties all dying objects, one step at a time.
    fn sweep(&mut self) {
        for _ in 0..1000 {
            let mut budget = Budget::new(NonZeroU32::MIN);
            let progress = self.core.sweep(&mut budget);
            let _ = self.core.take_flush();
            self.check();
            if progress == Progress::Done {
                assert_eq!(self.core.oldest_dying(), None);
                return;
            }
        }
        panic!("the dying objects are never empty");
    }
}

/// How an object loses its last capability.
#[derive(Clone, Copy, Debug)]
enum Way {
    /// By `delete`, for every capability.
    Delete,
    /// By `revoke` of the Untyped that it was made from.
    Revoke,
}

const WAYS: [Way; 2] = [Way::Delete, Way::Revoke];

/// Returns the address of the object that a capability names, unless it is an Untyped.
fn object_of(cap: Cap) -> Option<u64> {
    match cap {
        Cap::Thread { object, .. }
        | Cap::Reply { object }
        | Cap::Endpoint { object, .. }
        | Cap::Notification { object, .. } => Some(object.raw()),
        _ => None,
    }
}

/// Who has a message ready.
#[derive(Clone, Copy, Debug)]
enum Sender {
    Send,
    Call,
    /// The kernel, for a Thread that has caused a fault.
    Fault,
}

const SENDERS: [Sender; 3] = [Sender::Send, Sender::Call, Sender::Fault];

impl Sender {
    /// Lets the client send. Returns what arrives.
    fn act(self, os: &mut Os) -> Got {
        match self {
            Self::Send => {
                os.ask(CLIENT, &send(300));
                Got::from(&send(300), BADGE)
            }
            Self::Call => {
                os.ask(CLIENT, &call(300));
                Got::from(&call(300), BADGE)
            }
            Self::Fault => {
                os.does(number::ATTACH, &[CLIENT, 3, CALLING]);
                os.run(CLIENT);
                let words = [14, 0x7000, 4, 0x1234];
                assert!(os.core.fault(words), "nobody is told");
                os.check();
                Got::Message {
                    badge: BADGE,
                    label: FAULT,
                    words,
                    with_capability: false,
                }
            }
        }
    }
}

// Without a Notification, nothing is new.

/// `r15` is 0 for none: a signal then neither ends the wait nor gets lost.
#[test]
fn without_a_notification_only_a_message_ends_the_wait() {
    for sender in some(SENDERS) {
        for ask in receives(0) {
            let mut os = Os::boot();
            os.ring(BELL, 4);
            let before = os.waits(SERVER, &ask);
            os.ring(BELL, 2);
            os.sleeps(SERVER);
            let message = sender.act(&mut os);
            os.woke(SERVER, before, message);
            os.has_bits(BELL, 6);
        }
    }
}

/// "The slot of a Notification for `recv` and `reply_recv`": the other calls ignore `r15`,
/// also when it happens to name one.
#[test]
fn the_other_calls_ignore_the_register() {
    for name in some([BELL, LISTENING, LAST + 1, u64::MAX]) {
        let named = |ask: Ask| {
            let mut registers = ask.registers();
            registers[FORMAT.arrived] = name;
            registers
        };
        let mut os = Os::boot();
        let enter = |os: &mut Os, thread, ask| {
            os.run(thread);
            os.enter(&named(ask));
        };
        enter(&mut os, CLIENT, call(200));
        os.ring(BELL, 4);
        os.sleeps(CLIENT);
        os.returns(SERVER, &recv(0), Got::from(&call(200), BADGE));
        os.ring(BELL, 2);
        os.sleeps(CLIENT);
        enter(&mut os, SERVER, reply(REPLY));
        os.has(SERVER, Got::Done.after(named(reply(REPLY))));
        os.woke(CLIENT, named(call(200)), Got::from(&reply(REPLY), 0));

        enter(&mut os, CLIENT, send(300));
        os.sleeps(CLIENT);
        os.returns(SERVER, &recv(0), Got::from(&send(300), BADGE));
        os.woke(CLIENT, named(send(300)), Got::Done);

        enter(&mut os, OTHER, signal(BELL));
        os.has(OTHER, Got::Done.after(named(signal(BELL))));
        enter(&mut os, OTHER, wait(BELL));
        os.has(OTHER, Got::Bits(7).after(named(wait(BELL))));
    }
}

// Bits that are set before the call.

/// "If bits are set already, the call takes them all, clears them and returns at once, also
/// if a message is waiting. [...] The message waits for the next `recv`."
#[test]
fn bits_that_are_set_come_before_a_message() {
    let signals: [(&[u64], u64); 6] = [
        // "A capability without a badge sets bit 0."
        (&[0], 1),
        (&[0b100], 0b100),
        (&[0b1010], 0b1010),
        (&[0, 0b100, 0b1010, 0b100], 0b1111),
        (&[1 << 63], 1 << 63),
        (&[u64::MAX], u64::MAX),
    ];
    let senders = [None].into_iter().chain(SENDERS.map(Some));
    for (sender, (badges, bits)) in
        some(senders.flat_map(|sender| signals.map(|signal| (sender, signal))))
    {
        for ask in receives(LISTENING) {
            let mut os = Os::boot();
            let message = sender.map(|sender| sender.act(&mut os));
            for badge in badges {
                os.ring(BELL, *badge);
            }
            os.returns(SERVER, &ask, Got::Signal(bits));
            if let Some(message) = message {
                os.sleeps(CLIENT);
                // The bits are gone, so now the message comes.
                os.returns(SERVER, &recv(LISTENING), message);
                // That call did not wait, so it does not use the Notification.
                os.waits(OTHER, &wait(BELL));
            } else {
                os.waits(SERVER, &ask);
            }
        }
    }
}

// A signal while the Thread waits.

/// "The next `signal` or interrupt there wakes the Thread, which leaves the queue. It gets
/// the bits, and the Notification stays clear."
#[test]
fn a_signal_ends_the_wait() {
    for (badge, bits) in some([(0, 1), (4, 4), (0b1010, 0b1010), (u64::MAX, u64::MAX)]) {
        for ask in receives(LISTENING) {
            let mut os = Os::boot();
            let before = os.waits(SERVER, &ask);
            os.ring(BELL, badge);
            os.woke(SERVER, before, Got::Signal(bits));
            // It has left the queue, so nobody takes this message.
            os.waits(CLIENT, &send(300));
            os.has(SERVER, Got::Signal(bits).after(before));
            // Two later signals are added up, and the first one is not in them.
            os.ring(BELL, 0b1_0000);
            os.ring(BELL, 0b10_0000);
            os.returns(SERVER, &ask, Got::Signal(0b11_0000));
            os.returns(SERVER, &ask, Got::from(&send(300), BADGE));
            os.waits(SERVER, &ask);
        }
    }
}

/// `signal` itself "never waits", and changes only its result.
#[test]
fn a_signal_that_ends_a_wait_returns_at_once() {
    let mut os = Os::boot();
    os.waits(SERVER, &recv(LISTENING));
    os.returns(OTHER, &signal(BELL), Got::Done);
}

/// "When a message comes, the Notification is free again. Later signals set its bits, and
/// the next `recv` finds them."
#[test]
fn a_message_ends_the_wait_and_later_signals_are_kept() {
    for sender in some(SENDERS) {
        for ask in receives(LISTENING) {
            let mut os = Os::boot();
            let before = os.waits(SERVER, &ask);
            let message = sender.act(&mut os);
            os.woke(SERVER, before, message);
            os.ring(BELL, 0b100);
            os.ring(BELL, 0b1000);
            // The signals do not change what the Thread has got.
            os.has(SERVER, message.after(before));
            // The Reply can be connected to the client now.
            let next = Ask {
                reply: REPLIES[1],
                ..recv(LISTENING)
            };
            os.returns(SERVER, &next, Got::Signal(0b1100));
            os.waits(SERVER, &next);
        }
    }
}

/// "Bit 0 is 1 if a capability has arrived. Bit 1 is 1 if this is a signal." A signal brings
/// no capability, so it leaves `target` empty. `r13` stays.
#[test]
fn the_register_tells_a_signal_from_a_capability() {
    for ask in receives(LISTENING) {
        let ask = Ask {
            target: TARGET,
            ..ask
        };
        let gives = Ask {
            capability: SPACE,
            ..send(300)
        };
        let Got::Message {
            badge,
            label,
            words,
            ..
        } = Got::from(&gives, BADGE)
        else {
            panic!("a message is a message");
        };
        let message = Got::Message {
            badge,
            label,
            words,
            with_capability: true,
        };
        // The message comes while the Thread waits.
        let mut os = Os::boot();
        let before = os.waits(SERVER, &ask);
        os.returns(CLIENT, &gives, Got::Done);
        os.woke(SERVER, before, message);
        assert!(matches!(os.cap(TARGET), Cap::AddressSpace { .. }));
        // The message waits, and a signal comes first.
        let mut os = Os::boot();
        os.waits(CLIENT, &gives);
        os.ring(BELL, 4);
        os.returns(SERVER, &ask, Got::Signal(4));
        assert_eq!(os.cap(TARGET), Cap::Empty);
        os.returns(SERVER, &ask, message);
        assert!(matches!(os.cap(TARGET), Cap::AddressSpace { .. }));
        // The signal comes while the Thread waits.
        let mut os = Os::boot();
        let before = os.waits(SERVER, &ask);
        os.ring(BELL, 4);
        os.woke(SERVER, before, Got::Signal(4));
        assert_eq!(os.cap(TARGET), Cap::Empty);
    }
}

/// "The kernel overwrites `r15`. [...] If it forgets that, the call finds the number 0, 1 or
/// 2 there: it waits for messages alone, or takes the capability in slot 1 or 2 for a
/// Notification." Slot 1 holds a CapTable here, and slot 2 a Thread.
#[test]
fn a_server_must_name_the_notification_again() {
    let again = |os: &mut Os| {
        let mut registers = os.registers(SERVER);
        registers[FORMAT.number] = number::RECV;
        registers[FORMAT.arguments[0]] = ENDPOINT;
        os.run(SERVER);
        os.enter(&registers);
        registers
    };
    let mut os = Os::boot();
    os.ring(BELL, 4);
    os.returns(SERVER, &recv(LISTENING), Got::Signal(4));
    let before = again(&mut os);
    os.has(SERVER, Got::Failed(Error::WrongKind).after(before));

    let mut os = Os::boot();
    os.waits(CLIENT, &send(300));
    os.returns(SERVER, &recv(LISTENING), Got::from(&send(300), BADGE));
    let before = again(&mut os);
    os.ring(BELL, 4);
    os.sleeps(SERVER);
    os.returns(CLIENT, &send(300), Got::Done);
    os.woke(SERVER, before, Got::from(&send(300), BADGE));

    let mut os = Os::boot();
    let gives = Ask {
        capability: SPACE,
        ..send(300)
    };
    os.waits(CLIENT, &gives);
    let ask = Ask {
        target: TARGET,
        ..recv(LISTENING)
    };
    os.ask(SERVER, &ask);
    let before = again(&mut os);
    os.has(SERVER, Got::Failed(Error::WrongKind).after(before));
}

/// A name can lead through another table, as in every call. It does not matter if the
/// capability leaves that slot later.
#[test]
fn the_notification_can_be_in_another_table() {
    for ask in receives(inside(SCRATCH, 5)) {
        let mut os = Os::boot();
        os.does(number::RETYPE, &[POOL, object::CAP_TABLE, 9, 1, SCRATCH]);
        os.does(number::MOVE, &[LISTENING, inside(SCRATCH, 5)]);
        let before = os.waits(SERVER, &ask);
        os.does(number::MOVE, &[inside(SCRATCH, 5), LISTENING]);
        os.does(number::SIGNAL, &[BELL]);
        os.woke(SERVER, before, Got::Signal(1));
    }
}

/// "The next `signal` or interrupt there wakes the Thread". A line that reports changes, one
/// that stays active, and a message of a device.
#[test]
fn an_interrupt_is_a_signal() {
    for (number, is_masked) in some([(1, false), (5, true), (130, false)]) {
        for ask in receives(LISTENING) {
            for comes_before in [false, true] {
                let mut os = Os::boot();
                os.does(number::COPY, &[BELL, SCRATCH, rights::WRITE, 0b1010]);
                os.does(number::BIND, &[INTERRUPTS, number, SCRATCH]);
                let comes = |os: &mut Os| {
                    assert_eq!(os.core.interrupt(interrupt(number)), is_masked);
                    os.check();
                };
                if comes_before {
                    // "So clients that send all the time cannot hide an interrupt."
                    os.waits(CLIENT, &send(300));
                    comes(&mut os);
                    os.returns(SERVER, &ask, Got::Signal(0b1010));
                    os.returns(SERVER, &ask, Got::from(&send(300), BADGE));
                } else {
                    let before = os.waits(SERVER, &ask);
                    comes(&mut os);
                    os.woke(SERVER, before, Got::Signal(0b1010));
                }
                os.waits(SERVER, &ask);
            }
        }
    }
}

/// devices.md: the kernel's table holds a copy of the capability, and "the copy keeps the
/// Notification alive". So an interrupt still ends the wait when no program can signal.
#[test]
fn a_connected_interrupt_keeps_the_notification_alive() {
    let mut os = Os::boot();
    os.does(number::BIND, &[INTERRUPTS, 1, BELL]);
    let before = os.waits(SERVER, &recv(LISTENING));
    os.destroy(BELL, Way::Delete);
    let _ = os.core.interrupt(interrupt(1));
    os.check();
    os.woke(SERVER, before, Got::Signal(1));
}

// The Reply.

/// "A signal does not touch the Reply. It is as free afterwards as before." So another
/// Thread can use it at once.
#[test]
fn the_reply_is_free_after_a_signal() {
    for ask in receives(LISTENING) {
        for comes_before in [false, true] {
            let mut os = Os::boot();
            if comes_before {
                os.ring(BELL, 4);
                os.returns(SERVER, &ask, Got::Signal(4));
            } else {
                let before = os.waits(SERVER, &ask);
                // Until then it is in use.
                let same_reply = Ask {
                    first: SECOND_ENDPOINT,
                    ..recv(0)
                };
                os.returns(OTHER, &same_reply, Got::Failed(Error::ReplyInUse));
                os.ring(BELL, 4);
                os.woke(SERVER, before, Got::Signal(4));
            }
            os.returns(SERVER, &reply(REPLY), Got::Failed(Error::NoCaller));
            let before = os.waits(OTHER, &recv(0));
            let asks = os.waits(CLIENT, &call(300));
            os.woke(OTHER, before, Got::from(&call(300), BADGE));
            os.returns(OTHER, &reply(REPLY), Got::Done);
            os.woke(CLIENT, asks, Got::from(&reply(REPLY), 0));
        }
    }
}

/// "A server can receive without a Reply. A caller then gets `NoReply` at once", also if the
/// server has named a Notification.
#[test]
fn a_reply_is_not_needed() {
    let ask = Ask {
        reply: 0,
        ..recv(LISTENING)
    };
    let mut os = Os::boot();
    let before = os.waits(SERVER, &ask);
    os.ring(BELL, 4);
    os.woke(SERVER, before, Got::Signal(4));
    let before = os.waits(SERVER, &ask);
    os.returns(CLIENT, &call(300), Got::Failed(Error::NoReply));
    os.woke(SERVER, before, Got::from(&call(300), BADGE));
    os.has_bits(BELL, 0);
}

// `reply_recv`.

/// "If bits of the Notification are set already, the answer is sent first, and then the call
/// returns the signal." An answer can carry a capability, and `r12` becomes 0.
#[test]
fn the_answer_is_sent_before_the_signal_is_returned() {
    for capability in [0, SPACE] {
        for comes_before in [false, true] {
            for has_next in [false, true] {
                let mut os = Os::boot();
                let asks = Ask {
                    target: TARGET,
                    ..call(200)
                };
                let client = os.waits(CLIENT, &asks);
                os.returns(SERVER, &recv(LISTENING), Got::from(&asks, BADGE));
                if has_next {
                    os.waits(OTHER, &send(300));
                }
                let answers = Ask {
                    capability,
                    ..reply_recv(LISTENING)
                };
                if comes_before {
                    os.ring(BELL, 4);
                    os.returns(SERVER, &answers, Got::Signal(4));
                } else if has_next {
                    os.returns(SERVER, &answers, Got::from(&send(300), BADGE));
                } else {
                    let before = os.waits(SERVER, &answers);
                    os.ring(BELL, 4);
                    os.woke(SERVER, before, Got::Signal(4));
                }
                let answer = Got::Message {
                    badge: 0,
                    label: answers.label,
                    words: answers.words,
                    with_capability: capability != 0,
                };
                os.woke(CLIENT, client, answer);
                assert_eq!(os.cap(TARGET) == Cap::Empty, capability == 0);
                // "It is as free afterwards as before", and the answer has freed it.
                os.returns(SERVER, &reply(REPLY), Got::Failed(Error::NoCaller));
                // Whatever came, the server uses the Notification no more.
                os.waits(FOURTH, &wait(BELL));
            }
        }
    }
}

/// "A missing caller is not an error here, because a caller can disappear at any time".
#[test]
fn a_missing_caller_does_not_keep_the_signal_away() {
    for way in WAYS {
        let mut os = Os::boot();
        os.connect();
        os.destroy(CLIENT, way);
        os.ring(BELL, 4);
        os.returns(SERVER, &reply_recv(LISTENING), Got::Signal(4));
        os.waits(SERVER, &reply_recv(LISTENING));
    }
}

// Errors.

/// Something that a program can put into a register for a slot.
#[derive(Clone, Copy, Debug)]
struct Choice {
    name: u64,
    /// The error of finding the slot.
    lost: Option<Error>,
    /// The error of the checks of what it holds.
    refused: Option<Error>,
    /// `ReplyInUse` in `reply_recv`, which has a place of its own.
    late: Option<Error>,
}

const fn fine(name: u64) -> Choice {
    Choice {
        name,
        lost: None,
        refused: None,
        late: None,
    }
}

const fn refused(name: u64, error: Error) -> Choice {
    Choice {
        refused: Some(error),
        ..fine(name)
    }
}

/// The three ways in which finding a slot can fail.
fn lost() -> [Choice; 3] {
    [
        (LAST + 1, Error::InvalidSlot),
        (inside(EMPTY, 0), Error::EmptySlot),
        (inside(FIRST, 1), Error::WrongKind),
    ]
    .map(|(name, error)| Choice {
        lost: Some(error),
        ..fine(name)
    })
}

/// Copies of Notifications that lack the Read right. The second one is in use.
const ONLY_SIGNALS: [u64; 2] = [43, 44];

/// A kernel in which every check of a call can fail:
///
/// - The client waits for an answer, and `REPLIES[0]` is connected to it.
/// - `OTHER` waits to receive with `REPLIES[1]`, and uses `BELLS[1]`.
/// - `FOURTH` waits at `BELLS[2]`.
/// - The bits 4 are set in `BELL`.
///
/// Returns the registers of the client from before its call.
fn crowded() -> (Os, Registers) {
    let mut os = Os::boot();
    let client = os.connect();
    let uses = Ask {
        first: SECOND_ENDPOINT,
        reply: REPLIES[1],
        ..recv(BELLS[1])
    };
    os.waits(OTHER, &uses);
    os.waits(FOURTH, &wait(BELLS[2]));
    os.ring(BELL, 4);
    for (source, target) in [BELL, BELLS[1]].into_iter().zip(ONLY_SIGNALS) {
        os.does(number::COPY, &[source, target, rights::WRITE, 0]);
    }
    (os, client)
}

fn endpoints() -> Vec<Choice> {
    let mut choices = lost().to_vec();
    choices.extend([
        // An Endpoint is always needed, so 0 is no slot.
        Choice {
            lost: Some(Error::InvalidSlot),
            ..fine(0)
        },
        refused(EMPTY, Error::EmptySlot),
        refused(BELL, Error::WrongKind),
        refused(CALLING, Error::MissingRight),
        fine(ENDPOINT),
    ]);
    choices
}

fn notifications() -> Vec<Choice> {
    let mut choices = lost().to_vec();
    choices.extend([
        fine(0),
        refused(EMPTY, Error::EmptySlot),
        refused(ENDPOINT, Error::WrongKind),
        refused(ONLY_SIGNALS[0], Error::MissingRight),
        // The right comes before the question of who waits.
        refused(ONLY_SIGNALS[1], Error::MissingRight),
        refused(BELLS[1], Error::NotificationInUse),
        refused(BELLS[2], Error::NotificationInUse),
        fine(LISTENING),
    ]);
    choices
}

/// Makes a call that must fail, and checks that nothing else changes: "If the call fails,
/// only `rax` changes", and "a call that returns an error has changed nothing".
#[track_caller]
fn fails(os: &mut Os, ask: &Ask, error: Error) {
    let others = |os: &Os| THREADS.map(|thread| os.registers(thread));
    let before = (os.caps(), others(os));
    os.returns(FIRST, ask, Got::Failed(error));
    assert!(before == (os.caps(), others(os)), "{ask:?} has an effect");
}

/// Checks that all Threads of [`crowded`] still wait, and that the bits are still there.
/// Then answers the client, and uses the objects that were free all the time.
fn is_still_crowded(mut os: Os, client: Registers) {
    for thread in [CLIENT, OTHER, FOURTH] {
        os.sleeps(thread);
    }
    os.returns(FIRST, &wait(BELL), Got::Bits(4));
    os.returns(FIRST, &reply(REPLY), Got::Done);
    os.woke(CLIENT, client, Got::from(&reply(REPLY), 0));
    let free = Ask {
        reply: REPLIES[2],
        ..recv(LISTENING)
    };
    os.waits(FIRST, &free);
}

/// "All slots are looked up first, in the order `endpoint`, `reply`, `capability`,
/// `notification`. Only then come the checks of what they hold." This tries every
/// combination of what can be wrong with the arguments of `recv`.
#[test]
fn recv_reports_errors_in_order() {
    let (mut os, client) = crowded();
    let mut replies = lost().to_vec();
    replies.extend([
        fine(0),
        refused(EMPTY, Error::EmptySlot),
        refused(ENDPOINT, Error::WrongKind),
        refused(REPLIES[0], Error::ReplyInUse),
        refused(REPLIES[1], Error::ReplyInUse),
        fine(REPLIES[2]),
    ]);
    for endpoint in some(endpoints()) {
        for reply in &replies {
            for notification in notifications() {
                let error = (endpoint.lost)
                    .or(reply.lost)
                    .or(notification.lost)
                    .or(endpoint.refused)
                    .or(reply.refused)
                    .or(notification.refused);
                let ask = Ask {
                    first: endpoint.name,
                    reply: reply.name,
                    notification: notification.name,
                    // A wrong one is no error.
                    target: LAST + 1,
                    ..recv(0)
                };
                if let Some(error) = error {
                    fails(&mut os, &ask, error);
                }
            }
        }
    }
    is_still_crowded(os, client);
}

/// "It first makes the checks 1 and 2 of `recv`, then those of `reply`, then check 4 of
/// `recv`. [...] But if another Thread waits to receive with this Reply, the error is
/// `ReplyInUse`, in the place of `NoCaller`: after the checks of `capability`, and before
/// check 4. If any check fails, nothing has been sent." Tries every combination.
#[test]
fn reply_recv_reports_errors_in_order_and_sends_nothing() {
    let (mut os, client) = crowded();
    let mut replies = lost().to_vec();
    replies.extend([
        // "`reply_recv` needs one", so 0 is no slot.
        Choice {
            lost: Some(Error::InvalidSlot),
            ..fine(0)
        },
        refused(EMPTY, Error::EmptySlot),
        refused(ENDPOINT, Error::WrongKind),
        Choice {
            late: Some(Error::ReplyInUse),
            ..fine(REPLIES[1])
        },
        // This one is connected to the client, which would get an answer.
        fine(REPLIES[0]),
        fine(REPLIES[2]),
    ]);
    let mut capabilities = lost().to_vec();
    capabilities.extend([
        fine(0),
        refused(EMPTY, Error::EmptySlot),
        refused(POOL, Error::CannotCopy),
        fine(SPACE),
    ]);
    for endpoint in some(endpoints()) {
        for reply in &replies {
            for capability in &capabilities {
                for notification in notifications() {
                    let error = (endpoint.lost)
                        .or(reply.lost)
                        .or(capability.lost)
                        .or(notification.lost)
                        .or(endpoint.refused)
                        .or(reply.refused)
                        .or(capability.refused)
                        .or(reply.late)
                        .or(notification.refused);
                    let ask = Ask {
                        first: endpoint.name,
                        reply: reply.name,
                        capability: capability.name,
                        notification: notification.name,
                        target: LAST + 1,
                        ..reply_recv(0)
                    };
                    if let Some(error) = error {
                        fails(&mut os, &ask, error);
                    }
                }
            }
        }
    }
    is_still_crowded(os, client);
}

/// The checks of `wait`, "in order: the slot holds a Notification (`EmptySlot`,
/// `WrongKind`), it has the right (`MissingRight`). For `wait` also: no receiver uses it".
#[test]
fn wait_reports_errors_in_order() {
    let (mut os, client) = crowded();
    let mut choices = lost().to_vec();
    choices.extend([
        refused(EMPTY, Error::EmptySlot),
        refused(ENDPOINT, Error::WrongKind),
        refused(ONLY_SIGNALS[0], Error::MissingRight),
        refused(ONLY_SIGNALS[1], Error::MissingRight),
        refused(BELLS[1], Error::NotificationInUse),
    ]);
    for choice in choices {
        let error = choice.lost.or(choice.refused).unwrap();
        fails(&mut os, &wait(choice.name), error);
    }
    is_still_crowded(os, client);
}

// One receiver for each Notification.

/// The three ways to wait for a signal of a Notification. The Threads that use them must not
/// share a Reply.
fn waiting_calls(bell: u64, endpoint: u64, reply: u64) -> [Ask; 3] {
    let [recv, reply_recv] = receives(bell).map(|ask| Ask {
        first: endpoint,
        reply,
        ..ask
    });
    [recv, reply_recv, wait(bell)]
}

/// Returns what one of [`waiting_calls`] finds after a signal.
fn signalled(ask: &Ask, bits: u64) -> Got {
    if ask.number == number::WAIT {
        Got::Bits(bits)
    } else {
        Got::Signal(bits)
    }
}

/// "`recv` and `reply_recv` fail with `NotificationInUse` if another Thread uses the
/// Notification in this way or waits there in `wait`. `wait` fails in the same way while a
/// receiver uses it." It does not matter whether both name the same Endpoint. Only two
/// Threads in `wait` can share a Notification.
#[test]
fn a_notification_has_one_receiver() {
    for endpoint in [ENDPOINT, SECOND_ENDPOINT] {
        for first in waiting_calls(LISTENING, ENDPOINT, REPLIES[0]) {
            for second in waiting_calls(BELL, endpoint, REPLIES[1]) {
                let mut os = Os::boot();
                let server = os.waits(SERVER, &first);
                let both_wait = [first, second].iter().all(|ask| ask.number == number::WAIT);
                if both_wait {
                    let other = os.waits(OTHER, &second);
                    os.ring(BELL, 4);
                    os.woke(SERVER, server, Got::Bits(4));
                    os.sleeps(OTHER);
                    os.ring(BELL, 2);
                    os.woke(OTHER, other, Got::Bits(2));
                } else {
                    let error = Got::Failed(Error::NotificationInUse);
                    os.returns(OTHER, &second, error);
                    // The one that came first still gets the signal.
                    os.ring(BELL, 4);
                    os.woke(SERVER, server, signalled(&first, 4));
                    // Now the other one can wait, and gets the next signal.
                    let other = os.waits(OTHER, &second);
                    os.ring(BELL, 2);
                    os.woke(OTHER, other, signalled(&second, 2));
                    os.has(SERVER, signalled(&first, 4).after(server));
                }
            }
        }
    }
}

/// As long as one Thread is left in `wait`, no receiver can use the Notification. It does
/// not matter how the others went, and whether the first or the last one stays.
#[test]
fn every_thread_in_wait_keeps_receivers_away() {
    let in_use = Got::Failed(Error::NotificationInUse);
    for ask in receives(LISTENING) {
        // "One `signal` wakes the one that came first."
        let mut os = Os::boot();
        let first = os.waits(CLIENT, &wait(BELL));
        let last = os.waits(OTHER, &wait(BELL));
        os.returns(SERVER, &ask, in_use);
        os.ring(BELL, 4);
        os.woke(CLIENT, first, Got::Bits(4));
        os.returns(SERVER, &ask, in_use);
        os.ring(BELL, 2);
        os.woke(OTHER, last, Got::Bits(2));
        os.waits(SERVER, &ask);

        for goes_first in [[CLIENT, OTHER], [OTHER, CLIENT]] {
            for end in [number::STOP, number::DELETE] {
                let mut os = Os::boot();
                os.waits(CLIENT, &wait(BELL));
                os.waits(OTHER, &wait(BELL));
                os.does(end, &[goes_first[0]]);
                os.returns(SERVER, &ask, in_use);
                os.does(end, &[goes_first[1]]);
                let before = os.waits(SERVER, &ask);
                os.ring(BELL, 4);
                os.woke(SERVER, before, Got::Signal(4));
            }
        }
    }
}

/// "If bits are set, nobody does either, so no call fails for this reason then." Two
/// receivers can take turns with one Notification as long as neither has to wait.
#[test]
fn receivers_that_do_not_wait_can_share_a_notification() {
    let mut os = Os::boot();
    for ask in receives(LISTENING) {
        for thread in [SERVER, OTHER, CLIENT] {
            os.ring(BELL, 4);
            os.returns(thread, &ask, Got::Signal(4));
        }
    }
}

// The end of a wait, and of the objects.

/// How a wait ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Send,
    Call,
    Signal,
    Stop,
    /// The Thread loses its last capability and is dying.
    ///
    /// AMBIGUOUS: messages.md says that the Notification is free after the wait, but not
    /// whether this wait ends now or when the kernel has emptied the Thread. These tests
    /// expect the first, because "a dying Thread never runs again" and is Stopped (rule 16).
    DeleteThread,
    RevokeThread,
    DeleteEndpoint,
    RevokeEndpoint,
}

const ENDS: [End; 8] = [
    End::Send,
    End::Call,
    End::Signal,
    End::Stop,
    End::DeleteThread,
    End::RevokeThread,
    End::DeleteEndpoint,
    End::RevokeEndpoint,
];

impl End {
    /// Ends the wait of the server, whose registers were `before`, and checks what it finds.
    /// `has_reply` says whether the Reply that it has passed is still alive.
    fn happen(self, os: &mut Os, before: Registers, has_reply: bool) {
        let cancelled = Got::Failed(Error::Cancelled);
        match self {
            Self::Send => {
                os.returns(CLIENT, &send(300), Got::Done);
                os.woke(SERVER, before, Got::from(&send(300), BADGE));
            }
            Self::Call => {
                let message = Got::from(&call(300), BADGE);
                if has_reply {
                    let client = os.waits(CLIENT, &call(300));
                    os.woke(SERVER, before, message);
                    os.returns(SERVER, &reply(REPLY), Got::Done);
                    os.woke(CLIENT, client, Got::from(&reply(REPLY), 0));
                } else {
                    // "That Thread goes on waiting without a Reply."
                    os.returns(CLIENT, &call(300), Got::Failed(Error::NoReply));
                    os.woke(SERVER, before, message);
                }
            }
            Self::Signal => {
                os.ring(BELL, 4);
                os.woke(SERVER, before, Got::Signal(4));
            }
            Self::Stop => {
                os.does(number::STOP, &[SERVER]);
                os.sleeps(SERVER);
                // "The call returns `Cancelled` [...] once it is started again".
                os.has(SERVER, cancelled.after(before));
            }
            Self::DeleteThread => {
                os.destroy(SERVER, Way::Delete);
                assert!(os.core.oldest_dying().is_some());
            }
            Self::RevokeThread => os.destroy(SERVER, Way::Revoke),
            Self::DeleteEndpoint => {
                os.destroy(ENDPOINT, Way::Delete);
                os.sweep();
                os.woke(SERVER, before, cancelled);
            }
            Self::RevokeEndpoint => {
                os.destroy(ENDPOINT, Way::Revoke);
                os.woke(SERVER, before, cancelled);
            }
        }
    }

    /// Checks at the end of a test that the server is still as the wait has left it.
    fn is_over(self, os: &mut Os, before: Registers) {
        match self {
            Self::Stop => {
                os.does(number::START, &[SERVER]);
                os.woke(SERVER, before, Got::Failed(Error::Cancelled));
            }
            Self::DeleteThread | Self::RevokeThread => {
                os.sweep();
                os.sleeps(SERVER);
            }
            _ => assert!(os.runnable().contains(&SERVER)),
        }
    }
}

/// "However the wait ends, that Notification is free afterwards." Tries every end with every
/// call that can use the Notification next. A signal then goes to the new Thread and leaves
/// the old one alone.
#[test]
fn the_notification_is_free_after_every_end() {
    for end in some(ENDS) {
        for ask in receives(LISTENING) {
            for next in waiting_calls(BELL, SECOND_ENDPOINT, REPLIES[1]) {
                let mut os = Os::boot();
                let before = os.waits(SERVER, &ask);
                end.happen(&mut os, before, true);
                let other = os.waits(OTHER, &next);
                os.ring(BELL, 2);
                os.woke(OTHER, other, signalled(&next, 2));
                end.is_over(&mut os, before);
            }
        }
    }
}

/// A signal that comes when the wait is over sets the bits, as if nobody had waited.
#[test]
fn a_signal_after_the_end_is_kept() {
    for end in some(ENDS) {
        for ask in receives(LISTENING) {
            let mut os = Os::boot();
            let before = os.waits(SERVER, &ask);
            end.happen(&mut os, before, true);
            os.ring(BELL, 2);
            os.has_bits(BELL, 2);
            end.is_over(&mut os, before);
        }
    }
}

/// "If the Notification dies while a Thread uses it, the Thread goes on waiting, for messages
/// alone. This is the same as for a Reply." Lets either die, or both in either order, in
/// both ways, and then ends the wait in every way that is left.
#[test]
fn a_wait_outlasts_its_reply_and_its_notification() {
    let orders: [&[u64]; 4] = [&[BELL], &[REPLY], &[BELL, REPLY], &[REPLY, BELL]];
    for (dead, way) in some(orders.iter().flat_map(|dead| WAYS.map(|way| (*dead, way)))) {
        for end in ENDS {
            for ask in receives(LISTENING) {
                if end == End::Signal && dead.contains(&BELL) {
                    continue;
                }
                let mut os = Os::boot();
                let before = os.waits(SERVER, &ask);
                for slot in dead {
                    os.destroy(*slot, way);
                    // objects.md: a Reply is "finished at once", and so is a Notification
                    // without a queue.
                    assert_eq!(os.core.oldest_dying(), None);
                    os.sleeps(SERVER);
                }
                end.happen(&mut os, before, !dead.contains(&REPLY));
                if !dead.contains(&BELL) {
                    os.has_bits(BELL, 0);
                }
                end.is_over(&mut os, before);
            }
        }
    }
}

/// The RAM of a Notification that has died can become another one. The Thread that used the
/// old one has nothing to do with it.
#[test]
fn a_new_notification_in_the_same_ram_is_another_one() {
    for way in WAYS {
        for ask in receives(LISTENING) {
            let mut os = Os::boot();
            let before = os.waits(SERVER, &ask);
            let old = os.objects[&BELL];
            os.destroy(BELL, way);
            let untyped = BELL + UNTYPED_OF;
            os.does(number::RETYPE, &[untyped, object::NOTIFICATION, 0, 1, BELL]);
            assert_eq!(object_of(os.cap(BELL)), Some(old));
            os.ring(BELL, 4);
            os.sleeps(SERVER);
            os.returns(OTHER, &wait(BELL), Got::Bits(4));
            let other = Ask {
                first: SECOND_ENDPOINT,
                reply: REPLIES[1],
                ..recv(BELL)
            };
            os.waits(OTHER, &other);
            os.returns(CLIENT, &send(300), Got::Done);
            os.woke(SERVER, before, Got::from(&send(300), BADGE));
            // The end of the old wait does not take the new one away.
            os.returns(FIRST, &wait(BELL), Got::Failed(Error::NotificationInUse));
        }
    }
}

/// "Until the kernel has ended the wait at a dying Endpoint, the Thread still uses the
/// Notification: a signal wakes it as usual, and others get `NotificationInUse`."
#[test]
fn a_receiver_at_a_dying_endpoint_still_gets_a_signal() {
    let in_use = Got::Failed(Error::NotificationInUse);
    for ask in receives(LISTENING) {
        for next in waiting_calls(BELL, SECOND_ENDPOINT, REPLIES[1]) {
            for (is_signalled, reply_dies) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                let mut os = Os::boot();
                let before = os.waits(SERVER, &ask);
                os.destroy(ENDPOINT, Way::Delete);
                assert!(os.core.oldest_dying().is_some());
                if reply_dies {
                    os.destroy(REPLY, Way::Revoke);
                }
                os.sleeps(SERVER);
                os.returns(OTHER, &next, in_use);
                let got = if is_signalled {
                    os.ring(BELL, 4);
                    Got::Signal(4)
                } else {
                    os.sweep();
                    Got::Failed(Error::Cancelled)
                };
                os.woke(SERVER, before, got);
                // Free at once, although the Endpoint can still be dying.
                let other = os.waits(OTHER, &next);
                os.sweep();
                os.sleeps(OTHER);
                os.has(SERVER, got.after(before));
                os.ring(BELL, 2);
                os.woke(OTHER, other, signalled(&next, 2));
            }
        }
    }
}

/// The same with three receivers at the dying Endpoint, of which any one gets a signal. The
/// Notification of any one can also die first.
#[test]
fn a_dying_endpoint_cancels_only_those_that_still_wait() {
    let threads = [SERVER, CLIENT, OTHER];
    for (rung, dead) in some((0..3).flat_map(|rung| [0, 1, 2, 3].map(|dead| (rung, dead)))) {
        if rung == dead {
            continue;
        }
        let mut os = Os::boot();
        let before = [0, 1, 2].map(|index| {
            let ask = Ask {
                reply: REPLIES[index],
                ..recv(BELLS[index])
            };
            os.waits(threads[index], &ask)
        });
        os.destroy(ENDPOINT, Way::Delete);
        if let Some(bell) = BELLS.get(dead) {
            os.destroy(*bell, Way::Delete);
        }
        os.ring(BELLS[rung], 4);
        for (index, thread) in threads.into_iter().enumerate() {
            if index == rung {
                os.woke(thread, before[index], Got::Signal(4));
            } else {
                os.sleeps(thread);
            }
        }
        os.sweep();
        for (index, thread) in threads.into_iter().enumerate() {
            let got = if index == rung {
                Got::Signal(4)
            } else {
                Got::Failed(Error::Cancelled)
            };
            os.woke(thread, before[index], got);
            if index != dead {
                os.has_bits(BELLS[index], 0);
            }
        }
    }
}

/// "`reply_recv` with `Cancelled`: the answer has been sent", also if the call has named a
/// Notification.
#[test]
fn a_cancelled_reply_recv_has_sent_its_answer() {
    for end in [End::Stop, End::DeleteEndpoint, End::RevokeEndpoint] {
        let mut os = Os::boot();
        let client = os.connect();
        let before = os.waits(SERVER, &reply_recv(LISTENING));
        os.woke(CLIENT, client, Got::from(&reply_recv(0), 0));
        end.happen(&mut os, before, true);
        end.is_over(&mut os, before);
    }
}

// The capability that the receiver has named.

/// "Revoking the capability that the Thread has named changes nothing as long as the
/// Notification lives: the Thread can still get one signal."
#[test]
fn the_named_capability_is_not_needed_during_the_wait() {
    /// What happens to the capability.
    #[derive(Clone, Copy, Debug)]
    enum Change {
        Revoked,
        Deleted,
        Replaced,
    }
    for change in [Change::Revoked, Change::Deleted, Change::Replaced] {
        for ask in receives(LISTENING) {
            let mut os = Os::boot();
            let before = os.waits(SERVER, &ask);
            match change {
                Change::Revoked => os.does(number::REVOKE, &[BELL]),
                Change::Deleted => os.does(number::DELETE, &[LISTENING]),
                Change::Replaced => {
                    os.does(number::DELETE, &[LISTENING]);
                    os.does(number::MOVE, &[BELLS[1], LISTENING]);
                    // Another Notification has nothing to do with this wait.
                    os.ring(LISTENING, 2);
                }
            }
            os.sleeps(SERVER);
            os.returns(OTHER, &wait(BELL), Got::Failed(Error::NotificationInUse));
            os.ring(BELL, 4);
            os.woke(SERVER, before, Got::Signal(4));
            // One signal, and no more.
            os.ring(BELL, 1);
            let next = if let Change::Replaced = change {
                Got::Signal(2)
            } else {
                Got::Failed(Error::EmptySlot)
            };
            os.returns(SERVER, &ask, next);
            os.has_bits(BELL, 1);
        }
    }
}

// Several receivers.

/// Returns every way to pick some of 0 to `count` - 1, one after another.
fn sequences(count: usize) -> Vec<Vec<usize>> {
    let mut all = vec![vec![]];
    let mut done = 0;
    while done < all.len() {
        for next in 0..count {
            if !all[done].contains(&next) {
                let mut longer = all[done].clone();
                longer.push(next);
                all.push(longer);
            }
        }
        done += 1;
    }
    all
}

/// "They are served in the order in which they came". Three receivers with a Notification
/// each and one without wait at one Endpoint. Signals wake any of them in any order, and the
/// messages go to the others in theirs.
#[test]
fn a_signal_wakes_only_its_receiver_and_the_others_keep_their_order() {
    let sequences = sequences(3);
    assert_eq!(sequences.len(), 16);
    // Where in the queue the one without a Notification is.
    for (place, rung) in some((0..4).flat_map(|place| sequences.iter().map(move |s| (place, s)))) {
        let mut os = Os::boot();
        let mut bells: Vec<Option<usize>> = (0..3).map(Some).collect();
        bells.insert(place, None);
        let mut waiting = Vec::new();
        for (thread, bell) in THREADS.into_iter().zip(bells) {
            let ask = Ask {
                reply: 0,
                ..recv(bell.map_or(0, |bell| BELLS[bell]))
            };
            waiting.push((thread, bell, os.waits(thread, &ask)));
        }
        for bell in rung {
            os.ring(BELLS[*bell], 4);
            let position = waiting.iter().position(|(_, own, _)| *own == Some(*bell));
            let (thread, _, before) = waiting.remove(position.unwrap());
            os.woke(thread, before, Got::Signal(4));
            for (other, ..) in &waiting {
                os.sleeps(*other);
            }
        }
        while !waiting.is_empty() {
            let word = 1000 * u64::try_from(waiting.len()).unwrap();
            os.returns(FIRST, &send(word), Got::Done);
            let (thread, _, before) = waiting.remove(0);
            os.woke(thread, before, Got::from(&send(word), BADGE));
            for (other, ..) in &waiting {
                os.sleeps(*other);
            }
        }
        for bell in BELLS {
            os.has_bits(bell, 0);
        }
    }
}

// Who runs next.

/// What the tests below give to the Threads that are not special.
const MIDDLE: u64 = 40;

/// Gives priorities to Threads, in this order. Then the first program stops itself, so that
/// only the others are left.
fn leave_to(os: &mut Os, priorities: &[(u64, u64)]) {
    for (thread, priority) in priorities {
        os.does(number::SET_PRIORITY, &[*thread, *priority]);
    }
    os.run(FIRST);
    let mut registers = Ask::default().registers();
    registers[FORMAT.number] = number::STOP;
    registers[FORMAT.arguments[0]] = FIRST;
    os.enter(&registers);
    assert_eq!(os.core.current(), None);
}

/// Who runs in the next three turns, if each Thread uses up its own.
fn three_turns(os: &mut Os) -> [Option<u64>; 3] {
    [(); 3].map(|()| {
        let next = os.schedule();
        os.end_turn();
        next
    })
}

/// "A Thread that is woken goes to the front of the queue of its priority and keeps the rest
/// of its turn. If nothing is left of its turn, it goes to the back with a new one. [...] If
/// the woken Thread has a higher priority than the one that woke it, it runs at once."
///
/// The same holds for `wait`, which shows that the test is right about the rest.
#[test]
fn a_receiver_that_gets_a_signal_runs_as_after_any_wait() {
    let calls = waiting_calls(LISTENING, ENDPOINT, REPLY);
    let [recv, reply_recv, wait] = calls;
    for ask in [wait, recv, reply_recv] {
        for (priority, used) in some(
            [30, MIDDLE, 50]
                .into_iter()
                .flat_map(|priority| [9, X86.turn].map(|used| (priority, used))),
        ) {
            for is_interrupt in [false, true] {
                let mut os = Os::boot();
                if is_interrupt {
                    os.does(number::BIND, &[INTERRUPTS, 1, BELL]);
                }
                os.does(number::STOP, &[FOURTH]);
                os.run(SERVER);
                assert_eq!(os.core.time_left(), Some(X86.turn));
                os.core.charge(used);
                let before = ask.registers();
                os.enter(&before);
                assert_eq!(os.core.current(), None);
                let threads = [(SERVER, priority), (CLIENT, MIDDLE), (OTHER, MIDDLE)];
                leave_to(&mut os, &threads);
                assert_eq!(os.schedule(), Some(CLIENT));
                if is_interrupt {
                    let _ = os.core.interrupt(interrupt(1));
                    os.check();
                } else {
                    os.enter(&signal(BELL).registers());
                }
                os.has(SERVER, signalled(&ask, 1).after(before));
                let rest = if used == X86.turn {
                    used
                } else {
                    X86.turn - used
                };
                let current = os.schedule();
                if priority > MIDDLE {
                    assert_eq!(current, Some(SERVER));
                    assert_eq!(os.core.time_left(), Some(rest));
                    continue;
                }
                assert_eq!(current, Some(CLIENT));
                let expected = if priority < MIDDLE {
                    [CLIENT, OTHER, CLIENT]
                } else if used == X86.turn {
                    [CLIENT, OTHER, SERVER]
                } else {
                    [CLIENT, SERVER, OTHER]
                };
                assert_eq!(three_turns(&mut os), expected.map(Some));
            }
        }
    }
}

/// `reply_recv` that returns a signal does not wait. So the server goes on, unless the client
/// that it has answered has a higher priority. That one is woken as after any answer.
///
/// AMBIGUOUS: the pages do not describe this case. It follows from "`reply` followed by
/// `recv`" and from the rules for a Thread that is woken.
#[test]
fn a_server_that_answers_and_gets_a_signal_goes_on() {
    for priority in [30, MIDDLE, 50] {
        let mut os = Os::boot();
        os.does(number::STOP, &[FOURTH]);
        let client = os.connect();
        os.ring(BELL, 4);
        let threads = [(CLIENT, priority), (SERVER, MIDDLE), (OTHER, MIDDLE)];
        leave_to(&mut os, &threads);
        assert_eq!(os.schedule(), Some(SERVER));
        let answers = reply_recv(LISTENING);
        os.enter(&answers.registers());
        os.has(SERVER, Got::Signal(4).after(answers.registers()));
        os.has(CLIENT, Got::from(&answers, 0).after(client));
        let expected = match priority {
            30 => [SERVER, OTHER, SERVER],
            MIDDLE => [SERVER, CLIENT, OTHER],
            _ => [CLIENT; 3],
        };
        assert_eq!(three_turns(&mut os), expected.map(Some));
    }
}
