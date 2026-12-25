# Threads

A Thread runs code. This page says when it runs, and what stops it.

**Not done:** floating point is not available.

## States

| State | Meaning | How it is left |
|---|---|---|
| Stopped | It does not run. Every new Thread starts here | `start` |
| Ready | It waits for its turn, in the queue of its priority | It is chosen, stopped, or dies |
| Running | It has the processor. At most one Thread is in this state | Another is chosen, it waits, it stops, or it dies |
| Waiting | It waits for a [message, an answer or a signal](messages.md) | That arrives, the wait is cancelled, it is stopped, or it dies |

## Priorities

A Thread has a priority from 0 to 63. A new Thread has 0. **The kernel always runs a Thread with the highest priority among those that are Ready or Running.** Within one priority, they take turns:

- A **turn** is 10 ms of processor time, including the time that the kernel spends on the Thread's calls. If a call lets another Thread run, the kernel's last steps count for that one. The short time that the kernel needs for an interrupt counts for the Thread that was interrupted. When it is used up, the Thread goes to the back of its queue and gets a new turn.
- `yield` does the same at once.
- When a Thread with a higher priority is Ready, it runs immediately. The Thread it displaces goes to the *front* of its queue and keeps the rest of its turn.
- `start` puts a Thread at the back of its queue, with a new turn.
- A Thread that stops waiting goes to the front of its queue and keeps the rest of its turn. Its turn does not get longer by waiting. If nothing is left of it, the Thread goes to the back with a new turn.

The kernel counts the time for each Thread. With a common clock tick instead, a Thread that yields shortly before each tick could take nearly all the time.

A Thread with a high priority that never stops keeps all lower ones from running. That is why **a Thread cannot give any Thread a higher priority than its own.** A capability for a Thread is still powerful: its holder can start, stop and redirect it, whatever its priority.

## Faults

If a Thread does something the processor refuses, such as reading an address that is not mapped, the kernel sends a [message](messages.md#faults) to the Endpoint in slot 3 of the Thread. Without one, it stops the Thread. The same goes for a debug exception, which a program can cause on purpose. A hardware error is nobody's fault, so the kernel reports it and stops the computer. If the Thread has no such Endpoint at that moment, the kernel also describes the fault in one line on the serial port. So whoever can make Threads can write such lines, also without a capability for Ports. All other Threads keep running. A stopped Thread can be given new registers and started again.

If no Thread is Ready or Running, the kernel empties [dying objects](objects.md#who-empties-a-dying-object), because that can wake a Thread. If there is none left and still no Thread is Ready, it waits for an interrupt, because its [signal](devices.md#interrupts) can wake a Thread. If no interrupt is connected either, nothing can ever happen again. The kernel reports this and stops the computer.

## Losing its CapTable or address space

A Thread needs a CapTable and an AddressSpace to be started. Its capabilities for them can disappear later, for example when another program revokes the originals.

- Without a CapTable, calls that name a slot fail with `EmptySlot`.
- Without an AddressSpace, its next instruction is a fault.

## Example

Three Threads: A and B with priority 5, C with priority 9. A runs, B is Ready, C is Stopped. The queue of priority 5 is `[B]`.

| Event | Running | Queue of priority 5 |
|---|---|---|
| A has used up its turn | B | `[A]` |
| B starts C | C | `[B, A]` |
| C has used up its turn | C, the only one of its priority | `[B, A]` |
| C stops itself | B, for the rest of its turn | `[A]` |
| B yields | A | `[B]` |
