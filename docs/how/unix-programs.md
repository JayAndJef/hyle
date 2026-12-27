# When `bash` starts a command

You type `bash`, and then `sed --version`. Both programs were written for Unix, long before Hyle. This page shows how they run here, although nothing in Hyle is a Unix.

**On Linux, the kernel knows what `fork`, files and signals are.** Hyle's kernel knows none of it. A layer inside each Unix program turns every such call into requests to the servers that all other programs use too. So a mistake in the layer harms only the program itself, and the layer can do nothing that the program may not do.

The picture shows how `bash` starts `sed`. In Unix, that takes two steps: first `bash` makes a copy of itself, and then the copy becomes `sed`.

```mermaid
sequenceDiagram
    autonumber
    participant B as bash
    participant R as Root program
    participant T as terminal/1
    participant C as The copy
    B->>R: copy my memory
    B->>T: let the copy write here
    B->>R: begin
    R->>C: runs, as if it were bash
    C->>R: put sed in my place
    Note over C: is sed now, with the same number
    C->>T: write the version
    C->>R: end with code 0
    R-)B: signal: a child has ended
```

`files` is missing in the picture. The copy is let in there as well, and reads the file of `sed` from it.

## Example

`bash` has the number 30, and its copy gets 31. The copy has the same memory, so it goes on at the same line of code as `bash`. Only one thing is different: in `bash`, `fork` has returned 31, and in the copy 0. The next line looks at this number. So `bash` waits, and the copy calls `exec` for `/usr/bin/sed`.

`exec` keeps the number 31, and what is open. That is why `sed` can write to the terminal without asking for it, and why `sed --version > a` works: the copy opens the file `a` before it becomes `sed`, and `sed` never notices.

## Who limits what

| Question | Answer |
|---|---|
| Can a copy do more than `bash`? | No. It gets [nothing from the kernel](../spec/copies.md) that `bash` has. It asks each server again, and only where `bash` has let it in |
| Whose memory does it use? | That of `bash`. All copies share one [pot](../spec/copies.md#the-pot), so a program that copies itself without end fills only its own |
| What if you build a program with `cc` and start it? | It is [untrusted](protection.md), also if `bash` or `make` starts it |
| What does Ctrl+C do? | The terminal tells the program in front, and that decides. Ctrl+\ ends all of them, whatever they want |

## Different from Linux

- **What a program has started ends with it.** On Linux, it can go on alone. Here nobody would know whose memory and time it uses.
- **A copy is a real copy.** Linux lets both programs share their memory until one of them writes. Hyle copies all of it at once, which takes [about 6 ms](../design/unix.md#what-it-costs) for `bash`, and is why scripts are slower here.
- **There are no users.** Every file belongs to you, and a program is limited by [its permissions](permissions.md) instead.

## Exact pages

- [Unix programs](../spec/unix.md): what they can rely on
- [Copies of programs](../spec/copies.md): `copy`, `become`, signals and the pot
- [From a C program to the servers](../design/unix.md): how the layer works
