# Memory

A program gets memory in **Pages** of 4,096 bytes. It asks the root program for them, with the request `map`. But the Pages come only when the program really uses them.

Program 12 asks for 16 Pages to read and write. In both parts of the picture, the upper row shows the addresses that the program sees, and the lower row the RAM of the computer. Look at what changes with the first write.

![Two states of the same 16 Pages. After map, 16 blocks of RAM are set aside, and no address leads to them. After a write to 0x2000_0000_3000, the fourth address leads to one block, which has become a Page.](../pictures/memory.svg)

**The program never sees RAM directly.** Each address goes through a table of the processor, which belongs to this program alone. The same address in another program leads somewhere else, or nowhere.

## Step by step

| Step | Who | What happens |
|---|---|---|
| 1 | Program 12 | Sends `map(0, 16, 3)`: at any address, 16 Pages, to read and write |
| 2 | Root program | Sets 16 blocks of RAM aside, and answers `0x2000_0000_0000`. This is where the first Page will be |
| 3 | Program 12 | Writes to `0x2000_0000_3000`. This is in the fourth Page |
| 4 | Processor | Finds nothing for this address, and calls the kernel: a **page fault** |
| 5 | Kernel | Stops the program there, and sends a message about it to the root program |
| 6 | Root program | Sees that the address is one of the 16 Pages. Lets the kernel make a Page full of zeros, and puts it there |
| 7 | Kernel | Lets the program go on. It writes again, and this time it works |

The program notices nothing but a short delay. If the address was in no `map`, step 6 goes differently: the root program ends the program. That is what Linux calls a segmentation fault.

## The difference to Linux

Linux also waits for the first use. But by default, it can promise more memory than there is. If programs then use all of it, Linux has to end one of them. That part of it is called the "OOM killer".

**locOS keeps its promises.** It counts each Page from `map` on. If too little RAM is left, `map` fails with `OutOfMemory`, and the program can react to it. A first use never fails for lack of RAM. The price is that memory which nobody uses is still reserved.

## Who pays

Each program has a **limit** in Pages. A shell takes the limit of a tool out of its own. So a tool that asks for more and more gets `LimitReached`, and the other terminals notice nothing.

In the example, `usage` goes up by 22 and not by 16. The tables of the processor need RAM too: three of them, with 2 Pages each.

**The kernel itself never asks for memory.** Whoever wants a new object in the kernel, such as a Thread, brings the RAM for it. So the kernel cannot run out of it.

## Exact pages

- [The memory server](../spec/memory-server.md) has `map`, the limit, and memory that two programs share.
- [Address spaces](../spec/address-spaces.md) shows the four steps from an address to a Page.
- [The root program](../design/root.md#ram) says how it keeps account of the RAM.
