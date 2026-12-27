# Settings

Settings are lines of text in two files. [`init`](init.md) reads both when Hyle starts, and hands each server and shell [its part](start-page.md#settings-for-servers). A change counts from the next start.

| File | For | Where it is |
|---|---|---|
| `system.conf` | What each program may use | In [the archive](archive.md), so it belongs to the system and only a new image changes it |
| `/home/settings.conf` | What the user likes | On the disk. It need not exist |

**Not done:** settings that count at once, and a tool for them. `edit /home/settings.conf` and `reboot` do it.

## The format

```text
# The keyboard on my desk
keyboard = de
prompt = "> "
```

- One setting in each line, `name = value`. Spaces around both do not count.
- A `#` at the start of a line, apart from spaces, makes it a comment. Empty lines are allowed.
- A name has 1 to 48 characters: small letters, digits, `-`, `.` and `/`.
- A value goes to the end of its line. If it starts and ends with `"`, these two are removed and everything between them counts, also spaces.
- The text is UTF-8, a line has at most 1,024 bytes and the file at most 65,536. A 13 before the end of a line is ignored.
- If a name comes twice, the last one with a right value counts.
- A value that is a single `"` is this character.

**A mistake never keeps Hyle from starting.** For a line that is no setting, a name that nobody knows, or a value that makes no sense, `init` writes the file, the number of the line and the reason to the log. The value that is built in counts then. If the file is too long or not UTF-8, all of it is ignored.

## Settings of the user

| Name | Values | Built in |
|---|---|---|
| `keyboard` | `us`, `uk`, `de`, `fr`, `dvorak`, `colemak` | `us` |
| `font` | `auto`, `8x16`, `12x24`, `16x32` | `auto`: the largest with at least 100 characters in a row |
| `colours` | `dark` for light text on black, `light` for the opposite | `dark` |
| `time-zone` | The difference to UTC, from `-12:00` to `+14:00` | `+00:00` |
| `prompt` | What the shell shows before each line, up to 100 bytes. `{folder}` stands for the current folder | `"{folder}$ "` |

A time zone is a fixed difference. Nothing changes by itself in summer.

## Settings of the system

The first part of a name says which program is meant, by its name in [the list](init.md#what-it-starts). `terminal` and `shell` mean all four, and `usb` means the drivers of all USB controllers.

| Name | Value | Example |
|---|---|---|
| `….priority` | From 1 to 61. For `shell` from 21, because tools have 20 | `files.priority = 52` |
| `….memory` | A number of Pages, or a share of what is left after those, such as `2/6`. That of `usb` is for all its drivers together | `shell.memory = 1/6` |
| `….time` | Thousandths of [the processor's time](process-server.md#processor-time), from 1 to 1,000. For `terminal` and `shell`, each of the four gets so much, and [without a USB controller or a network card](init.md#what-it-starts) a shell gets a little more. All drivers of `usb` together get `usb.time`, which is at least 8 | `shell.time = 109` |
| `….ports` | First and last port. `power` also gets [those for switching off](power.md#who-may-use-it), whatever stands here | `keyboard.ports = 0x60-0x64` |
| `….interrupts` | Up to 4 numbers with spaces between them | `clock.interrupts = 176` |
| `usb.interrupts` | First and last interrupt, at most 8. Each USB controller gets one of them, so this also says how many are used. `none` means that Hyle leaves all of them to the firmware, which can then go on imitating a PS/2 keyboard | `usb.interrupts = 129-136` |
| `network` | `yes`, or `no` for a computer that shall use no network card. Built in is `yes` | `network = no` |
| `disk.partition` | The number of [the partition](partitions.md#which-partition-is-used) for `/home`, as Linux shows it. If nothing is set, [`init` looks for a disk](init.md#the-disk) | `disk.partition = 1b4e28ba-2fa1-41d2-883f-0016d3cca427` |

**A mistake in `disk.partition` is an exception** from the rule that the built-in value counts: Hyle then uses no disk at all, and the log says so. Otherwise a typing mistake would lead to a disk that the user has not chosen. The same goes if two lines name different partitions. If all of `system.conf` is ignored, no NVMe disk is used.

Numbers are decimal, or start with `0x`. Five checks look at several settings together:

- **All shares together can be at most 1.** If they are more, no share of the file counts.
- **All numbers of Pages together must fit into what `init` can give away.** If they do not, no setting of the memory counts, and `init` writes that to the log without a line.
- **A computer without a device keeps its memory:** what belongs to `random`, `net` and `virtio-net` is set aside only with a network card that Hyle uses (for `random` also with [Unix programs](init.md#network-cards)), and what belongs to `usb` and `stick` only with such a USB controller. Otherwise it goes to those that get a share. `init` knows both before it starts `files`.
- **All thousandths of the time together can be at most 920,** the ones of `terminal` and `shell` four times. If they are more, no amount of the file counts.
- **A program must have a lower priority than each server that it uses,** see [the list](init.md#what-it-starts). A priority that breaks this order does not count.

**Nobody checks whether two programs get the same port or interrupt.** Both are started then. Both can use [the port](process-server.md#give_ports), but only the last one that connects itself with [the interrupt](process-server.md#give_interrupt) hears of it.

If a file has more than 20 mistakes, the log has the first 20 and how many more there are.

Which program may connect to which service is not a setting. It follows from what the programs do.

## Example

`/home/settings.conf` with a mistake in line 2:

| Line | Text | Result |
|---|---|---|
| 1 | `keyboard = de` | The German layout |
| 2 | `font = huge` | The log says `init: /home/settings.conf, line 2: wrong value`, and `auto` counts |
| 3 | `prompt = "> "` | The prompt is `>` and a space |
