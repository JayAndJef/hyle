# Power

The power server restarts the computer and switches it off. It is an ordinary program, offers the service `power`, and speaks protocol 11, version 2.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** sleeping and waking, and switching off computers that need more than [a few numbers](abi.md#switching-off) from the firmware. The firmware is not told before (`_PTS`), and events that could wake the computer stay on. So a real computer could stay on, or start again at once. The server tells nobody before it restarts or switches off. Files on the disk survive that like [a power cut](../design/disk-files.md).

## Who may use it

Whoever may connect to the name `power`. `init` allows that to the four shells, and a shell passes it on only to the programs `/bin/reboot` and `/bin/shutdown`.

`init` hands the server the port 0xcf9. If it [knows how to switch off](process-server.md#power_off), it also hands over exactly the ports for that, with [`give_more_ports`](process-server.md#give_more_ports): the two bytes of each control port, and the command port. They come after the port 0xcf9 in the order `off_a`, `off_b`, `command`, without those that do not exist. The server must be trusted like the root program, because these ports control the whole computer.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0xb_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 16 | `0xb_0010` | `restart` | Restarts the computer |
| 17 | `0xb_0011` | `switch_off` | Switches the computer off |

There is no `buffer`, no operation waits, and the protocol has no errors of its own.

`restart` uses no word, so if one is not 0, the answer is `InvalidArgument` with 0. If it works, no answer comes, because the computer starts again. If the computer is still running 100 ms later, the answer is `NotFound`: this computer has no such port.

`switch_off` uses no word either. If it works, no answer comes. If the server does not know how, it answers `NotFound` at once and touches no port. If the computer is still running after all steps below, the answer is `NotFound` too, about 8 seconds after the request at the latest.

The server answers nobody else while it waits.

## How the computer is switched off

`init` passes the three words from [`power_off`](process-server.md#power_off) to the server as the settings `off_a`, `off_b` and `command`, as decimal numbers. A setting that is missing counts as 0. If `off_a` is 0, the server does not know how to switch off. The steps:

1. If `command` is not 0, and bit 0 of the first port is 0, the firmware still has these ports. The server writes the number to the command port. Then it waits until the bit is 1, for 3 seconds at most, and goes on in any case.
2. It reads the first port, replaces bits 10 to 12 by the number for "off", clears bit 13, and writes the result back. It does the same with the second port, if there is one.
3. It writes the same to both once more, now with bit 13 set. That switches the computer off.
4. It waits for 5 seconds, because some computers are slow to react.

## Example

| Step | Program | Request | What happens |
|---|---|---|---|
| 1 | 40, `reboot` | `connect("power")` | Success, because the shell has allowed it |
| 2 | 40 | `restart()` | The server writes 2 and then 6 to port 0xcf9, and the computer starts again |
| 3 | 41, `cat` | `connect("power")` | `NotAllowed` |

With the numbers of QEMU, `off_a` is 1,540, which is `0x604` and the number 0. `switch_off` writes 2 to port `0xb2`, waits for bit 0 of port `0x604`, writes 1 there and then `0x2001`.
