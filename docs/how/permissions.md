# Permissions

On Linux, every program can try to open every file and call every function of the kernel. The kernel then looks who the user is. In Hyle, there are no users. **A program can only use what it holds a capability for.**

A **capability** names one thing and says what its holder may do with it. It lies in a **slot** of a table that only the kernel can write. A program knows only the numbers of its slots, such as 243. You know something like this from Linux: a file descriptor is a small number too, and only the kernel knows what is behind it.

## Passing one on

The tool `ls` is program 31, and wants to ask the server `files`. At first, it can only talk to the root program, through slot 1. So it sends that one the request `connect("files")`. Compare slot 243 of `ls` before and after the answer. The round box is an object in the kernel:

```mermaid
flowchart TB
    subgraph before["Before"]
        direction LR
        kept1["Root program<br/>keeps nothing for ls"] ~~~ slot1["ls, slot 243<br/>empty"]
        slot1 ~~~ endpoint1(["Endpoint<br/>of files"]):::kernel
    end
    subgraph after["After"]
        direction LR
        kept2["Root program keeps<br/>files, send, badge 31"] -->|"copy"| slot2["ls, slot 243<br/>files, send, badge 31"]
        slot2 -->|"leads to"| endpoint2(["Endpoint<br/>of files"]):::kernel
    end
    before --> after
```

- **"send"** stands for the rights Write and Extra: `ls` can send messages, also with a capability in them. It cannot receive what others send to `files`, because it does not have the right Read.
- **The badge** is the number of the program. The root program has put it there, and `ls` cannot change it.
- **What `ls` has is a copy.** The root program can take back the original and all copies with one call, `revoke`. It does that when `ls` ends.

## Asking for something that is not allowed

`ls` has no reason to restart the computer. If it asks for `connect("power")` all the same, this happens:

1. The root program looks at the list for program 31. The shell has made it before `ls` started, with `files`, `clock`, `pipes` and the terminal of the shell.
2. `power` is not on it, so the answer is `NotAllowed`. The answer is the same if there is no such server, so `ls` does not even learn that.
3. The slot stays empty. A message through an empty slot gets the error `EmptySlot` from the kernel, and reaches nobody.

Only the tools `reboot` and `shutdown` get `power` from the shell. **Nobody can give away more than they have:** the shell could allow `power` only because `init` has allowed it to the shell.

**The network works in the same way.** Four tools get the service `network` from the shell: `net`, `ping`, `host` and `fetch`. A program of your own gets it only if you say so in the line, as in `allow network ./a`. Without that, it can reach no other computer. [The page of the shell](../spec/shell.md#programs-that-may-use-the-network) has the rules.

## Two kinds of checks

| Who checks | What |
|---|---|
| The kernel | Whether there is a capability in the slot, of the right kind and with the right it needs |
| The server | What this client may do *there*. The badge says who asks. For example, `files` refuses if a program wants to change something in `/bin` |

**What this does not do yet:** the shell lets each tool see all files that it sees itself. So a tool can delete everything in `/home`, as on Linux.

## Exact pages

- [Objects and capabilities](../spec/objects.md) has all kinds and rights.
- [`allow`](../spec/process-server.md#allow) and [`connect`](../spec/process-server.md#connect) are the two requests of this example.
- [Capabilities and RAM](../design/capabilities.md) shows how the kernel remembers which capability came from which.
