# From a key to the screen

Somebody presses `l` in terminal 1, while the shell there waits for a command. Four programs and the kernel take part until the letter is on the screen.

On Linux, all of this happens in the kernel: the driver of the keyboard, the terminal (the TTY) and the text console. Here, each part is an ordinary program. If one crashes, the computer goes on, and [`init`](../spec/init.md#when-a-program-ends) starts it again.

Read the picture from top to bottom. A solid arrow is a request, and `→ l` behind it is the answer. A dashed arrow is a **signal**: it carries no data and says only "ask me".

```mermaid
sequenceDiagram
    participant K as Kernel
    participant B as keyboard
    participant S as screen
    participant T as terminal/1
    participant H as shell/1
    K-->>B: interrupt 1
    B-->>S: signal
    S->>B: next_key → l
    S-->>T: signal
    T->>S: next_key → l
    T-->>H: signal
    H->>T: next_key → l
    H->>T: write "l"
    T->>S: draw 1 cell
    Note over S: writes 288 pixels
```

## What each one decides

| Program | Decides |
|---|---|
| `keyboard` | Which key belongs to the byte `0x26` from the hardware. That depends on the layout, such as `us` or `de` |
| `screen` | Which terminal gets the key: the visible one. It keeps Alt+1 to Alt+4 for itself, which change that |
| `terminal/1` | Whether the key goes to a program at once, or joins a line that `read` returns after Enter |
| `shell/1` | What the key means in its line: a letter, a completion with Tab, or an older line with Up |

**With a USB keyboard, only the beginning is different.** The driver [`usb/1`](../spec/usb.md) hears of the key from the USB controller, and tells `keyboard` with a request. Everything from the signal to `screen` on is the same.

**The letter appears only because the shell prints it.** The way down is the usual way of all text: `write` to the terminal, and `draw` to the screen. On a screen with 1,280 × 800 pixels, a character has 12 × 24 of them, which are 288.

## Why signals go one way and requests the other

A request waits for its answer. If `keyboard` sent the key to `screen` with a request, it would have to wait until `screen` answers. If `screen` hung, `keyboard` would hang too.

A signal never waits. So a server signals its client, and the client asks when it has time. All solid arrows in the picture go from a client to a server that is nearer to the hardware, and no two programs can wait for each other.

## When a tool reads

While `cat` runs, the terminal reads by lines. It shows the letters by itself, and handles Backspace. `cat` has called `read` once and sleeps until somebody presses Enter. Ctrl+C is no text: the terminal signals the shell, and the shell stops `cat`.

## Exact pages

- [Design: from a key to the screen](../design/terminal.md) has the same steps with more detail, and Ctrl+C.
- [The keyboard](../spec/keyboard.md), [the screen](../spec/screen.md) and [terminals](../spec/terminal.md) list every request.
- [Hearing of something later](../spec/protocol.md#hearing-of-something-later) has the rules for signals.
