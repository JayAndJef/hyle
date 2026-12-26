# Start Hyle on a real computer

**Nobody has done this yet.** Hyle has run only in QEMU so far. This page says what you need, what the command does, and what you can expect.

## What you need

- A 64-bit computer from Intel or AMD that starts through **UEFI**, with **Secure Boot** switched off. The bootloader Limine has no signature that the firmware would accept.
- Linux on it, which starts through **GRUB**, and its EFI partition at `/boot/efi`.
- A keyboard that the firmware shows as **PS/2**, as most laptops do for the one built in. There is no driver for USB.

**Hyle does not touch your disks.** It knows only the disks of virtual computers. So files in `/home` lie in RAM, and are gone when you switch off.

## Install it

```sh
cargo xtask laptop
```

This builds a folder with the bootloader, the kernel and all programs. It changes nothing outside of `target`. Then it prints the commands to copy the folder to the EFI partition, to add Hyle to the menu of GRUB, and to remove both again. You run them yourself. Linux stays the first choice in the menu.

## What you see

The kernel writes one line for each step of the boot, until the shell appears. After `starting the first program`, Hyle touches all of the RAM once. In QEMU, that took 0.12 seconds for each GiB, so with 16 GiB expect a pause of about 2 seconds there.

| What happens | What it means | What to do |
|---|---|---|
| The shell appears | It works | Type `log` to read what the kernel and the servers have written. `shutdown` switches the computer off |
| "Hyle has stopped, and cannot go on." | The kernel has found a mistake, or `init` has ended. The reason is below that line | Take a photo, and hold the power button |
| The lines of the kernel stay, and no shell comes | A program waits for something, or the driver of the screen does not work. Nobody can say why on the screen | Take a photo of the last line |
| The screen stays black, or shows only the bootloader | The kernel was not started, or stopped before it knew the screen, or cannot use this screen | Check Secure Boot. If there is a serial port, it has the reason |
| `shutdown` says "Hold the power button." | The kernel did not find out [how this computer switches off](../spec/abi.md#switching-off), or it did not obey | Hold the power button |

**Example:** without `init` in the archive, the screen shows this. The dots stand for more lines of the kernel:

```text
Hyle has stopped, and cannot go on.

ERROR program stopped: invalid instruction (6), instruction 0x413c58, error code 0x0
ERROR the first program has stopped: the archive has no init

The last lines of the kernel:
hyle: booted
…
hyle: starting the first program

Hold the power button to switch off.
```

[Text of the kernel](../spec/kernel-text.md) has the exact rules for this picture.
