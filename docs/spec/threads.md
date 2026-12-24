# Threads

A Thread runs code. This page says when it runs, and what stops it.

**Not done:** the registers of AMX, for multiplying matrices, are not available. No call reads the registers of a Thread, or sets all of them.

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

If a Thread does something the processor refuses, such as reading an address that is not mapped, the kernel sends a [message](messages.md#faults) to the Endpoint in slot 3 of the Thread. Without one, it stops the Thread. The same goes for a debug exception, which a program can cause on purpose. A hardware error is nobody's fault, so the kernel reports it and stops the computer. If nobody is told about a fault, the kernel describes it on the serial port. All other Threads keep running. A stopped Thread can be given new registers and started again.

If no Thread is Ready or Running, the kernel empties [dying objects](objects.md#who-empties-a-dying-object), because that can wake a Thread. If there is none left and still no Thread is Ready, it waits for an interrupt, because its [signal](devices.md#interrupts) can wake a Thread. If no interrupt is connected either, nothing can ever happen again. The kernel reports this and stops the computer.

## Floating point and vector registers

Every Thread has its own values in these registers. A turn, a call, a message or a fault does not change them, and no Thread ever sees those of another. A message does not carry them.

What a Thread can use depends on the processor and on the size of the Thread, which is chosen when it is [made](syscalls.md#retype) and never changes:

| Thread | Registers |
|---|---|
| 2,048 bytes | x87, MMX and SSE. Also AVX and AVX2 if the processor has them |
| 4,096 bytes | The same, and AVX-512. Only on a processor that has it |

The kernel does not tell a program what it can use. The program asks the processor, as on other systems:

1. `cpuid` says what the processor has. Its bit `OSXSAVE` is 1 if the instruction `xgetbv` exists. Without it, there is only x87, MMX and SSE.
2. `xgetbv` with `ecx` 0 says which registers the kernel saves **for this Thread**: bits 1 and 2 for AVX, and also bits 5 to 7 for AVX-512.

A Thread that uses AVX without step 2, or AVX-512 although it is too small, causes fault 6, "invalid instruction".

Mistakes in calculations are no faults at first: the result is infinity or "not a number". A program can ask for faults instead. SSE and AVX then cause fault 19, and x87 fault 16. The x87 one comes only with the *next* x87 instruction.

### The bases of `fs` and `gs`

An access such as `fs:8` goes to the address 8 bytes after the base of `fs`. C libraries let this base point to the data that belongs to one Thread. Every Thread has its own two bases, which the kernel keeps like its other registers.

A program sets and reads them with the instructions `wrfsbase`, `wrgsbase`, `rdfsbase` and `rdgsbase`, without a call. A base that is no possible address is fault 13. If the processor lacks these instructions, using them is fault 6, and both bases are always 0. `cpuid` leaf 7 says whether it has them, in bit 0 of `ebx`.

Putting a number into `fs` or `gs` itself is useless, because the kernel clears both whenever it returns.

### Example

A program adds eight pairs of numbers at once with AVX2. It has made two Threads, A with size 11 and B with size 12, on a processor with AVX-512.

| Event | What happens |
|---|---|
| A calls `xgetbv` | Bits 0 to 2 are 1, so A can use AVX2, and bits 5 to 7 are 0 |
| A puts numbers into `ymm0`, and its turn ends | The kernel saves them in A |
| B calls `xgetbv` | Bits 5 to 7 are 1 as well |
| B looks at `ymm0`, which it has never used | It is 0 |
| B fills `zmm0`, and calls `yield` | The kernel saves it in B, and gives A its own `ymm0` back |
| A uses `zmm0` | Fault 6. B is not affected |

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
