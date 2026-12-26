<img width="484" alt="image" src="https://github.com/user-attachments/assets/ed168ce7-958d-4af1-910c-6bfe64213029" />

# Hyle

A microkernel in Rust for 64-bit x86, in the style of seL4. It is at an early stage: see [Status](docs/status.md).

## Build and run

**[Try it in your browser](https://jayandjef.github.io/hyle/try/)**, or build it yourself. You need `rustup`, `git`, a C linker, `xorriso` and `qemu-system-x86_64`.

```sh
cargo xtask run
```

This opens Hyle in a window. Type `help` there. `cargo xtask qemu` boots the program that tests the kernel instead.

`cargo xtask` lists the other commands. Some need more tools:

| Command | Also needs |
|---|---|
| `cargo xtask docs` | `cargo install --locked mdbook@0.5.4` |
| `cargo xtask check` | The above |
| `cargo xtask web` | `curl`, `gzip`, `python3` with `venv`, `ninja`, `autoconf`, `automake`, `libtool`, `pkg-config` and the tools of glib, such as `glib-mkenums` |
| `cargo xtask ci` | The above, `curl`, `tar`, Miri: `rustup toolchain install nightly-2026-12-01 -c miri,rust-src`, and Kani: `cargo install --locked kani-verifier@0.69.0`, then `cargo kani setup` |

`cargo xtask docs` builds the documentation as a website in `target/site`. GitHub can publish the same site: [`pages.yml`](.github/workflows/pages.yml) says how to turn that on.

## The previous kernel

This repository began as a hand-written kernel called locOS. It stays in git under the tag `legacy-monolith`, with its framebuffer console, keyboard, PCIe, NVMe and USB code.
