# Untrusted programs

A processor guesses what a program will do next, and works ahead. If the guess was wrong, it undoes the results, but not the traces in its caches. A program can measure these traces. In this way, it can learn something about memory that it cannot read, such as a password in another program or in the kernel.

The kernel can make the processor forget what it has learned, but that takes time. So it does this only for programs that somebody has marked as **untrusted.** All others need none of these steps. They pay only for a short check in each entry into the kernel. And they are slower for a moment after an untrusted one has run, because the processor has forgotten what it learned from them too.

**Not done:**

- Nobody can test that nothing leaks. The tests show only that the processor forgets at the right moments. Without hardware virtualisation, they show only that untrusted programs are refused.
- **The processor does not forget its guesses about whether a conditional jump is taken,** and those about loads and stores. An untrusted program can influence them in the kernel and in other programs, and can learn from them which way a program has gone.
- **The kernel's own checks can be guessed wrongly.** Only numbers that choose a place in a table are limited in a guess too. Other checks, such as the kind of a capability, are not. So a leak from the kernel's RAM is harder, but not ruled out.
- **The number of a call can still be used in a wrong guess,** but only up to 33 places beside a table of the kernel. A program can choose there among constants of the kernel, and never what is in them.
- The caches keep their content. A program can still measure which parts of them others have used.
- Some processors of Intel can show a program random numbers that another one has got from the instruction `rdrand` (SRBDS). The kernel does not check whether the microcode prevents that.
- **The mark takes no permissions away.** An untrusted program can read and change all files that its creator lets it use. For a program that the shell starts, that is all of `/home`.
- Programs without a mark are not protected from each other. They have to trust each other, as they do for example when one is the other's server.
- **A server is not protected from what is in a message.** If it uses a number from a client to look something up, the processor can guess wrongly inside the server itself.
- All this assumes that only one processor runs, and that its second hardware thread sleeps, as today.
- Nothing protects parts of one program from each other, as a browser would need it.
- On a processor with the flaw Meltdown, a program can read all RAM. The kernel does not hide its RAM from programs, so it accepts no untrusted ones there.

## The mark

The mark belongs to a [Thread](threads.md). [`distrust`](syscalls.md#distrust) sets it, while the Thread is Stopped. **Nothing takes it away** as long as the Thread exists.

A new Thread has no mark, and neither has that of the first program. If a marked Thread starts a Stopped one, or [attaches](syscalls.md#attach) something to one in any state, that one is marked too. **Whoever starts a Thread that an untrusted program has prepared,** or that shares memory with one that both can run, must mark it first. The root program does that.

A mark changes nothing else: not what the program can do, not its priority, and not its [share](processor-time.md) of the time. What the kernel does for the mark counts as time of the Thread that runs.

## What the kernel does

| When | What the processor forgets |
|---|---|
| A marked Thread has entered the kernel, by a call, a fault or an interrupt | All guesses about where returns lead, and jumps to an address from a register or from memory. This happens before the kernel's first jump of these kinds |
| A marked Thread is about to run, and another Thread has run since it last did, or it has never run | The same |
| Right before each return to a marked Thread | What is left in the processor's buffers, if this processor could show it to a program |

The **buffers** are small stores inside the processor for data on its way to and from RAM.

So three ways are closed:

- **An untrusted program cannot choose where the jumps and returns of another one lead,** not even in a guess, because what it has taught the processor is gone when that one runs.
- **It cannot choose that for the kernel either,** which can reach all RAM.
- **It finds nothing** that the kernel or another program has left in the buffers.

It does not matter whether the processor has slept in between, or whether the other program still exists.

A Thread can run without a mark first, and get one later. What it has taught the processor until then counts as that of a Thread without a mark.

**Example:** program 20 is marked, and the file server is not.

| Step | What the kernel does |
|---|---|
| 20 calls the file server | Forgets the guesses, and handles the call |
| The file server runs and answers | Nothing |
| 20 goes on | Forgets the guesses again, because the file server has run. Clears the buffers |

The same request from a program without a mark needs none of this. If a call returns to the same program at once, the second step is left out too. The guesses that the kernel has learned in this call stay.

## Always on

These protections cost little, so they are on for all programs, if the processor has them:

- The kernel cannot run a program's code (SMEP), and cannot read a program's memory by accident (SMAP).
- Guesses that a program has learned do not count for the kernel's jumps to an address in a register (automatic IBRS of AMD, enhanced IBRS of Intel). This does not cover its returns. On Intel, a program can still influence which of the kernel's own guesses is used (BHI). For untrusted programs, the forgetting at entry covers both.
- If a program names a slot, a share, an interrupt or a device that does not exist, the processor does not look behind the end of the kernel's table, not even in a guess.
- When the kernel is entered, it saves the general registers of the program and clears them. The vector registers and the bases of `fs` and `gs` keep their values, but the kernel does not compute with them.

## If the processor cannot do this

The boot information says in [`protection`](abi.md#boot-information) whether the kernel can protect others from untrusted programs. It cannot in these cases, and the first one that applies is the reason:

| Case | Reason in the line at boot |
|---|---|
| The maker is not AMD or Intel, or the kernel does not know this family of processors. It knows 17h, 19h and 1Ah of AMD, and 6 of Intel | `unknown processor` |
| It is one of AMD's family 17h, such as Zen 1 and 2. They have flaws that need settings of their own, which the kernel does not make yet. Or it is a virtual one of AMD that does not say that the instruction `lfence` waits for all before it, and the kernel cannot set that there. Or it is one of Intel on which the firmware has switched off a protection that it needs | `the processor needs settings that Hyle does not know` |
| It has the flaw Meltdown | `the processor has the flaw Meltdown` |
| It lacks SMEP | `the processor has no SMEP` |
| It cannot forget its guesses (IBPB) | `the processor cannot forget its guesses` |
| It has a flaw that needs newer microcode, and does not have that | `the processor needs newer microcode` |

`kcore` decides this from what the processor says about itself. If it does not say that it is free of a flaw, it counts as having it. Meltdown is the exception on AMD: AMD says that none of its processors has it, and they do not report that. AMD's Zen 3 and 4 do not say which protection their microcode has, so `kcore` has a list of versions for them. A model that is not in the list counts as one that needs newer microcode. **On Intel, some missing updates cannot be detected.** So the firmware should be up to date.

Then `distrust` fails with `NoProtection`, and whoever wants to start an untrusted program must not start it. In a virtual computer, the kernel believes what that one says about its processor. If that is wrong, the protection does not hold. Nothing here protects from the host or from its other virtual computers.

The kernel [writes one line](kernel-text.md) at boot:

- `hyle: untrusted programs are kept apart, and buffers are cleared`
- `hyle: untrusted programs are kept apart, and buffers need no clearing`
- `hyle: no protection from untrusted programs: ` and the reason

## Who is untrusted

The kernel and [the root program](process-server.md#mark_untrusted) decide nothing about that. **The [shell](shell.md#commands) marks every program whose file is not in `/bin` or `/usr`,** and so does the library of [Unix programs](unix.md#programs). What is in these two comes from the same image as the kernel, and only `init` can change it. `/home` and `/tmp` can hold anything.

All that an untrusted program starts is untrusted as well, also a tool from `/bin`. A program that [replaces itself](copies.md#what-become-does) by an untrusted file gets the mark too, and never loses it again. What it has started before goes on without a mark.
