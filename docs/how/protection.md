# What protects what

Every program can have mistakes, and some programs may be hostile. This page says how far the damage goes.

There are four ways to reach what belongs to others. In the picture, each arrow is one of them, and leads to whoever stops it.

```mermaid
flowchart LR
    program["Any program"] -->|"uses an address"| tables["Tables of the processor<br/>only its own Pages"]:::device
    program -->|"asks others"| kernel["The kernel<br/>only with a capability"]:::kernel
    untrusted["A program that is<br/>not from /bin"]:::untrusted -->|"watches how the<br/>processor guesses"| forget["The processor<br/>has forgotten"]:::device
    disk["The disk"]:::device -->|"writes into RAM"| iommu["The IOMMU<br/>only Pages of its driver"]:::device
```

- **Tables of the processor.** Each program has addresses of its own. An address that does not belong to it ends the program. Linux does the same.
- **The kernel.** Without a [capability](permissions.md), a program can ask nobody.
- **Forgetting.** A processor guesses what comes next, and a program can measure traces of that. Attacks such as Spectre read the memory of others in this way. So the kernel makes the processor forget its guesses around programs that are **untrusted.** These are all whose file is not in `/bin`.
- **The IOMMU.** A disk writes into RAM by itself, wherever its driver says. The IOMMU is a part of the computer that checks these addresses, as the tables do for programs.

## What a mistake can harm

| Mistake in | Harms at most |
|---|---|
| A tool | The files in `/home`, and its own terminal |
| A shell | The same, and the tools that it has started. It may also restart the computer |
| `terminal/1` | The text of this terminal. Its shell starts again |
| `screen`, `keyboard` | What everybody sees or types. `keyboard` could also restart the computer |
| `pipes`, `clock`, `log` | Only their own work, such as the bytes in all pipes |
| `power`, `pci` | The computer can restart, or devices can stop |
| `files` | All files. The shells start again after a crash |
| `disk`, with an IOMMU | What is on the disk. In RAM, only its own Pages |
| `disk`, without one | Everything, also the kernel |
| `init` | Everything, because it hands out the devices |
| The root program, the kernel | Everything |

On Linux, nearly all drivers and file systems belong to the last row. Here, that row is short, and the kernel is small.

## Example

The driver `disk` has a mistake, and tells the disk to write to a wrong address, `0x1000_1000`.

- **With an IOMMU,** nothing is written. The kernel prints `blocked: device 00:03.0 access 0x10001000`.
- **Without one,** the disk writes there. This can be the memory of any program. `init` writes a warning about that to the log at the start.

`cargo xtask run` has an IOMMU, unless you add `--iommu none`.

## What stays open

- **An untrusted program can still delete your files.** The mark is only against spying. The shell lets each tool use all of `/home`.
- **Not all traces are gone.** For example, a program can still measure which parts of the cache others have used.
- **Programs from `/bin` are not protected from the spying of each other.**
- **Only some processors** can forget well enough. On all others, the shell refuses untrusted programs.
- **A device can pretend to be another one,** and then reaches what that one may reach.
- **Nobody has tried this on a real IOMMU,** only on those that QEMU imitates.

## Exact pages

- [Untrusted programs](../spec/untrusted-programs.md) says when the processor forgets what, and what stays open.
- [What a device can reach](../spec/device-spaces.md) is about the IOMMU.
- [Status](../status.md#not-done) lists what is missing and what was never tested.
