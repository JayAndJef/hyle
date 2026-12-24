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
- **Every file starts at a multiple of 4,096,** after the last entry, and lies completely inside the archive. So a Page never holds parts of two files, and a program can be mapped from the archive directly.
- The files lie in the order of their entries and do not overlap. A file of length 0 can start where the next one does.
- The bytes between the entries and the files, and between two files, are 0. A reader need not check that.

The archive ends with the last byte of its last file. Without any file, it ends after the header.

A reader must refuse an archive that breaks one of these rules, apart from the one about bytes that are 0. It must never read outside the bytes it was given, whatever they hold.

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
