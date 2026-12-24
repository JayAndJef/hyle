# The archive

The archive is one file that holds several others, such as programs. The bootloader loads it with the kernel, because no driver can read a disc yet at that time. The first program finds it in its memory, as [Calling the kernel](abi.md#the-archive) says.

The kernel does not look inside. The crate `archive` writes the format for `cargo xtask` and reads it for programs.

**Not done:** folders, compression and checksums. The archive cannot be changed while the system runs.

## Format

All numbers have 64 bits, with the lowest byte first.

| Bytes | Hold |
|---|---|
| 0 to 7 | `0x6c6f_634f_5341_0001`: "locOSA" and the version of this format |
| 8 to 15 | How many files there are, from 0 to 256 |
| 16 and up | One entry of 40 bytes for each file |

An entry:

| Bytes | Hold |
|---|---|
| 0 to 23 | The name, filled up with zeros |
| 24 to 31 | Where the file starts: bytes from the start of the archive |
| 32 to 39 | Its length in bytes. It can be 0 |

- **A name** has 1 to 24 characters from `!` to `~` in ASCII, so no space. No two files have the same name.
- **Every file starts at a multiple of 4,096.** So a Page never holds parts of two files. The Pages of the archive have no capability, so whoever starts a program copies it into Pages of its own.
- **The files lie in the order of their entries.** The first one starts at or after the end of the last entry. Every other one starts at or after the end of the file before it, which is its start plus its length. This also goes for files of length 0.
- **The size of the archive** is the start plus the length of the last file, or 16 if there are no files.
- The bytes between the entries and the first file, and between two files, are 0.

A reader checks an archive completely before it gives out any file. It refuses the whole archive if one of these rules is broken: also for a wrong first number, more than 256 files, a name with anything but zeros after its end, a sum that does not fit into 64 bits, or bytes missing or left over at the end. The only exception is the last rule, about bytes that are 0: a reader does not check that. It never reads outside the bytes it was given, whatever they hold.

## Example

An archive with two files, `init` of 9,000 bytes and `echo` of 100 bytes:

| Bytes | Hold |
|---|---|
| 0 to 15 | The header, with the number 2 |
| 16 to 55 | `init`, start 4,096, length 9,000 |
| 56 to 95 | `echo`, start 16,384, length 100 |
| 4,096 to 13,095 | The contents of `init` |
| 16,384 to 16,483 | The contents of `echo` |

The archive has 16,484 bytes.
