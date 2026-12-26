# Threads

A Thread runs code. This page says when it runs, and what stops it.

**Not done:** the registers of AMX, for multiplying matrices, those of APX, and protection keys are not available. Using them is fault 6. No call reads the registers of a Thread, or sets all of them.

## States

| State | Meaning | How it is left |
|---|---|---|
| Stopped | It does not run. Every new Thread starts here | `start` |
| Ready | It waits for its turn, in the queue of its priority | It is chosen, stopped, or dies |
| Running | It has the processor. At most one Thread is in this state | Another is chosen, it waits, it stops, or it dies |
| Waiting | It waits for a [message, an answer or a signal](messages.md) | That arrives, the wait is cancelled, it is stopped, or it dies |

## Priorities

A Thread has a priority from 0 to 63. A new Thread has 0. **The kernel always runs a Thread that is [covered](processor-time.md#who-runs) by a share of the time if there is one, and among those one with the highest priority.** Without a covered one, it chooses among all others in the same way. Within one priority, they take turns:

- A **turn** is 10 ms of processor time, including the time that the kernel spends on the Thread's calls. If a call lets another Thread run, the kernel's last steps count for that one. The short time that the kernel needs for an interrupt counts for the Thread that was interrupted. When it is used up, the Thread goes to the back of its queue and gets a new turn.
- `yield` does the same at once.
- When a [better](processor-time.md#who-runs) Thread is Ready, for example one with a higher priority, it runs immediately. The Thread it displaces goes to the *front* of its queue and keeps the rest of its turn.
- `start` puts a Thread at the back of its queue, with a new turn. If it uses no share, it gets [the caller's own one](processor-time.md#shares). A Thread that is started by an [untrusted](untrusted-programs.md) one is untrusted too.
- A Thread that stops waiting goes to the front of its queue and keeps the rest of its turn. Its turn does not get longer by waiting. If nothing is left of it, the Thread goes to the back with a new turn.

The kernel counts the time for each Thread. With a common clock tick instead, a Thread that yields shortly before each tick could take nearly all the time.

A Thread with a high priority that never stops keeps all lower ones from running, until its share is used up. If no Thread uses a share, it does so for ever. That is why **a Thread cannot give any Thread a higher priority than its own.** A capability for a Thread is still powerful: its holder can start, stop and redirect it, whatever its priority.

## Faults

If a Thread does something the processor refuses, such as reading an address that is not mapped, the kernel sends a [message](messages.md#faults) to the Endpoint in slot 3 of the Thread. Without one, it stops the Thread. The same goes for a debug exception, which a program can cause on purpose. A hardware error is nobody's fault, so the kernel reports it and stops the computer. If the Thread has no such Endpoint at that moment, the kernel also describes the fault in one line on the serial port. So whoever can make Threads can write such lines, also without a capability for Ports. All other Threads keep running. A stopped Thread can be given new registers and started again.

If no Thread is Ready or Running, the kernel empties [dying objects](objects.md#who-empties-a-dying-object), because that can wake a Thread. If there is none left and still no Thread is Ready, it waits for an interrupt, because its [signal](devices.md#interrupts) can wake a Thread. The [timer](devices.md#the-timer) counts only while a time is running that somebody has asked for. If no interrupt is connected either, nothing can ever happen again. The kernel reports this and stops the computer.

## Floating point and vector registers

Every Thread has its own values in these registers. A turn, a call, a message or a fault does not change them, and a message does not carry them.

**Whenever a program runs, the registers hold the values of its own Thread.** Those of another are never left there, not even blocked, because some processors let a program guess blocked values.

One thing can change: the processor's record of the last x87 instruction, which is its address, its opcode and the address of its data. It can become 0 whenever the kernel runs, because processors of AMD do not always save it. It never shows an instruction of another Thread.

What a Thread can use depends on the processor and on the size of the Thread, which is chosen when it is [made](syscalls.md#retype) and never changes:

| Thread | Registers |
|---|---|
| 2,048 bytes | x87, MMX and SSE. Also AVX and AVX2 if the processor has them |
| 4,096 bytes | The same, and AVX-512. Only on a processor that has it |

The kernel does not tell a program what it can use. The program asks the processor, as on other systems:

1. `cpuid` leaf 1 says in bit 27 of `ecx`, called `OSXSAVE`, whether the instruction `xgetbv` exists. If not, there is only x87, MMX and SSE.
2. `xgetbv` with `ecx` 0 says which registers the kernel saves **for this Thread.** It returns 7 for AVX, or `0xe7` for AVX-512 too.
3. `cpuid` also says which instructions the processor has for these registers. AVX2 and each part of AVX-512 have bits of their own.

If `xgetbv` does not show the registers of an instruction, using it is fault 6, "invalid instruction".

**The answer can differ between two Threads of one program.** A library that asks only once is right for all of them only if they have the same size.

Mistakes in floating-point calculations are no faults at first: the result is infinity or "not a number". A program can ask for faults instead:

- SSE, AVX and AVX-512 then cause fault 19, at the instruction that made the mistake.
- x87 causes fault 16, but only right before the next x87 or MMX instruction that waits for it, or `fwait`. Word 4 of the message is the address of that later one. Some instructions do not wait, such as `fnstsw` and `fnclex`. Until then, the fault belongs to the Thread like its registers: turns and calls do not lose it, and no other Thread gets it.

If a handler answers one of these with the label 0, the same fault comes again, because the kernel has changed nothing.

### The bases of `fs` and `gs`

An access such as `fs:8` goes to the address 8 bytes after the base of `fs`. C libraries let this base point to the data that belongs to one Thread. Every Thread has its own two bases, which the kernel keeps like its other registers.

A program sets and reads them with the instructions `wrfsbase`, `wrgsbase`, `rdfsbase` and `rdgsbase`, without a call. If bits 47 to 63 of a new base are not all equal, that is fault 13, and the base stays as it was. On processors that can use addresses of 57 bits, only the bits 56 to 63 must be equal. `cpuid` shows that in bit 16 of `ecx`, for leaf 7 with `ecx` 0. The kernel does not use such long addresses, so using such a base is fault 13. Every other base is accepted, also an address of the kernel. Using that one is then a page fault.

`cpuid` says whether the processor has these instructions: in bit 0 of `ebx` for leaf 7 with `ecx` 0, if leaf 0 returns at least 7 in `eax`. Without them, using one is fault 6, and both bases are always 0.

**A program should not put a number into `fs` or `gs` itself.** That can change the base: on some processors to 0, on others not at all. The kernel clears both registers whenever it returns, and the bases stay as they were all the same.

### Example

A program adds eight pairs of numbers at once with AVX2. It has made two Threads, A with size 11 and B with size 12, on a processor with AVX-512. Both were prepared with `set_registers`, have the same priority, and are the only ones that run.

| Event | What happens |
|---|---|
| A executes `xgetbv` | It returns 7, so A can use AVX2 and not AVX-512 |
| A puts numbers into `ymm0`, and its turn ends | A keeps them |
| B executes `xgetbv` | It returns `0xe7` |
| B looks at `ymm0`, which it has never used | It is 0 |
| B fills `zmm0`, and calls `yield` | B keeps it, and A finds its own `ymm0` again |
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
