# Design: messages

This page says how the kernel does what [Messages, signals and faults](../spec/messages.md) specifies: where it keeps what, and how it stays simple when Threads and objects die in the middle.

## The message stays in the registers

A Thread that waits cannot change its saved registers, and nobody else can either, because `set_registers` needs a Stopped Thread. So the kernel does not copy a message when its sender has to wait. It reads label, words and slot names from the sender's saved registers at the moment when the message passes. The same goes for the slot names of a receiver.

Only what the registers do not hold gets fields of its own.

## One waiting place per Thread

A Thread waits for at most one thing. So its two queue links serve every queue: that of its priority, of an Endpoint, or of a Notification. While it waits for an answer, it is in no queue, and the same links serve the [list of callers](#the-callers-of-an-endpoint).

| State | Number | 488: the object where it waits | 496: its Reply | 504: badge | 512 to 543: fault words | 544: its Notification |
|---|---|---|---|---|---|---|
| Stopped, Ready, Running | 0, 1, 2 | 0 | 0 | 0 | 0 | 0 |
| Sending, in `send` | 3 | Endpoint | 0 | Set | 0 | 0 |
| Calling, in `call` | 4 | Endpoint | 0 | Set | 0 | 0 |
| Faulting | 5 | Endpoint | 0 | Set | Set | 0 |
| Receiving | 6 | Endpoint | Set, or 0 | 0 | 0 | Set, or 0 |
| Awaiting the answer to a call | 7 | Endpoint | Set | 0 | 0 | 0 |
| Awaiting the answer to a fault | 8 | Endpoint | Set | 0 | 0 | 0 |
| Awaiting a signal | 9 | Notification | 0 | 0 | 0 | 0 |

Addresses are stored plus 1. Every other field in this table must be 0, and `check_all` tests that as a part of rule 17. The bytes from 552 on have [other uses](threads.md#the-bytes-of-a-thread).

## Three small objects

Each has 64 bytes and starts as all zero, which means that nobody waits.

| Object | Byte 48 | Byte 56 |
|---|---|---|
| Endpoint | The first Thread in its queue, plus 1 | Its first caller, plus 1 |
| Notification | Its first waiting Thread, or the one that uses it in `recv`, plus 1 | The bits |
| Reply | Its Thread, plus 1 | The server that [works on the request](processor-time.md#requests), plus 1 |

**The queues are rings:** the last Thread's `next` is the first one, and the first one's `previous` is the last. A single Thread names itself in both. So one word is enough to find both ends. The queues of priorities [consist of rings too](threads.md#queues).

Whether an Endpoint has senders or receivers is what the state of its first Thread says. It is not stored twice.

## The callers of an Endpoint

If an Endpoint dies, every Thread that waits for the answer to a message that came through it must wake. The Reply cannot tell the Endpoint about them, because the server chooses the Reply, and it can belong to somebody else. So the Endpoint has a second ring, its **list of callers**, and byte 56 names the first one.

| Where | What it does |
|---|---|
| `pass` | A sender that now waits for an answer joins the list, as the last one. Byte 488 still names the Endpoint |
| `leave_wait` | Takes it out again, as it does for a queue. An answer, the death of the Reply, `stop` and the death of the Thread all go through here |
| `start_dying` | Puts the callers at the end of the queue and clears byte 56, because the header of a dying object needs that word |

**Which word names the first Thread of a ring** is decided in one place, `ring_of`. For a Thread that waits for an answer at a live Endpoint, it is byte 56. In every other case it is byte 48. Byte 0 tells a live Endpoint from a dying one: it is 0 only in a live one.

**Example:** Threads A and B have called, and the server has received both messages, with two Replies. C and D wait in `send`.

```text
                 byte 48        byte 56
live             C, D           A, B
dying            C, D, A, B     the link to the next dying object
after one step   D, A, B
```

Joining two rings changes four links, however long they are. After that, the callers need no steps of a kind of their own: a step ends the wait of the first Thread, and its state decides what it gets. C and D get `Cancelled`, A and B get `NoReply`. Before its step comes, A can still get its answer, and then leaves the ring by itself.

**What this costs:** at most four more words to write when a sender begins to wait for an answer, and at most five when that wait ends. No object grows.

Only a live Endpoint gets new callers. The receiver has named it by a capability, or the sender has, and nothing dies between that check and `pass`.

## A Notification that a receiver uses

A Thread that waits in `recv` is in the ring of the Endpoint, so its queue links are taken. It cannot be in the ring of the Notification too. It does not need to be: only one receiver can use a Notification, so byte 48 of the Notification names that Thread, as a Reply does, and byte 544 of the Thread names the Notification.

**The state of the Thread in byte 48 says what it means.** If it is Receiving, it is the one receiver. If it is Awaiting a signal, it is the first of a ring. No other state is possible there. So the Notification needs no field of its own for this.

| Where | What it does |
|---|---|
| `recv`, `reply_recv` | If byte 48 is not 0: `NotificationInUse`. If bits are set: take them and return the signal. Otherwise receive, and if the Thread has to wait, `start_wait` stores both links |
| `wait` | If byte 48 names a Thread that is Receiving: `NotificationInUse` |
| `raise`, for `signal` and interrupts | Byte 48 names a Thread: `leave_wait` takes it out of whatever ring it is in and frees its Reply. The state it had decides which registers it gets: all of them for a receiver, only the bits after `wait` |
| `leave_wait` | Clears both links, as for the Reply. So every way in which a wait can end is covered |
| The last capability for the Notification is deleted | `dies_slowly` returns `None` if the Thread is Receiving. Finishing the object clears both links, as `forget_reply` does for a Reply |

`reply_recv` sends its answer before it looks at the bits. The order of the checks has no effect on this: the answer cannot set bits, or make a Thread wait at the Notification.

## Dying with a queue

Any number of Threads can wait at one Endpoint, so ending all waits takes any number of steps. The kernel already has a way to finish such work later: [dying containers](capabilities.md). An Endpoint or Notification that dies with Threads in its queue joins them, and so does an Endpoint with callers.

- `Container` gets the variants `Endpoint` and `Notification`, with a size of 64 bytes and no slots. `Cap::container()` returns `None` for the capabilities of these objects, so nothing looks for slots in them.
- `delete` decides: if this was the last capability and byte 48 is not 0, the object starts dying. For an Endpoint, byte 56 counts too. Otherwise it is finished at once.
- The header takes the place of the last capability in the tree, as for a CapTable. Bytes 0 to 47 and 56 to 63 are written. **Byte 48 is left alone.** For these two kinds, `position` in `Cap::Dying` is that word: the first Thread, plus 1.
- So a Thread that leaves the queue on its own changes the same word, whether the object is live or dying.
- They join the list like CapTables and Threads. `sweep` does one step of the oldest object, which then becomes the newest. So everybody gets a turn: a large table does not hold up waiting Threads, and a program that lets many of its own objects die cannot keep those of others from being emptied.
- **One step** ends the wait of the first Thread, if there is one. If the queue is empty after that, the same step finishes the object. If all Threads have left on their own, the next step only finishes it.
- A woken Thread goes to the front of its queue. So Threads of one priority run in the reverse of the order in which they waited.

Byte 56 is free for the list: a Notification with waiting Threads has no bits set, and the callers of an Endpoint have moved to the queue.

## Passing a message

`deliver(from, to)` is the only place where a message moves. Both Threads are named by their address, and one of them is the current one. It works on saved registers only:

1. Write badge, label and words into the registers of `to`, and the result 0. For a fault, label and words come from the table in the specification.
2. If the sender names a capability and the receiver a target: find both slots, each through the CapTable of its own Thread, and `copy` from one to the other with all rights. Any error only means that no capability arrives.
3. Write 0 into `r12` of `to`, and into `r15` whether one has arrived. This happens for every message.

What happens to the two Threads is decided by the caller of `deliver`. If the receiver passed a Reply, it also [works on the request](processor-time.md#requests) of a `call` or a fault from then on.

| Sender | The receiver passed a Reply | It did not |
|---|---|---|
| `send` | The Reply is freed. The sender is done | The sender is done |
| `call` | The Reply is connected to the sender, which now awaits the answer | The sender's call ends with `NoReply` |
| Fault | The same | The sender is Stopped |

**"Done" depends on who is current.** `make_ready(thread)` puts a waiting Thread into the queue of its priority. For the current Thread it does nothing: it goes on running.

An answer goes the other way with the same `deliver`, and badge 0. For the answer to a fault, `deliver` is not used at all: the label decides between `make_ready` and Stopped, and no register changes. A capability sent with such an answer does not arrive.

**In `reply_recv`,** no slot can disappear between the answer and the receiving. `deliver` only fills empty slots. So slots that were found at the start stay valid.

## Ending a wait early

One function, `end_wait(thread)`, takes a Thread out of whatever it waits for:

1. It leaves the ring that it is in. If it has a Reply, that one forgets it. Its waiting fields become 0. If it awaited an answer, the [request](processor-time.md#requests) of its server ends.
2. By its old state: after a call, the result becomes `Cancelled`, or `NoReply` for state 7. After a fault, no register changes.

What follows depends on who asks:

| Who | What then happens to the Thread |
|---|---|
| A step of a dying Endpoint or Notification, or a Reply that dies | After a call `make_ready`, after a fault `stop` |
| `stop` | Stopped |
| `start_dying`, for the Thread itself | Stopped, as before |

If a Reply dies whose Thread is Receiving, the wait goes on: only the two links between them are cleared.

These places do not have `Core`, but they need to know where the result goes. So `Scheduler` keeps that position.

## Time

M3 charges the current Thread *after* handling the cause of the entry. A Thread that has started to wait is not current any more, so it would never pay. Two Threads that wake each other would keep the processor for ever.

So `charge`, which is [`advance`](threads.md#every-entry-into-the-kernel) today, now comes *before* the cause is handled. It only subtracts, at least 1 and never below 0. `schedule` then looks at the current Thread: if nothing is left of its turn, it goes to the back of its queue with a new one. `make_ready` treats a woken Thread in the same way.

The clock ticks at least 10,000 times per second, and mostly many million times. What a short run leaves of a tick counts for the next one, so it is not lost.

## Nobody can run

If `schedule` finds no Thread, the kernel calls `sweep`, one budget at a time, until a Thread is Ready or nothing is dying any more. Interrupts stay off, because no program is waiting to run. Only if nothing is left does it stop the computer.

## Faults

The kernel calls `fault(words)` instead of `stop_current`. It returns `false` if nobody is told. The kernel then prints a line on the serial port, in every build. Otherwise a crash of the first program would leave no trace. Any program that can make Threads can cause such lines too, and they can mix with the output of a serial driver. The first program prevents that if it keeps all Threads for itself and fills slot 3 of each. `kcore` looks at slot 3 of the current Thread. If it holds an Endpoint with the Write right, the Thread becomes a sender there, in state 5, or its message is delivered at once. Otherwise it is Stopped.

If the handler answers 0 without changing anything, the same fault comes back at once. The two take turns like other Threads that wake each other.

## Signatures

```rust,ignore
// abi
/// The label of a message that the kernel sends about a fault.
pub const FAULT: u64 = 0xfa17;
/// Bits of the register that says what has arrived.
pub mod arrived { pub const CAPABILITY: u64 = 1; pub const SIGNAL: u64 = 2; }

// kcore::machine
pub struct RegisterFormat {
    // As before, and the positions of: badge or signals, label, the four words,
    // the slot of a capability to send, the slot for one that arrives, the slot of
    // the Reply, and what has arrived. The last one also holds the slot of the
    // Notification before a call. `assert_valid` checks them too.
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
    pub fn recv(&mut self, endpoint: SlotAddr, reply: Option<SlotAddr>, notification: Option<SlotAddr>) -> Result<(), Error>;
    pub fn reply(&mut self, reply: SlotAddr, with_capability: Option<SlotAddr>) -> Result<(), Error>;
    pub fn reply_recv(&mut self, endpoint: SlotAddr, reply: SlotAddr, with_capability: Option<SlotAddr>, notification: Option<SlotAddr>) -> Result<(), Error>;
    pub fn signal(&mut self, notification: SlotAddr) -> Result<(), Error>;
    pub fn wait(&mut self, notification: SlotAddr) -> Result<(), Error>;

    /// The current Thread caused a fault. Returns whether anybody is told.
    /// Replaces `stop_current`.
    pub fn fault(&mut self, words: [u64; 4]) -> bool;
    /// Finds a slot by a name that `thread` uses. `find` is this for the current
    /// Thread.
    pub fn find_for(&self, thread: PhysAddr, name: SlotName) -> Result<SlotAddr, Error>;
    /// It is `now`. The current Thread pays for the time since the last call. Only
    /// subtracts.
    pub fn advance(&mut self, now: u64);
    /// Chooses who runs now. If the current Thread has used up its turn, it goes
    /// to the back of its queue first.
    pub fn schedule(&mut self) -> Option<PhysAddr>;
}

// kcore::calls
/// Carries out a call. Reads its number and arguments from the saved registers of
/// the current Thread, but does not store the result. `handle` uses the same code
/// with registers that it has read before it stored the result 0.
pub fn call(core: &mut Core, budget: &mut Budget) -> Outcome;
```

`calls::handle` stores the result 0 before a call and an error after it, as in M3. A Thread that waits finds its final result there when it is woken. If `call` fails at once with `NoReply`, the caller is still current, and `handle` stores the error.

| File | Holds |
|---|---|
| `message.rs` | The new fields, the rings, `end_wait`, `make_ready`, and the states of a Reply. Free functions on `Window` and `Watched`, like `container.rs` |
| `ops.rs` or a second `impl Core` in `message.rs` | `deliver` and the calls, because they need `find_for` and `copy` |
| `thread.rs` | As before, with the new states |
| `container.rs` | Also dying Endpoints and Notifications |

