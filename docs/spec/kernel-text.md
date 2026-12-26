# What the kernel says

The kernel writes a few lines while the computer starts, and says why if it has to stop. Each line goes to the serial port. A real computer often has none, so the lines are on the screen too.

**Not done:** text of other programs. They and the root program write only to the serial port and to [the log](log-server.md). So if `init` waits for ever before [the screen server](screen.md) runs, the last line of the kernel stays on the screen and nobody says why. The kernel reads no keys.

## While the computer starts

Until the first program runs, every line of the kernel appears on the screen, from the top down in white on black. The kernel clears the screen before its first line. If the screen is full, the text moves up by one row. The first program gets the memory of the screen, so after that the kernel leaves the screen alone, with one exception: [the computer stops](#if-the-computer-stops).

**The kernel looks for the screen** directly after it has read the answers of the bootloader. The lines from before appear then. Rarely, the list of memory of the bootloader does not name the whole screen. Then they appear only when the kernel uses page tables of its own. If it stops earlier, there is nothing on the screen but what the bootloader has left.

**Checking [the rules](invariants.md)** at the end of the start takes longer with more RAM. So the kernel writes `hyle: checking N MiB of RAM` before it, where N is the RAM that the bootloader lists as free, rounded down. After it comes `hyle: starting the first program`, which is always the last line of the start.

After each line, and after the picture below, the kernel makes sure with `sfence` that all writes have reached the screen.

## If the computer stops

The kernel stops the computer in these cases:

- It cannot start.
- It finds a mistake in itself: a panic, a fault or an interrupt in the kernel.
- A non-maskable interrupt or a hardware error comes.
- An IOMMU does not answer.
- [The first program stops](#if-the-first-program-stops).
- No Thread can run, and no interrupt is connected that could wake one.

Then it draws over the whole screen, whoever has drawn there before. The rows, from the top:

| Rows | Hold |
|---|---|
| 1 | `Hyle has stopped, and cannot go on.` |
| 1 | Empty |
| At most 8 | The reason, as on the serial port. What does not fit is left out |
| 1 | Empty |
| 1 | `The last lines of the kernel:` |
| The rest | The newest lines, in the order in which they were written, back to the first one that does not fit completely. Those of the reason are left out. An empty line takes one row |
| 1 | Empty |
| 1 | `Hold the power button to switch off.` |

The last row follows directly after the ones before, and is not at the bottom of the screen. A character 10 in the reason begins a new row. A cell without a character is black, so nothing of the old picture stays.

If there is no room for at least one old line, or there is none, the heading and the empty row above it are left out too. All other rows fit on every screen that the kernel uses.

Interrupts stay off, and the processor sleeps for ever.

**If a fault, a panic, a non-maskable interrupt or a hardware error comes while the kernel reports or draws,** it stops at once and draws nothing more. Only the serial port gets a line about that, `ERROR fault or panic while reporting`. What the kernel was reporting is there already, because it goes there first.

In a kernel with the feature `testing`, QEMU ends after the picture is complete.

### If the first program stops

The first Thread is that of the root program. Nobody handles its faults, and no other program can go on for long without it. So such a fault stops the computer. The kernel writes two lines: `ERROR program stopped: ` with the fault, as for each fault that nobody handles, and `ERROR the first program has stopped`.

**The root program can leave a reason.** The kernel [never follows a pointer](../decisions/index.md#8-the-kernel-never-follows-a-pointer-from-a-program) from a program, so the reason is in the registers. If the fault is 6, a wrong instruction, and `rax` is `0x6879_6c65_7374_6f70` ("hylestop"), then `rdi`, `rsi`, `rdx`, `r8`, `r9`, `r10`, `r12`, `r13`, `r14` and `r15` hold up to 80 characters, with the first one in the lowest byte of `rdi`. The text ends before the first zero. The second line is then `ERROR the first program has stopped: ` with this text.

The root program does this when `init` has ended, when it cannot start it, and when it finds a mistake in itself.

## The text

- **Characters** are 8 × 16 pixels, without space between them, so 1,920 × 1,200 pixels have 240 columns and 75 rows. What is left at the right and at the bottom is black.
- The kernel can draw the characters from space to `~`. Any other byte appears as `?`, also those of a program. It remembers and hands over the bytes as they are.
- A line that is too long goes on in the next row.
- **The kernel remembers its last 2,048 bytes of text,** with the character 10 after each line. A text with this character inside it is several lines. If there is more, whole lines are dropped, the oldest first. A longer line keeps its first 2,047 bytes.

## Which screens work

The kernel draws only if all of this holds. Otherwise it writes `hyle: no text on the screen: ` and the reason to the serial port, and goes on:

1. The bootloader names a screen, with [pixels of red, green and blue](abi.md#the-screen).
2. A pixel has 32 bits, and each colour has 8 of them, which do not overlap.
3. There are 320 to 16,384 pixels in a row, and 200 to 16,384 rows.
4. A row has at least 4 bytes for each pixel, and a multiple of 4. The first pixel is at a multiple of 4 too.
5. All rows together, each with its full `row_size`, take at most 256 MiB. They can end exactly where the addresses of the processor do, but not after it.
6. None of it is RAM, tables of the firmware, [the registers of an interrupt controller or an IOMMU](devices.md), or the area for messages from devices from `0xfee0_0000` on.

[The screen server](screen.md) decides for itself which screens it can use.

## Example

A computer has no interrupt controller in the tables of its firmware. On the screen:

```text
Hyle has stopped, and cannot go on.

ERROR cannot start the first program: the firmware does not describe the interrupt controllers

The last lines of the kernel:
hyle: booted
hyle: untrusted programs are kept apart, and buffers need no clearing

Hold the power button to switch off.
```
