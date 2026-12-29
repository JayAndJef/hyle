# Try it out

**[Try Hyle in your browser](https://jayandjef.github.io/hyle/try/)** without installing anything. It needs a current Chrome, Edge or Firefox on a computer with a keyboard. It is much slower there, and all files are gone after you leave the page. The second button starts Hyle with [Unix programs](spec/unix.md), such as `bash` and `vim`. This one takes about 40 seconds to start, or longer on a slow computer, and needs 2 GB of free memory.

## In a window

Hyle also runs in a window, in the virtual computer QEMU. The file `README.md` in the main folder lists what has to be installed. Then, in this folder:

```sh
cargo xtask run
```

After some building, a window opens with a shell. It looks like bash, and [what it accepts](spec/shell.md) means the same as in bash.

**Files in `/home` stay.** They are on a disk of the virtual computer, which is the file `disk.img` in the main folder.

**Files on a USB stick** appear in the folder `/usb` on [a real computer](guide/real-computer.md#a-usb-stick), if the stick has the file system FAT. Only one stick at a time works, and no real one has been tried yet. You can [pull it out](how/usb-stick.md) as soon as the last program that has written to it has ended.

The virtual computer can have such devices too: `--stick FILE` plugs in a stick whose contents are in this file, `--usb` takes a USB keyboard instead of an old one, and `--nvme` a disk of the kind NVMe with [a partition for Hyle](spec/partitions.md).

## Six things to try

| Type | What it shows |
|---|---|
| `help`, then `ls -l /bin` | The commands of the shell, and the programs that Hyle brings along |
| `edit notes`, Ctrl+S, Ctrl+Q, then `cat notes \| wc` | An editor, a file on the disk, and [a pipe](how/pipes.md) between two programs |
| `ps` | The programs that run. The [servers](how/programs.md) are among them, because they are ordinary programs too |
| `spin`, then Alt+2 | The first terminal computes without end. The second one works as before, because each has [its own share](how/processor.md) of the processor. Alt+1 goes back, and Ctrl+C ends `spin` |
| `log` | What the kernel wrote during the start, and the servers since then. The last 64 KiB are kept |
| `crash` | The program reads memory that it does not have. Only this program ends, and the shell says why |

**To see the difference between trusted and untrusted programs:** type `cp /bin/spin a` and then `./a` in terminal 2, and `ps` in terminal 1. The `!` behind its state marks a program that does not come from `/bin`. On some computers, the shell refuses to start it. [What protects what](how/protection.md) says why.

## Next

[The big picture](how/index.md) shows what you have started. [Write your first tool](guide/first-tool.md) adds a program of your own to `/bin`.
