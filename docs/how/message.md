# A message

Programs share no memory at first, so they talk through the kernel. A message is small: one number that is called the **label**, four more numbers, the **words**, and at most one [capability](permissions.md).

Say program 12 wants 16 Pages of memory. It asks the root program with the request `map`. In the picture, follow the arrows from program 12 and back. The round boxes are objects in the kernel.

```mermaid
flowchart LR
    client["Program 12"] -->|"1. label 0x1_0010<br/>words 0, 16, 3, 0"| endpoint(["Endpoint"]):::kernel
    endpoint -->|"2. the same,<br/>and badge 12"| server["Root program"]
    server -->|"3. label 0,<br/>word 1: address"| reply(["Reply"]):::kernel
    reply -->|"4. the same"| client
```

1. Program 12 uses the system call `call`, and names its slot 1. There is its capability for the Endpoint. From now on, it sleeps.
2. The root program gets the numbers, and the **badge** 12. The kernel has added it, so program 12 cannot pretend to be another one.
3. The root program answers. Label 0 means success, and word 1 is the address of the new memory, `0x2000_0000_0000`. An error would be another label, such as 6 for `LimitReached`.
4. The **Reply** remembers who waits. So the answer finds program 12, and it goes on.

## Endpoint and label are two things

**The Endpoint says who gets the message. The label says what that one should do.** It is like a request on the web: one part of the address names the server, and the other one the page.

Both are needed:

- **One Endpoint, many labels.** The root program gets `map` and `create` at the same Endpoint. Only the label tells them apart.
- **One label, many Endpoints.** `0x5_0010` means "read from a stream". `files`, `pipes` and the terminals all understand it. The Endpoint decides which of them does it.

## The label holds two numbers

The digits before the last four are the number of the **protocol**, a list of requests that belong together. The last four are the number of the **operation** in it. Both are hexadecimal here.

| Label | Protocol | Operation | Means |
|---|---|---|---|
| `0x1_0010` | 1, memory | `0x10` = 16 | `map` |
| `0x2_0010` | 2, programs | `0x10` = 16 | `create` |
| `0x5_0010` | 5, streams | `0x10` = 16 | `read` |

As a calculation: 1 × 65,536 + 16 = 65,552, which is `0x1_0010`.

## How many Endpoints there are

**The root program receives at one Endpoint,** whatever it is asked. It also makes one for each program that it starts. Only servers use theirs, and a server also needs no more than one: `files` gets requests for files and for streams at the same one.

## What does not fit

Four words are 32 bytes. For more, such as the contents of a file, client and server share some Pages, the **buffer**. The message then says only how many bytes are there.

## Exact pages

- [Messages, signals and faults](../spec/messages.md) says what the kernel does.
- [The protocol for servers](../spec/protocol.md) lists all protocols and errors, and has the rules for the buffer.
- [`map`](../spec/memory-server.md#map) has all details of this example.
