# Messages, signals and faults

Threads talk to each other through three objects. An **Endpoint** passes messages, a **Reply** brings back the answer to one message, and a **Notification** collects signals. The kernel also uses messages to report faults.

**Not done:** sending without waiting, and time limits. A Thread that sends to a server that never answers waits for ever.

## A message

A message is a **label** and four **words**, all numbers of 64 bits. What they mean is up to the programs. It can also carry one capability. Larger data goes through shared Pages.

All four words always pass, so a program should set those it does not use to 0. Otherwise it gives away what the registers held before.

The receiver also gets the **badge** of the capability that the sender used. A program cannot choose or fake it, so a server knows who is asking.

## Endpoints

A message passes directly from one Thread to another. The kernel does not store messages, so whoever comes first waits:

- `send` and `call` wait until a Thread receives.
- `recv` waits until a Thread sends.

Several Threads can wait at one Endpoint, all as senders or all as receivers. They are served in the order in which they came, whatever their priority.

After `send`, the sender continues as soon as somebody has received the message. After `call`, it goes on waiting until somebody answers.

## Answers

A server passes a Reply to `recv`. If the message came from a `call`, the kernel connects the Reply to the caller. The server answers with `reply`, which wakes the caller and frees the Reply for the next message.

- A server with several Replies can answer in any order, and receive more messages in between.
- A Reply is connected to at most one Thread. `recv` refuses one that is still connected to a caller.
- The capability for the Reply is the permission to answer. The server can move it to another Thread, which then answers. A *copy* stays valid for later messages too, so the server must revoke it before it uses the Reply again.
- If a Reply dies, its caller gets the error `NoReply`.
- If the Endpoint dies through which a caller has sent its message, the caller gets `NoReply` too, also if the Reply lives on. The Reply is then free, as after an answer. So no caller waits for a server whose Endpoint is gone, whoever has the Reply.
- If a Reply dies while a Thread waits to receive with it, that Thread goes on waiting without a Reply.
- A server can receive without a Reply. A caller then gets `NoReply` at once, although the message has arrived.

## Sending a capability

The sender names a slot of its own, the receiver names an empty slot where it wants the capability. The kernel puts a copy there, as `copy` does. The copy is a child of the sender's capability, so the sender can revoke it.

- The sender's capability for the Endpoint needs the Extra right. A `reply` needs no right.
- What cannot be copied cannot be sent: Untypeds and PageTables.
- If the receiver named no slot, or one that is not empty, the message arrives without the capability. The receiver learns whether one arrived. The sender does not.
- A capability that arrives can be of any kind, and the receiver is not told which. It should use it only in a call that checks the kind.
- The kernel looks at both slots when the message passes. If the sender's slot has changed while it waited, that counts, as if it had sent later.

## Signals

A Notification holds 64 bits, all 0 at first. It never makes a sender wait.

- `signal` sets the bits of the badge of the capability used. A capability without a badge sets bit 0.
- `wait` returns all bits that are set and clears them. If none is set, it waits for the next `signal`.
- If several Threads wait, one `signal` wakes the one that came first. It gets all the bits.

Giving each source a badge with one bit of its own tells the receiver which sources have signalled, but not how often.

## Waiting for a message or a signal

A server often waits for two things: requests from its clients, and signals, for example from its device. So `recv` and `reply_recv` can name a Notification besides the Endpoint. The call then returns for whichever comes first, a message *or* a signal, and says which one it was.

- If bits are set already, and all [checks](syscalls.md#send-call-and-recv) succeed, the call takes them all, clears them and returns at once, also if a message is waiting. So clients that send all the time cannot hide an interrupt. The message waits for the next `recv`.
- Otherwise it takes the first message, or waits.
- While the Thread waits, it is in the queue of the Endpoint, and the Notification is **used** by it. The next `signal` or interrupt there wakes the Thread, which leaves the queue. It gets the bits, and the Notification stays clear.
- A signal does not touch the Reply. It is as free afterwards as before.
- The receiver gets all bits, whatever badge its own capability for the Notification has.
- When a message comes, the Notification is free again. Later signals set its bits, and the next `recv` finds them.

**One receiver for each Notification.** `recv` and `reply_recv` fail with `NotificationInUse` if another Thread uses the Notification in this way or waits there in `wait`. `wait` fails in the same way while a receiver uses it. If bits are set, nobody does either, so no call fails for this reason then.

**If the Notification dies** while a Thread uses it, the Thread goes on waiting, for messages alone. This is the same as for a Reply. Revoking the capability that the Thread has named changes nothing as long as the Notification lives: the Thread can still get one signal.

## Faults

A Thread can have an Endpoint for its faults, in its slot 3. If the Thread causes a fault, the kernel sends a message there for it, as if the Thread had used `call`:

| Part | Holds |
|---|---|
| Badge | That of the capability in slot 3. The handler gives each Thread its own |
| Label | `0xfa17`, the number for faults |
| Word 1 | The number of the fault, as the processor defines it. 14 is a page fault |
| Word 2 | For a page fault, the address that the Thread wanted to use. Otherwise 0 |
| Word 3 | The error code of the processor, or 0 |
| Word 4 | The address where the Thread would continue. For most faults, that is the instruction that caused it |

The Thread waits for the answer. **If its label is 0, the Thread continues at that address with the registers it had.** So a handler can map the missing Page and let it try again. With any other label, it is Stopped. The handler should set the words of the answer to 0, because they may get a meaning later.

If slot 3 holds no Endpoint with the Write right, the Thread is Stopped, and nobody is told. It is also Stopped if the Endpoint or the Reply dies before the answer, or if the handler receives without a Reply. For the Endpoint, it does not matter whether the message has arrived already.

What a jump to an address that no program can have causes depends on the address:

| Bits 47 to 63 of the address | Fault | Word 4 |
|---|---|---|
| All equal | 14 | The address that the Thread has jumped to |
| Not all equal | 13 | The address of the jump. In QEMU without hardware virtualisation, the one that the Thread has jumped to |

If word 4 is the address of the jump and the Thread continues, it jumps again, and the same fault comes again. If it is the other one, the Thread continues at `0x7fff_ffff_f000`, where nothing can be mapped. So it causes a page fault there.

Some faults, such as breakpoints and single steps, happen *after* an instruction. Word 4 is then the address of the next one. In every case it is where the Thread continues.

Other programs can send a message with the label `0xfa17` too. A handler must use the badge to tell them apart, and give the capabilities with fault badges to nobody.

## When waiting ends early

| What happens | A Thread that waits in a call | A Thread that waits because of a fault |
|---|---|---|
| The Endpoint or Notification dies while the Thread is in its queue | The call returns `Cancelled`: nothing was received | It is Stopped |
| The Thread waits for an answer, and the Reply dies, or the Endpoint through which the message came | The call returns `NoReply`: the message has arrived, but no answer will come | It is Stopped |
| Another Thread stops it | It is Stopped. The call returns `Cancelled` or `NoReply`, as above, once it is started again | It is Stopped |
| Another Thread destroys it | It is gone | It is gone |

A Thread that waits in `recv` or `reply_recv` is in the queue of the Endpoint. So the first row is about that Endpoint, and not about a Notification that the call has named too. However the wait ends, that Notification is free at once, also if the Thread is destroyed and the kernel has not emptied it yet. Until the kernel has ended the wait at a dying Endpoint, the Thread still uses the Notification: a signal wakes it as usual, and others get `NotificationInUse`.

Apart from the result of the call, no register changes. After a fault, none does.

The kernel empties [dying objects](objects.md#when-an-object-dies) bit by bit, so the waiting Threads can get their error later than the object dies. Until then, whoever has the Reply can still answer a caller of a dying Endpoint. If the Endpoint and the Reply both die, the caller gets the same error, whichever dies first. A Reply or an Endpoint whose last capability is in a dying CapTable has to wait for that table.

Deleting or revoking one capability for an Endpoint does not end the wait of a Thread that used it, as long as the Endpoint lives. **So a message with an old badge can still arrive after the capability with it is gone.** A server should never use a badge twice. For Notifications that is not possible, because each bit is a badge. There, the receiver can signal the bit itself and call `wait` to clear what is left of an old source.

**The same goes for receivers.** A Thread that waits in `recv` still gets the next message after its capability has been revoked, and can answer it. To take that power away, stop or destroy the Thread, or destroy the Endpoint.

**Taking a service down:** while any capability for an Endpoint exists, also that of a client, Threads can wait there. Destroying the server's Thread does not end that. To wake all clients, revoke the Untyped from which the Endpoint was made. That also wakes those that wait for an answer, even if the server has received their messages with a Reply that belongs to another program.

## Who runs next

A Thread that is woken goes to the front of the queue of its priority and keeps the rest of its turn. If nothing is left of its turn, it goes to the back with a new one. So if a client calls a server, the server runs next, unless a Thread with a higher priority is Ready. If the woken Thread has a higher priority than the one that woke it, it runs at once. If `reply_recv` answers a client and returns a signal, the server goes on, unless the client has a higher priority.

A server should have a higher priority than its clients. Otherwise a client with a higher one, which never waits, can keep the server from answering others. The other way round, the time a server spends on a client counts for the server. So a client with a low priority can use up time at a high one.

## Advice for servers

- Never give clients the Read right. Whoever has it can take the messages of others and answer them. Extra is needed only by clients that send capabilities.
- Do not read a Page that a client has sent or still controls. The client can revoke it at any moment, and the server then has a fault. Provide the shared Pages instead.

## Example

A client asks a server to add two numbers. The server has the Endpoint in slot 10 and an unused Reply in slot 11. The client has a capability for the same Endpoint in its slot 7, with the Write right and badge 42.

| Step | Client | Server |
|---|---|---|
| 1 | | `recv(0:10, reply 0:11)`: waits |
| 2 | `call(0:7, label 1, words 20, 22)`: waits | Wakes with badge 42, label 1, words 20 and 22. Slot 11 is connected to the client |
| 3 | | `reply_recv(0:10, reply 0:11, label 0, word 42)`: answers and waits for the next message |
| 4 | Continues with label 0 and word 42 | |

If somebody revokes the Untyped of the Reply or that of the Endpoint between steps 2 and 3, the client's `call` returns `NoReply`. In the second case, slot 11 still holds the Reply, and `reply(0:11)` fails with `NoCaller`.

Now the server also drives a device. Its interrupt is connected with a Notification in slot 12, with badge 1. The server names slot 12 in every `recv` and `reply_recv`:

| Step | Client | Server |
|---|---|---|
| 1 | | `recv(0:10, reply 0:11, notification 0:12)`: waits |
| 2 | | The device interrupts. The call returns a signal with the bits 1. Slot 11 is still free |
| 3 | `call(0:7, label 1, words 20, 22)`: waits | Serves the device, and calls `acknowledge` |
| 4 | | `recv(0:10, reply 0:11, notification 0:12)`: returns the message at once |
