# Foreign programs

Each folder here says how to get one program from others and how to build it for Hyle. The code itself is not in this repository. `cargo xtask unix` builds all of them, and `cargo xtask unix sed` only one.

| Folder | What | Version | Licence | From |
|---|---|---|---|---|
| `musl` | The C library | 1.2.6 | MIT | [musl.libc.org](https://musl.libc.org) |
| `bash` | The shell | 5.3 | GPL 3 or later | [gnu.org/software/bash](https://www.gnu.org/software/bash/) |
| `sed` | Changes text line by line | 4.9 | GPL 3 or later | [gnu.org/software/sed](https://www.gnu.org/software/sed/) |
| `base` | The files `passwd` and `group` for `/usr/etc` | | As Hyle | Written for Hyle |

## What is in a folder

| Name | Is |
|---|---|
| `src` | A submodule of git with the source, at the commit of the version. It stays empty until somebody builds the program |
| `source` | If there is no `src`: the address of an archive, and its SHA-256 in the second line. The archive goes into `vendor/` |
| `*.patch` | Our changes to the source |
| `build.sh` | The commands that build it |

GNU programs come as archives, because their repositories lack the finished `configure`.

## How a program is built

`build.sh` runs with `sh -e` in a box made by `bwrap`: it sees the programs of this computer, but neither the network nor your files. It begins in the folder with the source, and gets these variables:

| Variable | Holds |
|---|---|
| `CONFIGURE` | The options for `configure` |
| `JOBS` | How many processors there are |
| `OUT` | Where the finished files go. `$OUT/usr` becomes `/usr`, and `$OUT/bin` belongs to `/bin` |

The compiler is `hyle-cc`. It is `gcc` of this computer, with the library and the start of a program for Hyle. A program is built again only if its folder, the compiler or the library has changed. If something fails, the log is `target/xtask/unix-NAME.log`.

## Adding a program

1. Check the signature of its archive, and read its licence in the source. Code with the GPL 2 only cannot be mixed with code that has the GPL 3.
2. Make the folder, and add a line to the table above.
3. If it needs something that [the page about Unix programs](../docs/spec/unix.md) does not have, change that page first, or leave the program out.
4. Try it: `cargo xtask try-unix "sed --version"` starts Hyle and runs this line.

**`git worktree remove` refuses a worktree with a filled submodule** and wants `--force`. That also deletes files that nobody has committed, so look at `git status` first.
