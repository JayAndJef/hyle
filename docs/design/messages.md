# Design: messages

This page says how the kernel does what [Messages, signals and faults](../spec/messages.md) specifies: where it keeps what, and how it stays simple when Threads and objects die in the middle.

**Status:** design for milestone M4, checked by two reviewers. No code yet.

## The message stays in the registers

A Thread that waits cannot change its saved registers, and nobody else can either, because `set_registers` needs a Stopped Thread. So the kernel does not copy a message when its sender has to wait. It reads label, words and slot names from the sender's saved registers at the moment when the message passes. The same goes for the slot names of a receiver.

Only what the registers do not hold gets fields of its own.

## One waiting place per Thread

A Thread waits for at most one thing. So its two queue links serve every queue: that of its priority, of an Endpoint, or of a Notification.

| State | Number | 488: the object where it waits | 496: its Reply | 504: badge | 512 to 543: fault words |
|---|---|---|---|---|---|
| Stopped, Ready, Running | 0, 1, 2 | 0 | 0 | 0 | 0 |
| Sending, in `send` | 3 | Endpoint | 0 | Set | 0 |
| Calling, in `call` | 4 | Endpoint | 0 | Set | 0 |
| Faulting | 5 | Endpoint | 0 | Set | Set |
| Receiving | 6 | Endpoint | Set, or 0 | 0 | 0 |
| Awaiting the answer to a call | 7 | 0 | Set | 0 | 0 |
| Awaiting the answer to a fault | 8 | 0 | Set | 0 | 0 |
| Awaiting a signal | 9 | Notification | 0 | 0 | 0 |

Addresses are stored plus 1. Every other field in this table must be 0, and `check_all` tests that as a part of rule 17. The Thread's other bytes from 544 on stay zero.

## Three small objects

Each has 64 bytes and starts as all zero, which means that nobody waits.

| Object | Byte 48 | Byte 56 |
|---|---|---|
| Endpoint | Its first waiting Thread, plus 1 | 0 |
| Notification | Its first waiting Thread, plus 1 | The bits |
| Reply | Its Thread, plus 1 | 0 |

**The queues are rings:** the last Thread's `next` is the first one, and the first one's `previous` is the last. A single Thread names itself in both. So one word is enough to find both ends. The queues of priorities stay as they are: with two ends, and links that are 0 there.

Whether an Endpoint has senders or receivers is what the state of its first Thread says. It is not stored twice.

## Dying with a queue

Any number of Threads can wait at one Endpoint, so ending all waits takes any number of steps. The kernel already has a way to finish such work later: [dying containers](capabilities.md). An Endpoint or Notification that dies with Threads in its queue joins them.

- `Container` gets the variants `Endpoint` and `Notification`, with a size of 64 bytes and no slots. `Cap::container()` returns `None` for the capabilities of these objects, so nothing looks for slots in them.
- `delete` decides: if this was the last capability and byte 48 is not 0, the object starts dying. Otherwise it is finished at once.
- The header takes the place of the last capability in the tree, as for a CapTable. Bytes 0 to 47 and 56 to 63 are written. **Byte 48 is left alone.** For these two kinds, `position` in `Cap::Dying` is that word: the first Thread, plus 1.
- So a Thread that leaves the queue on its own changes the same word, whether the object is live or dying.
- They join the list at its *oldest* end, and CapTables and Threads at the other. So waiting Threads do not wait for a large table too.
- **One step** ends the wait of the first Thread, if there is one. If the queue is empty after that, the same step finishes the object. If all Threads have left on their own, the next step only finishes it.

A Notification with waiting Threads has no bits set, so byte 56 is free for the list.

## Passing a message

`deliver(from, to)` is the only place where a message moves. Both Threads are named by their address, and one of them is the current one. It works on saved registers only:

1. Write badge, label and words into the registers of `to`, and the result 0. For a fault, label and words come from the table in the specification.
2. If the sender names a capability and the receiver a target: find both slots, each through the CapTable of its own Thread, and `copy` from one to the other with all rights. Any error only means that no capability arrives.
3. Write 0 into `r12` of `to`, and into `r15` whether one has arrived. This happens for every message.

What happens to the two Threads is decided by the caller of `deliver`:

| Sender | The receiver passed a Reply | It did not |
|---|---|---|
| `send` | The Reply is freed. The sender is done | The sender is done |
| `call` | The Reply is connected to the sender, which now awaits the answer | The sender's call ends with `NoReply` |
| Fault | The same | The sender is Stopped |

**"Done" depends on who is current.** `make_ready(thread)` puts a waiting Thread into the queue of its priority. For the current Thread it does nothing: it goes on running.

An answer goes the other way with the same `deliver`, and badge 0. For the answer to a fault, `deliver` is not used at all: the label decides between `make_ready` and Stopped, and no register changes.

**In `reply_recv`,** no slot can disappear between the answer and the receiving. `deliver` only fills empty slots. So slots that were found at the start stay valid.

## Ending a wait early

One function, `end_wait(thread)`, takes a Thread out of whatever it waits for:

1. It leaves the ring, if it is in one. If it has a Reply, that one forgets it. Its waiting fields become 0.
2. By its old state: after a call, the result becomes `Cancelled`, or `NoReply` for state 7. After a fault, no register changes.

What follows depends on who asks:

| Who | What then happens to the Thread |
|---|---|
| A step of a dying Endpoint or Notification, or a Reply that dies | After a call `make_ready`, after a fault Stopped |
| `stop` | Stopped |
| `start_dying`, for the Thread itself | Stopped, as before |

If a Reply dies whose Thread is Receiving, the wait goes on: only the two links between them are cleared.

These places do not have `Core`, but they need to know where the result goes. So `Scheduler` keeps that position.

## Time

M3 charges the current Thread *after* handling the cause of the entry. A Thread that has started to wait is not current any more, so it would never pay. Two Threads that wake each other would keep the processor for ever.

So `charge` now comes *before* the cause is handled. It only subtracts, at least 1 and never below 0. `schedule` then looks at the current Thread: if nothing is left of its turn, it goes to the back of its queue with a new one. `make_ready` treats a woken Thread in the same way.

The timer counts every tick of its clock, so that short runs are not lost.

## Nobody can run

If `schedule` finds no Thread, the kernel calls `sweep`, one budget at a time, until a Thread is Ready or nothing is dying any more. Interrupts stay off, because no program is waiting to run. Only if nothing is left does it stop the computer.

## Faults

The kernel calls `fault(words)` instead of `stop_current`. It returns `false` if nobody is told, so that debug builds can print a line. `kcore` looks at slot 3 of the current Thread. If it holds an Endpoint with the Write right, the Thread becomes a sender there, in state 5, or its message is delivered at once. Otherwise it is Stopped.

An invalid address in the saved registers, which the kernel finds before it returns, takes the same way as fault number 256, with that address in words 2 and 4. If the handler answers 0 without changing anything, the fault comes back at once. The two take turns like other Threads that wake each other.

## Signatures

```rust,ignore
// abi
/// The label of a message that the kernel sends about a fault.
pub const FAULT: u64 = 0xfa17;
/// The number of the fault for an address that no program can use.
pub const FAULT_INVALID_ADDRESS: u64 = 256;
/// Bits of the register that says what has arrived.
pub mod arrived { pub const CAPABILITY: u64 = 1; }

// kcore::machine
pub struct RegisterFormat {
    // As before, and the positions of: badge or signals, label, the four words,
    // the slot of a capability to send, the slot for one that arrives, the slot of
    // the Reply, and what has arrived. `assert_valid` checks them too.
    pub badge: usize, pub label: usize, pub words: [usize; 4],
    pub capability: usize, pub target: usize, pub reply: usize, pub arrived: usize,
}

// kcore::thread
pub enum State {
    Stopped, Ready, Running, Sending, Calling, Faulting, Receiving,
    AwaitingAnswer, AwaitingFaultAnswer, AwaitingSignal,
}

// kcore::cap
pub enum Container { CapTable(SizeBits), Thread, Endpoint, Notification }

// kcore::ops
impl Core {
    // All of these work for the current Thread, and read the message and the slot
    // names from its saved registers. If it has to wait, no Thread is current
    // afterwards. The slots given here were looked up already.
    /// `with_capability` is the slot that the message names, if it names one.
    pub fn send(&mut self, endpoint: SlotAddr, with_capability: Option<SlotAddr>) -> Result<(), Error>;
    pub fn call(&mut self, endpoint: SlotAddr, with_capability: Option<SlotAddr>) -> Result<(), Error>;
    pub fn recv(&mut self, endpoint: SlotAddr, reply: Option<SlotAddr>) -> Result<(), Error>;
    pub fn reply(&mut self, reply: SlotAddr, with_capability: Option<SlotAddr>) -> Result<(), Error>;
    pub fn reply_recv(&mut self, endpoint: SlotAddr, reply: SlotAddr, with_capability: Option<SlotAddr>) -> Result<(), Error>;
    pub fn signal(&mut self, notification: SlotAddr) -> Result<(), Error>;
    pub fn wait(&mut self, notification: SlotAddr) -> Result<(), Error>;

    /// The current Thread caused a fault. Returns whether anybody is told.
    /// Replaces `stop_current`.
    pub fn fault(&mut self, words: [u64; 4]) -> bool;
    /// Finds a slot by a name that `thread` uses. `find` is this for the current
    /// Thread.
    pub fn find_for(&self, thread: PhysAddr, name: SlotName) -> Result<SlotAddr, Error>;
    /// The current Thread has used this much time. Only subtracts.
    pub fn charge(&mut self, used: u64);
    /// Chooses who runs now. If the current Thread has used up its turn, it goes
    /// to the back of its queue first.
    pub fn schedule(&mut self) -> Option<PhysAddr>;
}

// kcore::calls
/// Carries out a call. Reads its number and arguments from the saved registers of
/// the current Thread, but does not store the result.
pub fn call(core: &mut Core, budget: &mut Budget) -> Outcome;
```

`calls::handle` stores the result 0 before a call and an error after it, as in M3. A Thread that waits finds its final result there when it is woken. If `call` fails at once with `NoReply`, the caller is still current, and `handle` stores the error.

| File | Holds |
|---|---|
| `message.rs` | The new fields, the rings, `end_wait`, `make_ready`, and the states of a Reply. Free functions on `Window` and `Watched`, like `container.rs` |
| `ops.rs` or a second `impl Core` in `message.rs` | `deliver` and the calls, because they need `find_for` and `copy` |
| `thread.rs` | As before, with the new states |
| `container.rs` | Also dying Endpoints and Notifications |

**Order of the commits:** the new variants, fields and their checks in `invariants.rs` depend on each other. So the first commit adds the variants and loaders, the second only `invariants.rs`, and the behaviour follows.
