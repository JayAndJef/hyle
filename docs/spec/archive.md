# The archive

The archive is one file that holds several others, such as programs. The bootloader loads it with the kernel, because no driver can read a disc yet at that time. The first program finds it in its memory, as [Calling the kernel](abi.md#the-archive) says.

The kernel does not look inside. The crate `archive` writes the format for `cargo xtask` and reads it for programs.

**Not done:** compression and checksums. The archive cannot be changed while the system runs.

## Format

All numbers have the lowest byte first. They have 64 bits, apart from the last two of an entry, which have 32.

| Bytes | Hold |
|---|---|
| 0 to 7 | `0x6879_6c65_4100_0002`: "hyleA" and the version of this format |
| 8 to 15 | How many files there are, from 0 to 4,096 |
| 16 to 23 | How many bytes all names have together |
| 24 and up | One entry of 24 bytes for each file. Then the names, one directly after the other, in the same order |

An entry:

| Bytes | Hold |
|---|---|
| 0 to 7 | Where the file starts: bytes from the start of the archive |
| 8 to 15 | Its length in bytes. It can be 0 |
| 16 to 19 | The length of its name |
| 20 to 23 | 1 for a file, 2 for a [link](files.md#links), whose contents are its target |

- **A name** has 1 to 255 characters from `!` to `~` in ASCII, so no space. [`files`](files.md#the-tree) takes at most 252 for each part. If one is longer, `init` leaves this file out, and says so in the log. It can have parts with a `/` between two of them, such as `usr/share/awk/a`. No part is empty, `.` or `..`, or has a `:`.
- **The names are in the order of their bytes,** and no two are the same. No name is that of a folder of another one: `usr/a` and `usr/a/b` cannot both be there. So a reader can check all of this in one pass. It is not enough to compare each name with the one before: in `usr/a`, `usr/a-b`, `usr/a/b`, another one lies between.
- **The target of a link** has 1 to 1,024 bytes of UTF-8, without the byte 0.
- **Every file starts at a multiple of 4,096.** So a Page never holds parts of two files. The Pages of the archive have no capability, so whoever starts a program copies it into Pages of its own.
- **The files lie in the order of their entries.** The first one starts at or after the end of the last name. Every other one starts at or after the end of the file before it, which is its start plus its length. This also goes for files of length 0.
- **The size of the archive** is the start plus the length of the last file, or 24 if there are no files.
- The bytes between the names and the first file, and between two files, are 0.

A reader checks an archive completely before it gives out any file. It refuses the whole archive if one of these rules is broken: also for a wrong first number, more than 4,096 files, a kind other than 1 and 2, lengths of names whose sum is not the number in bytes 16 to 23, a file whose end does not fit into 64 bits, or bytes missing or left over at the end. The only exception is the last rule, about bytes that are 0: a reader does not check that. It never reads outside the bytes it was given, whatever they hold.

## Example

An archive with two files, `bin/echo` of 100 bytes and `init` of 9,000 bytes:

| Bytes | Hold |
|---|---|
| 0 to 23 | The header, with the numbers 2 and 12 |
| 24 to 47 | Start 4,096, length 100, 8 and 1 |
| 48 to 71 | Start 8,192, length 9,000, 4 and 1 |
| 72 to 83 | `bin/echoinit` |
| 4,096 to 4,195 | The contents of `bin/echo` |
| 8,192 to 17,191 | The contents of `init` |

The archive has 17,192 bytes.
