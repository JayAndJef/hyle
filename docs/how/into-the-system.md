# How a program gets into the system

A new computer has no files yet. Where does `/bin/ls` come from? It travels in the same image as the kernel. The picture follows it from the source code to `/bin`. The first three arrows happen on your own computer, when you call `cargo xtask run`. The others happen each time Hyle starts.

```mermaid
flowchart TB
    source["user/tools<br/>src/bin/ls.rs"] -->|"cargo builds"| elf["The program ls<br/>an ELF file"]
    elf -->|"xtask packs"| archive["The archive<br/>49 files, one is bin/ls"]
    archive -->|"xtask makes"| image["Disc image<br/>kernel, root program, archive"]
    image -->|"Limine loads"| ram["The archive in RAM"]
    ram -->|"root program<br/>hands over"| init["init"]
    init -->|"open and write"| bin["/bin/ls in files"]
```

1. **One program for each tool.** `ls.rs` has only a few lines. It names the function `tools::ls`, which is in a library with all tools except `edit`.
2. **The archive** is one file that holds others, as `tar` makes them. It has 29 tools with names such as `bin/ls`, the programs `init`, `log`, `files` and so on, and the settings `system.conf`.
3. **The disc image** also has the kernel and the root program as files of their own, because the kernel cannot look into an archive.
4. **Limine,** the bootloader, reads the three files into RAM. Hyle could not do that itself: its driver for the disk is one of the files.
5. **The root program** finds `init` in the archive and starts it. `init` can read the whole archive.
6. **`init`** starts the servers from there. When `files` runs, it writes each file whose name begins with `bin/` into the folder `/bin`.

**So `/bin` is new at each start,** and lies in RAM. Only `init` can change it. That is why the shell trusts the programs there and [no others](protection.md). Linux does something like this with its *initramfs*, the first small file system in RAM.

## What the runtime is

Each program contains a library with the name `runtime`, from `user/runtime`. It is no program and no service, and it does not run by itself. `cargo` copies the parts that a program needs into its file.

| On Linux | Here, in `runtime` |
|---|---|
| The code before `main`, from the C library | The start code. It reads the [start page](program-start.md#how--l-arrives) and calls `main` |
| `write`, `open` and so on, from the C library | Functions that send requests to servers |
| `println!` and `Vec`, from Rust's `std` | `println!`, and memory for `alloc` |
| The loop that each daemon writes for itself | The same loop in every server. It receives requests and sends the answers |

A program without it is possible, but would have to do all of this itself.

## Example

You want to add a tool `lines`. Its code goes to `user/tools`, and its name into the list `TOOLS` in `xtask/src/qemu.rs`. After the next `cargo xtask run`, `/bin/lines` is there. [Write your first tool](../guide/first-tool.md) has all steps.

There is no other way for a program into `/bin`. Hyle cannot compile. What `fetch` gets from the network is a file like any other, and [untrusted](protection.md).

## Exact pages

- [The archive](../spec/archive.md) shows the format byte by byte.
- [Booting into the first program](../design/boot.md) begins with Limine.
- [The runtime](../design/runtime.md) has all its parts.
