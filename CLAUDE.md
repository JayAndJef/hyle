# Rules for agents

Read `docs/status.md` first. Read `docs/style.md` before writing docs or comments.

## Commands

- `cargo xtask check` before a commit: the quick gates, about a minute. For docs alone, the gates `prose` and `docs` are enough.
- `cargo xtask gate miri` only after a major change to Rust code, about 10 minutes. Major means new features, changes to `unsafe` code or `mem.rs`, and changes to how objects are made, linked or destroyed. Renames, new types, tests, tools and docs are not.
- `cargo xtask ci` before a milestone closes or a pull request is merged, because GitHub does not run it: every gate, about half an hour. Adds Miri, Kani, the random sequences, QEMU and the legacy build.
- `cargo xtask gate <name>` for one gate. Full logs are in `target/xtask/<name>.log`.

## Rules

- **Never weaken a spec, invariant, test or proof to make something pass.** Stop and report the conflict.
- Change only the files your task names.
- Changes to `docs/spec/` or `crates/kcore/src/invariants.rs` go in a commit of their own.
- Only the lead session runs QEMU, one VM at a time. Several at once have crashed the laptop.
- `kcore` decides and `kernel` carries it out. If logic can live in `kcore`, it does.
- In `kcore`, `unsafe` appears only in `mem.rs`. Avoid `dyn`, function pointers, closures and complex generics there, because Verus supports only part of Rust. Tests may use them.
- A change in behaviour updates its docs in the same commit.
- No new dependency in `kcore` or `abi` without an entry in `docs/decisions/index.md`.
- Never read or copy seL4's kernel source. Its manual and papers are fine.
- Leave `legacy/` alone, apart from build fixes.

## When stuck

After three failed attempts at the same problem, stop. Write what you tried and why it failed under "Tried and failed" in `docs/status.md`, and report back.
