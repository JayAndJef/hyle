<img width="484" alt="image" src="https://github.com/user-attachments/assets/ed168ce7-958d-4af1-910c-6bfe64213029" />

# Hyle

A microkernel in Rust for 64-bit x86, in the style of seL4. Parts of it are formally verified, but the kernel as a whole is not.

## Build and run

**[Try it in your browser](https://jayandjef.github.io/hyle/try/)**, or build it yourself. You need `rustup`, `git`, a C linker, `xorriso` and `qemu-system-x86_64`.

```sh
cargo xtask run
```

This opens Hyle in a window. Type `help` there.

## Why the name?

> Hyle: whatever receives form or determination from outside itself

As Aristotle once said...
