<img width="484" alt="image" src="https://github.com/user-attachments/assets/ed168ce7-958d-4af1-910c-6bfe64213029" />

# locOS

A microkernel in Rust for 64-bit x86, in the style of seL4. It is at an early stage: see [Status](docs/status.md).

## Build and run

You need `rustup`, `git`, a C linker, `xorriso` and `qemu-system-x86_64`.

```sh
cargo xtask run
```

This opens locOS in a window. Type `help` there. `cargo xtask qemu` boots the program that tests the kernel instead.

`cargo xtask` lists the other commands. Some need more tools:

| Command | Also needs |
|---|---|
| `cargo xtask docs` | `cargo install --locked mdbook@0.5.4` |
| `cargo xtask check` | The above |
| `cargo xtask ci` | The above, `make`, `curl`, `tar`, Miri: `rustup toolchain install nightly-2026-12-01 -c miri,rust-src`, and Kani: `cargo install --locked kani-verifier@0.69.0`, then `cargo kani setup` |

`cargo xtask docs` builds the documentation as a website in `target/site`. GitHub can publish the same site: [`pages.yml`](.github/workflows/pages.yml) says how to turn that on.

## The previous kernel

The original hand-written kernel is in `legacy/`, with its framebuffer console, keyboard, PCIe and NVMe code. Build it with `make -C legacy`. It has known bugs that will not be fixed, and sometimes hangs while booting.
