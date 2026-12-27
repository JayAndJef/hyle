# The big picture

On Linux, the kernel does nearly everything: it knows files, keyboards, terminals, pipes and the network. In Hyle, the kernel knows none of them. It only does five things:

- It keeps the memory of programs apart.
- It divides the time of the processor.
- It passes [messages](message.md) between programs.
- It checks what each program [may use](permissions.md).
- It lets drivers use their devices, and tells them when one interrupts.

Everything else is a **server**: an ordinary program that answers requests from others. The file system is a program, and so are the driver of the disk and each terminal.

The picture shows who starts whom, from the moment when the computer is switched on. Each arrow means "starts".

```mermaid
flowchart TB
    boot["Limine<br/>the bootloader"] --> kernel["The kernel"]:::kernel
    kernel --> root["The root program<br/>memory and programs"]:::kernel
    root --> init["init<br/>starts all others"]
    init --> servers["9 servers<br/>files, disk, screen …"]
    init --> terminals["4 terminals"]
    init --> shells["4 shells"]
    shells --> tools["Tools<br/>ls, cat, edit …"]
```

**The root program is special,** because the kernel gives it all free RAM. It serves two things: memory, and starting programs. When `init` or a shell "starts" a program, it asks the root program to do that.

**`init` decides what each server may do,** such as which ports it can use. It also starts a server again after a crash.

## Words that you will meet

| Word | Means | Near to, on Linux |
|---|---|---|
| Program | Memory of its own and one Thread | Process with one thread |
| Server | A program that answers requests | Daemon, or a part of the kernel |
| Endpoint | The place where a server receives requests | Unix socket |
| Capability | The permission to use one thing, such as an Endpoint | File descriptor |
| Stream | Bytes that a server keeps, to read or write in pieces | Open file, pipe or terminal |
| Page | 4,096 bytes of memory | The same |

The [glossary](../spec/glossary.md) has all words.

## Which page answers what

| Question | Page |
|---|---|
| Which programs run, and what does each one do? | [All programs at a glance](programs.md) |
| What happens when I press a key? | [From a key to the screen](key-to-screen.md) |
| What is a label, and is it the Endpoint? How many Endpoints does the root program have? | [A message](message.md) |
| What stops a program from asking for something that it may not use? | [Permissions](permissions.md) |
| How does the shell start `ls`, and how does `-l` get there? | [How a program starts](program-start.md) |
| When does a program really get its memory? | [Memory](memory.md) |
| Does each pipe have a server of its own? | [Streams and pipes](pipes.md) |
| What is lost in a power cut? | [From `edit` to the disk](edit-to-disk.md) |
| When may I pull out a USB stick? | [A file on a USB stick](usb-stick.md) |
| Who may use the network, and who reads what comes from there? | [A page from the network](network.md) |
| Can one program take all of the processor? | [Who gets the processor](processor.md) |
| What can a mistake in a driver damage? | [What protects what](protection.md) |
| How do the tools get into `/bin`, and what is the runtime? | [How a program gets into the system](into-the-system.md) |
