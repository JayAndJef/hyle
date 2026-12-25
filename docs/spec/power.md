# Power

The power server restarts the computer. It is an ordinary program, offers the service `power`, and speaks protocol 11, version 1.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** turning the computer off, which needs more of the firmware's tables, and waking it. The server tells nobody before it restarts.

## Who may use it

Whoever may connect to the name `power`. `init` allows that to the four shells, and a shell passes it on only to the program `/bin/reboot`. `init` hands the server the port 0xcf9.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0xb_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 16 | `0xb_0010` | `restart` | Restarts the computer |

There is no `buffer`, no operation waits, and the protocol has no errors of its own.

`restart` uses no word, so if one is not 0, the answer is `InvalidArgument` with 0. If it works, no answer comes, because the computer starts again. If the computer is still running 100 ms later, the answer is `NotFound`: this computer has no such port.

## Example

| Step | Program | Request | What happens |
|---|---|---|---|
| 1 | 40, `reboot` | `connect("power")` | Success, because the shell has allowed it |
| 2 | 40 | `restart()` | The server writes 2 and then 6 to port 0xcf9, and the computer starts again |
| 3 | 41, `cat` | `connect("power")` | `NotAllowed` |
