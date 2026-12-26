# How a program starts

You type `ls -l` in terminal 1. The shell, program 20, reads the file `/bin/ls` and builds a new program from it, piece by piece. In this example, the new one has the number 31.

The picture shows all requests that matter, in their order. From step 2 to step 8, the new program exists but does not run.

```mermaid
sequenceDiagram
    autonumber
    participant F as files
    participant T as terminal/1
    participant H as shell/1
    participant R as Root program
    participant L as ls
    H->>F: read /bin/ls
    H->>R: create → 31
    H->>R: fill: code and data
    H->>R: allow: four services
    H->>F: admit_to 31
    H->>T: admit 31
    H->>R: fill: start page
    H->>R: begin 31
    R-->>L: runs
    L->>F: list
    L->>T: write
    L->>R: exit 0
    R-->>H: signal
```

| Step | What it does |
|---|---|
| 1 | The shell gets the whole file into its own memory |
| 2 | The new program gets a limit for its memory and the priority 20 |
| 3 | The root program copies the parts of the file into Pages of the new one |
| 4 | It may connect to `files`, `clock`, `pipes` and `terminal/1`, and to [nothing else](permissions.md) |
| 5 | `files` will show it all files, with the same current folder as the shell |
| 6 | It may read from the terminal and print there |
| 7 | [See below](#how--l-arrives) |
| 8, 9 | The root program starts it |
| 10 to 12 | `ls` does its work, and ends with the code 0 |
| 13 | The shell hears of the end, and asks for the code. `$?` is 0 |

## How `-l` arrives

The kernel knows nothing about arguments. The shell writes them into a Page of the new program, the **start page**, and `begin` passes on its address. It also says where the three streams lead:

| Part of the page | Holds |
|---|---|
| `stdin` | Stream 1 of `terminal/1` |
| `stdout`, `stderr` | Stream 2 of `terminal/1` |
| Words | `ls`, `-l` |

Before `main` runs, a piece of code in `ls` itself reads this page. It belongs to [the runtime](into-the-system.md#what-the-runtime-is), the library in every program. `main` gets the words, and decides what `-l` means.

For `ls -l > a.txt`, only the row `stdout` differs: it names a stream of `files`. `ls` prints in the same way.

## The difference to `fork` and `exec`

| | Linux | locOS |
|---|---|---|
| How | `fork` copies the shell. Then `exec` replaces the program in the copy | The shell makes an empty program and fills it |
| Who reads the file | The kernel | The shell |
| What the new one gets | All open files and permissions of the shell, unless somebody closes them | Nothing, apart from what the shell gives it |
| If a step fails | The copy has to end itself | The shell stops a program that has never run |

So forgetting something is harmless here: the tool can do too little, and not too much.

## Exact pages

- [The process server](../spec/process-server.md) lists `create`, `fill`, `allow` and `begin`.
- [The start page](../spec/start-page.md) shows this page byte by byte.
- [Commands](../spec/shell.md#commands) says what the shell gives to each program.
