# Threads

A Thread runs code. This page says when it runs, and what stops it.

**Not done:** waiting for messages, and telling another program about a fault. M4 adds both. Floating point is not available.

## States

| State | Meaning | How it is left |
|---|---|---|
| Stopped | It does not run. Every new Thread starts here | `start` |
| Ready | It waits for its turn, in the queue of its priority | It is chosen, stopped, or dies |
| Running | It has the processor. At most one Thread is in this state | Another is chosen, it stops, or it dies |

## Priorities

A Thread has a priority from 0 to 63. A new Thread has 0. **The kernel always runs a Thread with the highest priority among those that are Ready or Running.** Within one priority, they take turns:

- A timer fires every 10 ms. The Running Thread then goes to the back of its queue.
- `yield` does the same at once.
- When a Thread with a higher priority becomes Ready, it runs immediately. The Thread it interrupts goes to the *front* of its queue, because its turn is not over.

A Thread with a high priority that never stops keeps all lower ones from running. That is why **a Thread cannot give any Thread a higher priority than its own.** A capability for a Thread is still powerful: its holder can start, stop and redirect it, whatever its priority.

## Faults

If a Thread does something the processor refuses, such as reading an address that is not mapped, the kernel stops that Thread. Debug builds also describe the fault on the serial port. All others keep running. A stopped Thread can be given new registers and started again.

If no Thread is Ready or Running, nothing can ever happen again, because nothing can wake one up before M4 and M5. The kernel reports this and stops the computer.

## Losing its CapTable or address space

A Thread needs a CapTable and an AddressSpace to be started. Its capabilities for them can disappear later, for example when another program revokes the originals.

- Without a CapTable, its calls fail with `EmptySlot`.
- Without an AddressSpace, its next instruction is a fault, which stops it.

## Example

Three Threads: A and B with priority 5, C with priority 9. A runs, B is Ready, C is Stopped. The queue of priority 5 is `[B]`.

| Event | Running | Queue of priority 5 |
|---|---|---|
| The timer fires | B | `[A]` |
| B starts C | C | `[B, A]` |
| The timer fires | C, the only one of its priority | `[B, A]` |
| C stops itself | B | `[A]` |
| B yields | A | `[B]` |
