# Foreign programs

Each folder here says how to get one program from others and how to build it for Hyle. The code itself is not in this repository. `cargo xtask unix` builds all of them, and `cargo xtask unix sed` only one.

| Folder | What | Version | Licence | From |
|---|---|---|---|---|
| `musl` | The C library | 1.2.6 | MIT | [musl.libc.org](https://musl.libc.org) |
| `bash` | The shell | 5.3 | GPL 3 or later | [gnu.org/software/bash](https://www.gnu.org/software/bash/) |
| `sed` | Changes text line by line | 4.9 | GPL 3 or later | [gnu.org/software/sed](https://www.gnu.org/software/sed/) |
| `coreutils` | The small commands: `ls`, `cp`, `sort`, `cut`, `tr` and more than 80 others | 9.13 | GPL 3 or later | [gnu.org/software/coreutils](https://www.gnu.org/software/coreutils/) |
| `grep` | Finds lines | 3.12 | GPL 3 or later | [gnu.org/software/grep](https://www.gnu.org/software/grep/) |
| `gawk` | Runs programs in `awk` | 5.4.2 | GPL 3 or later | [gnu.org/software/gawk](https://www.gnu.org/software/gawk/) |
| `diffutils` | Compares files: `diff`, `cmp` | 3.12 | GPL 3 or later | [gnu.org/software/diffutils](https://www.gnu.org/software/diffutils/) |
| `findutils` | Finds files, and starts commands for them: `find`, `xargs` | 4.11.0 | GPL 3 or later | [gnu.org/software/findutils](https://www.gnu.org/software/findutils/) |
| `tar` | Puts many files into one | 1.35 | GPL 3 or later | [gnu.org/software/tar](https://www.gnu.org/software/tar/) |
| `gzip` | Makes files smaller | 1.15 | GPL 3 or later | [gnu.org/software/gzip](https://www.gnu.org/software/gzip/) |
| `make` | Builds what has changed | 4.4.1 | GPL 3 or later | [gnu.org/software/make](https://www.gnu.org/software/make/) |
| `ncurses` | A library that draws on the terminal, and the description of Hyle's terminal | 6.6 | MIT, slightly changed | [gnu.org/software/ncurses](https://www.gnu.org/software/ncurses/) |
| `less` | Shows long texts | 710 | GPL 3 or later, or its own | [greenwoodsoftware.com/less](https://www.greenwoodsoftware.com/less/) |
| `nano` | An editor | 9.4 | GPL 3 or later | [nano-editor.org](https://www.nano-editor.org) |
| `vim` | An editor | 9.2.1605 | [Its own](https://vimhelp.org/uganda.txt.html#license), which can be mixed with every GPL | [vim.org](https://www.vim.org) |
| `tcc` | A small compiler for C, with the headers and the library for programs that it builds | 0.9.28rc, of 2026-01-17 | LGPL 2.1 or later | [bellard.org/tcc](https://bellard.org/tcc/) |
| `base` | The files `passwd` and `group` for `/usr/etc` | | As Hyle | Written for Hyle |

## What is in a folder

| Name | Is |
|---|---|
| `src` | A submodule of git with the source, at the commit of the version. It stays empty until somebody builds the program |
| `source` | If there is no `src`: the address of an archive, and its SHA-256 in the second line. The archive goes into `vendor/` |
| `*.patch` | Our changes to the source |
| `build.sh` | The commands that build it |
| `needs` | If it uses the library of another program: the names of these |

GNU programs come as archives, because their repositories lack the finished `configure`. If `ftp.gnu.org` does not answer or is too slow, `xtask` tries the same file at `ftpmirror.gnu.org`. The SHA-256 must be right there too.

## How a program is built

`build.sh` runs with `sh -e` in a box made by `bwrap`: it sees the programs of this computer, but neither the network nor your files. It begins in the folder with the source, and gets these variables:

| Variable | Holds |
|---|---|
| `CONFIGURE` | The options for `configure` |
| `JOBS` | How many processors there are |
| `OUT` | Where the finished files go. `$OUT/usr` becomes `/usr`, and `$OUT/bin` belongs to `/bin`. `$OUT/for-others` never gets into Hyle: programs that need this one see it as `/needs/NAME` |

The compiler is `hyle-cc`. It is `gcc` of this computer, with the library and the start of a program for Hyle. A program is built again only if its folder, the compiler or the library has changed, or a program that it needs. If something fails, the log is `target/xtask/unix-NAME.log`.

## Adding a program

1. Check the signature of its archive, and read its licence in the source. Code with the GPL 2 only cannot be mixed with code that has the GPL 3.
2. Make the folder, and add a line to the table above.
3. If it needs something that [the page about Unix programs](../docs/spec/unix.md) does not have, change that page first, or leave the program out.
4. Try it: `cargo xtask try-unix "sed --version"` starts Hyle and runs this line.

**`git worktree remove` refuses a worktree with a filled submodule** and wants `--force`. That also deletes files that nobody has committed, so look at `git status` first.
