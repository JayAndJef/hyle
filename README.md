<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/pictures/banner-dark.svg">
  <img alt="Hyle: four letters that fit between grey blocks" src="docs/pictures/banner-light.svg">
</picture>

# Hyle

A microkernel in Rust for 64-bit x86, in the style of seL4. Parts of it are formally verified, but the kernel as a whole is not.

[![The shell of Hyle: a pipe, a crash that ends only one program, and the servers in the list of ps](docs/pictures/shell.png)](https://jayandjef.github.io/hyle/try/)

## Build and run

**[Try it in your browser](https://jayandjef.github.io/hyle/try/)**, or build it yourself. You need `rustup`, `git`, a C linker, `xorriso` and `qemu-system-x86_64`. The tests also need `sfdisk`, `dosfstools` and `mtools`.

```sh
cargo xtask run
```

This opens Hyle in a window. Type `help` there.

## Why the name?

> Hyle: whatever receives form or determination from outside itself

As Aristotle once said...
