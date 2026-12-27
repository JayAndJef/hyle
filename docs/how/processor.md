# Who gets the processor

Hyle uses one processor, so only one program runs at a time. The kernel divides the time into **periods** of 100 ms. Each server and each shell has a **share:** a part of every period on which it can count.

In the picture, the upper bar shows the shares that are built in, on a computer without USB and without a network card. With a USB controller, the drivers for USB have 2 ms together, and `stick` has 1.2. With a network card, `random`, `net` and `virtio-net` have 3.2 together. Either of the two leaves 11.7 ms for each shell, and both leave 10.9. The lower one shows an example, worked out from the rules and not measured: three programs compute without end in terminal 1, and one in terminal 2. Look at the first 25 ms of it. The "7 others" are `log`, `clock`, `keyboard`, `pipes`, `init`, `pci` and `power`.

![The upper bar divides 100 ms: each shell has 12.5 ms, each terminal 2.5 ms, files 7, disk 6, screen 6, the root program 5, seven others together 15, and 1 is free. In the lower bar, the two terminals use up their 12.5 ms each in the first 25 ms, and take turns in the other 75 ms.](../pictures/processor.svg)

1. **At first, everybody is covered** by a share that has time left. Programs with the same priority take turns of 10 ms.
2. **After 22.5 ms, the share of `shell/1` is used up.** Its programs `a` and `b` have run for 12.5 ms together. Now only the program in terminal 2 is covered, so it runs.
3. **After 25 ms, both shares are used up.** Nobody else wants to run, so the rest is **spare time.** It costs nothing, and all four take turns.
4. **After 100 ms,** each share has its whole amount again.

So three programs do not get three times as much of what is guaranteed. **Everything that a shell starts uses the share of this shell.**

If a server gets work in the spare time, it runs at once, because its share still has time left. That is why you can type and see the letters while `spin` runs.

## Priorities

Each program also has a priority. Among those that are covered, the highest one runs first. All tools have 20, a shell has 40, and `files` has 52. On its own, a priority would be dangerous: a server that hangs would keep the computer for itself. With its share used up, it comes after all who have time left.

The number that `nice` sets on Linux says only how the time is divided among those who want it now. A share is a promise. On Linux, `cpu.max` of a control group comes near to it, but that is an upper limit. Here, whoever has used up a share can still have spare time.

## Who pays while a server works

`cat` asks `files` for a part of a file, and `files` works for 2 ms. **`cat` pays:** the time is taken from the share of its shell, as if it had done the work itself. Otherwise one terminal could use up the time of `files`, which all need.

| Left of the shell's share | Who pays for `files` |
|---|---|
| Something | The shell |
| Nothing | `files`, with its own 7 ms in each period |

The second row keeps things going: `files` can finish the request, and serve the next client.

## Look at it yourself

`ps` shows the share of each server and shell in percent, and how long it has run. The numbers are in `user/init/system.conf`.

## Exact pages

- [Processor time](../spec/processor-time.md) has all rules, also about servers that ask other servers.
- [The first program](../spec/init.md#what-it-starts) lists priorities and shares.
- [Design: processor time](../design/processor-time.md) shows how the kernel finds the next program quickly.
