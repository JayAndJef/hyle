# The keyboard

The keyboard server turns what keyboards send into keys. It serves the PS/2 keyboard itself, and [the drivers for USB](usb.md) tell it what happens on theirs. It is an ordinary program, offers the service `keyboard`, and speaks protocol 9, version 2. This page also fixes the [number of each key](#keys), which [the screen](screen.md) and [the terminals](terminal.md) use too.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** keys that change the next one such as `´`, the lights for Caps Lock, and telling when a key is let go. On a computer without the old PS/2 controller, the server goes on with USB keyboards alone.

## Who may use it

Whoever may connect to the name `keyboard`. `init` allows that only to the screen server and to `usb/1` to `usb/8`. **Whoever may connect can also type,** with [`key`](#key).

The server gives keys to one client, the listener. If it ends, another one can take its place.

`init` hands the server the ports 0x60 to 0x64 and the interrupt 1. The port 0x64 can also restart the computer, so the server must be trusted that far.

## Keys

A key is one number of 64 bits:

| Bits | Hold |
|---|---|
| 0 to 31 | The code of the key |
| 32 | 1 if Shift was held down |
| 33 | 1 if Ctrl was held down |
| 34 | 1 if Alt was held down |
| 35 to 63 | 0 |

**A code below `0x11_0000`** is a character of Unicode. Shift and Caps Lock are already in it: Shift and `a` give `A`, with bit 32. Ctrl and Alt do not change it: Ctrl and `c` give `c`, with bit 33. With Caps Lock on, they give `C`, with bit 33. Four keys use the characters that they have in ASCII: Backspace is 8, Tab is 9, Enter is 10 and Escape is 27.

**A code from `0x11_0000` on** is a key without a character:

| Code | Key | Code | Key |
|---|---|---|---|
| `0x11_0001` | Up | `0x11_0006` | End |
| `0x11_0002` | Down | `0x11_0007` | Page Up |
| `0x11_0003` | Left | `0x11_0008` | Page Down |
| `0x11_0004` | Right | `0x11_0009` | Insert |
| `0x11_0005` | Home | `0x11_000a` | Delete |

F1 to F12 are `0x11_0011` to `0x11_001c`. No key has the number 0. The server ignores all other keys, and Shift, Ctrl, Alt and Caps Lock alone. The keys of the number block give what is printed on them, as if Num Lock were always on.

**With other layouts than `us`,** the right Alt key is AltGr. It chooses the third character of a key, such as `{` on a German keyboard, and does not count as Alt.

A key that is held down comes again and again. A PS/2 keyboard does that by itself, and [`usb`](usb.md#keyboards) does it for the others. Caps Lock changes only once until it is let go.

**Each keyboard counts for itself.** Shift on one of them does not change the keys of another, and neither does Caps Lock. All keyboards at one USB controller count as one. All of them have the same layout, and their keys come in the order in which they were pressed.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x9_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 16 | `0x9_0010` | [`listen`](#listen) | Says where the client hears of keys |
| 17 | `0x9_0011` | [`next_key`](#next_key) | Returns a key |
| 18 | `0x9_0012` | [`key`](#key) | Says that a key was pressed or let go |

There is no `buffer`, no operation waits, and the protocol has no errors of its own. Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0.

## listen

| | Word 1 | Word 2 | Word 3 | Word 4 | Capability |
|---|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 | A Notification with the Write right |
| Answer | 0 | 0 | 0 | 0 | |

It follows [the rules for signals](protocol.md#hearing-of-something-later). The server signals when there is a new key.

Errors, in order: no capability has arrived, or it cannot be signalled: `InvalidArgument` with 5. Another program is the client: `LimitReached`.

## next_key

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | The key that was pressed first, or 0 if there is no other | 0 | 0 | 0 |

The server keeps 64 keys that nobody has asked for. Further ones are lost.

Error: the caller has not called `listen`: `NotAllowed`.

## key

| | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | The number of the key | 1 if it was pressed, 0 if it was let go | 0 | 0 |
| Answer | 0 | 0 | 0 | 0 |

The number is the one that the USB specification gives to the key, in its "HID Usage Tables", page 7. It names the place on the keyboard, and the layout makes a character of it: `0x04` is the key that has `a` on an American keyboard, and `0xe0` to `0xe7` are Ctrl, Shift, Alt and "Windows" on the left and on the right.

- A key that is pressed again without being let go counts as [held down](#keys), like the repetitions of a PS/2 keyboard.
- A number that this page has no key for is ignored, and so is the end of a key that was not pressed. Both are no errors.
- **If the caller ends, all its keys count as let go,** and its Caps Lock is off.

The server remembers up to 8 callers, also those of which it has ignored every key. A caller that has ended needs no place, and what it is answered does not matter.

Errors, in order: the number is above 255: `InvalidArgument` with 1. Word 2 is above 1: 2. There are 8 other callers: `LimitReached`.

## Settings

The server expects a [start page](start-page.md#settings-for-servers) with this setting:

| Name | Means | Built in |
|---|---|---|
| `layout` | Which characters the keys have: `us`, `uk`, `de`, `fr`, `dvorak` or `colemak` | `us` |

## Example

Somebody holds Ctrl, presses `c`, and then presses Up alone.

| Step | Program | What happens |
|---|---|---|
| 1 | Screen server | `listen`, with a Notification |
| 2 | Keyboard server | Signals once at the start |
| 3 | Screen server | `next_key()` returns 0 |
| 4 | Keyboard server | The keyboard interrupts, and it signals. This can happen once or twice |
| 5 | Screen server | `next_key()` returns `0x2_0000_0063`, then `0x11_0001`, then 0 |
| 6 | `usb/1` | `key(0xe1, 1)` and `key(0x04, 1)`: somebody presses the left Shift and `a` on a USB keyboard |
| 7 | Keyboard server | Signals |
| 8 | Screen server | `next_key()` returns `0x1_0000_0041`, an `A` with Shift, then 0 |
