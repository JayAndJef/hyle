# All programs at a glance

After the start, 19 programs run: the root program, `init`, nine servers, four terminals and four shells. With a USB controller, there is also `stick`, and one driver for each controller. With a [network card](../spec/init.md#network-cards), there are `random`, `net` and `virtio-net`. If [`/home` is on a USB stick](../spec/init.md#a-stick-for-home), `stick-disk` runs instead of `disk`. Each command that you type adds another one while it runs.

The picture shows who sends requests to whom. An arrow goes from the one that asks to the one that answers. Follow it downwards to get nearer to the hardware.

```mermaid
flowchart TB
    shell["A shell and its tools"]
    shell --> terminal["terminal/1<br/>text"]
    shell --> pipes["pipes"]
    shell --> files["files<br/>names and contents"]
    terminal --> screen["screen<br/>pixels"]
    screen --> keyboard["keyboard<br/>keys"]
    files --> disk["disk<br/>blocks"]
    disk --> pci["pci<br/>finds devices"]
    disk --> clock["clock<br/>time"]
    files --> clock
    shell --> clock
```

**Arrows never form a circle.** A server asks only servers below itself. So two programs can never wait for each other. Why `screen` asks `keyboard`, and not the other way round, is in [From a key to the screen](key-to-screen.md).

## What the picture leaves out

- **`usb/1` to `usb/8`,** the drivers for USB. They ask `keyboard`, `stick`, `pci` and `clock`, and nobody asks them for anything. If `stick-disk` runs, they ask it too.
- **`stick`,** for the files on a USB stick. `files` asks it, as it asks `disk`. It has no way to the controller itself, so the drivers for USB fetch its orders.
- **`net`,** for connections to other computers. It asks `random` and `clock`. The shells and some tools may ask it, but [not every program](permissions.md).
- **`virtio-net`,** the driver of the network card. It asks `net`, `pci` and `clock`, and nobody asks it for anything.
- **The root program.** Everybody asks it for memory.
- **`log`.** All servers print there. The shells use it too, for a mistake in their settings. The tool `log` reads old lines from it.
- **`power`.** Only the shells may use it, and the tools `reboot` and `shutdown`.
- **`init`.** It asks many servers when it starts others, and nobody asks it for anything.

## What each one does

| Program | Does |
|---|---|
| Root program | Gives out memory. Starts and ends programs, and connects them with servers |
| `init` | Starts all below, and starts again what has crashed |
| `log` | Writes text of other programs to the serial port. With `cargo xtask run`, that is your own terminal. Keeps the last 64 KiB |
| `clock` | Knows date and time, and wakes others after a pause |
| `pci` | Finds the devices of the computer |
| `disk` | Reads and writes blocks of 4,096 bytes. It knows nothing of files. If the disk is of the kind NVMe, the program `nvme` takes its place, and for a partition on a USB stick `stick-disk` |
| `files` | Makes files and folders out of blocks. `/bin` is in its own RAM. For `/usb`, it asks the program `stick`, and serves others until the answer comes |
| `pipes` | Keeps what one program writes until another one reads it |
| `power` | Restarts the computer, and switches it off |
| `stick` | Makes files and folders out of a USB stick with the file system FAT. `files` shows them as `/usb` |
| `usb/1` to `usb/8` | Hear from USB keyboards which keys are pressed, and tell `keyboard`. Carry data between a USB stick and `stick` or `stick-disk`. Each one drives one controller |
| `keyboard` | Turns the bytes of the PS/2 keyboard, and what the drivers for USB say, into keys |
| `screen` | Draws characters, and knows which terminal is visible |
| `terminal/1` to `terminal/4` | Keep the text of one terminal, and the line that is being typed |
| `shell/1` to `shell/4` | Read your commands, and start tools |
| `random` | Gives out numbers that nobody can guess |
| `net` | Opens connections to other computers, and carries bytes through them |
| `virtio-net` | Carries packets between the network card and `net` |

## Example

You type `date` in terminal 1. The shell starts a new program from the file `/bin/date`. It asks `clock` for the time zone and the time, and `terminal/1` to print a row. Then it ends. `disk` has nothing to do, because `/bin` is in RAM.

If `terminal/2` crashes, `init` starts it again, together with `shell/2`. Whoever works in terminal 1 notices nothing. On Linux, a crash in the driver of a terminal can stop the whole computer, because it is a part of the kernel.

## Exact pages

- [A file on a USB stick](usb-stick.md) shows how `files`, `stick` and `usb/1` work together.
- [The first program](../spec/init.md) lists what each program may use, and what is stopped with it when it ends.
- [The protocol for servers](../spec/protocol.md#rules-that-keep-servers-running) says why calls only go down.
- [The root program](../design/root.md) is described from the inside in its own page.
