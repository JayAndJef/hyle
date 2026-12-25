# The first program

`init` starts everything else, and starts again what has ended. It is the file `init` in [the archive](archive.md), and [the root program](process-server.md) starts it. It serves nobody.

This page says which programs there are, and what they may do.

**Not done:** settings in a file. All numbers on this page are in the code of `init`.

## What it starts

In this order, each with the [ports, interrupts and memory](process-server.md#give_ports) of its device:

| Program | Priority | May connect to | Devices |
|---|---|---|---|
| [`log`](log-server.md) | 58 | | Ports 0x3f8 to 0x3ff |
| [`clock`](clock.md) | 55 | `log` | Ports 0x70 to 0x71, interrupt 8 |
| [`files`](files.md) | 52 | `log`, `clock` | |
| [`power`](power.md) | 53 | `log` | Port 0xcf9 |
| [`keyboard`](keyboard.md) | 56 | `log` | Ports 0x60 to 0x64, interrupt 1 |
| [`screen`](screen.md) | 54 | `log`, `keyboard` | The memory of the screen |
| [`terminal`](terminal.md), four times | 50 | `log`, `screen` | |
| [`shell`](shell.md), four times | 40 | `log`, `files`, `clock`, `power`, its terminal | |

- **Before a terminal runs,** `init` calls [`give`](screen.md#give) for it.
- **Before a shell runs,** `init` calls [`control`](terminal.md#control) at its terminal, and [`admit_to`](files.md#admit_to) for the whole tree with the current folder `/home`. It also gives it [`inspect`](process-server.md#looking-at-other-programs).
- `/bin` holds every file of the archive whose name starts with `bin/`, and `/home` is empty.
- A program gets the name in the table for lists. The terminals and shells have their number behind it, such as `shell/1`.
- **Without a screen,** `init` writes that to the log. It then starts neither `keyboard` nor `screen`, terminals or shells.

## When a program ends

Whatever depends on it is stopped first, together with all that it has started. Then `init` starts all of them again, in the order above. So no program has to cope with a server that has forgotten it.

| Ends | Stopped with it |
|---|---|
| `log`, `clock`, `power` | Nobody. Clients connect again at their next request |
| `files` | All shells. All files are gone, and `/bin` is filled again |
| `keyboard` | `screen`, all terminals, all shells |
| `screen` | All terminals and shells |
| A terminal | Its shell |
| A shell | Nobody. Its terminal gets the new one with `control` |

`init` writes to the log what has ended and why.

**If a program crashes 5 times within one minute,** `init` leaves it and all that depends on it stopped, and writes that to the log. Only crashes count, and not a shell that ends with `exit`.

## Example

| Step | What happens |
|---|---|
| 1 | `terminal/2` crashes. `init` hears of it, because it [watches](process-server.md#watch) all that it has started |
| 2 | `init` stops `shell/2`, and with it the tool that was running there |
| 3 | It starts a new `terminal/2`, after `give(2, …)` at `screen`. The screen of this terminal is empty |
| 4 | It starts a new `shell/2`. The other three have noticed nothing |
