<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/pictures/banner-dark.svg">
  <img alt="Hyle: four letters that fit between grey blocks" src="docs/pictures/banner-light.svg">
</picture>

# Hyle

A microkernel in Rust for 64-bit x86, in the style of seL4. Parts of it are formally verified, but the kernel as a whole is not.

[![Hyle in 70 seconds: bash starts, vim writes a small C program, make builds it, diff, find, awk and tar run, and fetch gets a page from the internet](docs/pictures/unix-programs.gif)](https://jayandjef.github.io/hyle/try/)

## Build and run

**[Try it in your browser](https://jayandjef.github.io/hyle/try/)**, or build it yourself. You need `rustup`, `git`, a C linker, `xorriso` and `qemu-system-x86_64`. The tests also need `sfdisk`, `dosfstools` and `mtools`.

```sh
cargo xtask run
```

This opens Hyle in a window. Type `help` there.

**With `bash`, `vim`, `make` and the other programs from the recording:**

```sh
cargo xtask unix
cargo xtask run --unix --network
```

The first command gets their sources from the internet and builds them, which takes some minutes and needs `bwrap`. Then type `allow network bash` in the window. With `bash` alone, it cannot reach the network. [In the browser](https://jayandjef.github.io/hyle/try/), the second button starts Hyle with these programs, but without a network.

## Why the name?

> Hyle: whatever receives form or determination from outside itself

As Aristotle once said...
