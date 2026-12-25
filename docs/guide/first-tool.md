# Write your first tool

This page adds a program to `/bin`: `lines`, which counts the lines of files. At the end, `lines poem` in a terminal prints `2 poem`.

You need to know what a [stream](../spec/streams.md) is. A tool is a client of servers and offers nothing itself. For a program that others can ask, see [Write your first server](first-server.md).

**What a tool gets from whoever starts it:** its words, a current folder, and the three streams `stdin`, `stdout` and `stderr`. They are in its [start page](../spec/start-page.md), and the library reads them.

**Not done:** nothing builds a tool outside this repository, and locOS cannot compile one itself.

## 1. Write what it does

Every tool stands in [the table of tools](../spec/tools.md). Add yours there first:

```markdown
| `lines files` | Says how many lines each file has |
```

If Linux has a tool with this name, yours has to behave in the same way.

## 2. Write the function

A tool is a function in the crate `tools`. It gets a `Command`, which has the streams and the way to all servers, and the words of the line. It returns the result: 0 if everything has worked.

**`user/tools/src/lines.rs`**

```rust,ignore
//! `lines`.

use alloc::format;

use protocol::Failure;
use runtime::command::Command;
use runtime::files::Files;
use runtime::root::RootCalls;

use crate::tool::Tool;

/// Prints how many lines each file has.
pub fn lines<'w, C: RootCalls>(command: &Command<C>, words: impl Iterator<Item = &'w str>) -> u64 {
    let tool = Tool::new("lines", command);
    let Some(arguments) = tool.read(words, "") else {
        return tool.result(false);
    };
    if arguments.values.is_empty() {
        tool.complain("the name of a file is missing");
        return tool.result(false);
    }
    let mut out = command.stdout();
    let mut is_done = true;
    for path in arguments.values {
        match tool.files().and_then(|files| count(files, path)) {
            Ok(count) => out.add(format!("{count} {path}\n").as_bytes()),
            Err(failure) => {
                tool.report(path, failure);
                is_done = false;
            }
        }
    }
    let has_arrived = tool.finish(out);
    tool.result(has_arrived && is_done)
}

/// Counts the lines of one file.
fn count<C: RootCalls>(files: Files<'_, C>, path: &str) -> Result<usize, Failure> {
    let contents = files.read_all(path)?;
    Ok(contents.iter().filter(|byte| **byte == b'\n').count())
}
```

What the parts do:

| Part | Does |
|---|---|
| `Tool::new` | Remembers the name, which stands before every message |
| `tool.read(words, "")` | Takes options apart. `""` means that there are none, and `"lr"` would allow `-l` and `-r`. With `"n:"`, `-n` has a value, as in `-n 5` |
| `tool.files()` | Connects to the file server. `tool.link("clock")` does the same for any other service |
| `command.stdout()` | Collects text, and sends it when there is enough |
| `tool.report` | Says on `stderr` why a request has failed, in words |
| `tool.finish(out)` | Sends the rest, and says whether all of it has arrived |
| `tool.result` | Returns 0 or 1. If the output leads to [a pipe without a reader](../spec/pipes.md#when-nobody-reads), it is 141, so every tool ends with it |

**For large files, there is more:** `Inputs` in `input.rs` reads piece by piece, also from `stdin`, and `Output` in `output.rs` collects what is printed. `wc` in `count.rs` is a short example of both.

**After a mistake, it goes on with the next file,** but the result is 1 in the end. All tools do that.

`C` is what sends the requests. In locOS that is the kernel, and in a test a stand-in.

In `user/tools/src/lib.rs`, add `mod lines;` and `pub use lines::lines;`.

## 3. Make a program of it

**`user/tools/src/bin/lines.rs`**

```rust,ignore
//! The program `lines`: counts the lines of files.
#![no_std]
#![no_main]

runtime::command!(tools::lines);
```

`command!` makes the first instruction of the program. It reads the start page, calls the function, and ends the program with the result.

Cargo has to know the program too. In `user/tools/Cargo.toml`:

```toml
[[bin]]
name = "lines"
path = "src/bin/lines.rs"
required-features = ["program"]
test = false
```

## 4. Test it without locOS

The tests run on your own system, with the real file server and a small shell. **`user/tools/tests/tools/lines.rs`**

```rust,ignore
//! `lines`.

use crate::world::{World, ran};

#[test]
fn lines_counts_each_file_and_goes_on_after_a_mistake() {
    let world = World::new();
    world.write("poem", b"one\ntwo\n");
    world.write("empty", b"");
    assert_eq!(
        world.run("lines poem empty"),
        ran(0, "2 poem\n0 empty\n", "")
    );
    let message = "lines: none: not found\n";
    assert_eq!(world.run("lines none poem"), ran(1, "2 poem\n", message));
    world.fails("lines", "lines: the name of a file is missing");
    world.fails("lines -x poem", "lines: -x: there is no such option");
}
```

`run` returns the result, what is on `stdout`, and what is on `stderr`. `fails` expects this one message and the result 1.

Add `mod lines;` to `main.rs` beside it, and the tool to the function `start` in `world.rs`:

```rust,ignore
"lines" => tools::lines(command, all),
```

Then run `cargo test -p tools lines`.

## 5. Put it into locOS

`TOOLS` in `xtask/src/qemu.rs` lists all files for `/bin`. Add `"lines"`, and raise the number in its type by one. Then start locOS with `cargo xtask run`:

```text
/home$ echo one > poem; echo two >> poem
/home$ lines poem
2 poem
/home$ lines none; echo $?
lines: none: not found
1
```

**The shell gives a tool only what every tool needs:** all files that the shell itself sees, the clock, and the terminal. If yours needs more, such as the list of all programs, the shell must know that. [Commands](../spec/shell.md#commands) says which ones get more.

Before you commit, run `cargo xtask check`.
