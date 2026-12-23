<img width="484" alt="image" src="https://github.com/user-attachments/assets/ed168ce7-958d-4af1-910c-6bfe64213029" />

# locOS

A microkernel in Rust for 64-bit x86, in the style of seL4. It is at an early stage: see [Status](docs/status.md).

## Build and run

You need `rustup`, `git`, `xorriso` and `qemu-system-x86_64`.

```sh
cargo xtask qemu
```

`cargo xtask` lists the other commands. `cargo xtask docs` builds the documentation site, which needs `mdbook`.

## The previous kernel

The original hand-written kernel is in `legacy/`, with its framebuffer console, keyboard, PCIe and NVMe code. Build it with `make -C legacy`.
