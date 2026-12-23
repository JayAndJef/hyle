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

- A **turn** is 10 ms of processor time, including the time that the kernel spends on the Thread's calls. When it is used up, the Thread goes to the back of its queue and gets a new turn.
- `yield` does the same at once.
- When a Thread with a higher priority is Ready, it runs immediately. The Thread it displaces goes to the *front* of its queue and keeps the rest of its turn.
- `start` puts a Thread at the back of its queue, with a new turn.

The kernel counts the time for each Thread. With a common clock tick instead, a Thread that yields shortly before each tick could take nearly all the time.

A Thread with a high priority that never stops keeps all lower ones from running. That is why **a Thread cannot give any Thread a higher priority than its own.** A capability for a Thread is still powerful: its holder can start, stop and redirect it, whatever its priority.

## Faults

If a Thread does something the processor refuses, such as reading an address that is not mapped, the kernel stops that Thread. The same goes for a debug exception, which a program can cause on purpose. A hardware error is nobody's fault, so the kernel reports it and stops the computer. Debug builds also describe the fault on the serial port. All others keep running. A stopped Thread can be given new registers and started again.

If no Thread is Ready or Running, nothing can ever happen again, because nothing can wake one up before M4 and M5. The kernel reports this and stops the computer.

## Losing its CapTable or address space

A Thread needs a CapTable and an AddressSpace to be started. Its capabilities for them can disappear later, for example when another program revokes the originals.

- Without a CapTable, calls that name a slot fail with `EmptySlot`.
- Without an AddressSpace, its next instruction is a fault, which stops it.

## Example

Three Threads: A and B with priority 5, C with priority 9. A runs, B is Ready, C is Stopped. The queue of priority 5 is `[B]`.

| Event | Running | Queue of priority 5 |
|---|---|---|
| A has used up its turn | B | `[A]` |
| B starts C | C | `[B, A]` |
| C has used up its turn | C, the only one of its priority | `[B, A]` |
| C stops itself | B, for the rest of its turn | `[A]` |
| B yields | A | `[B]` |
