# Start Hyle on a real computer

**Nobody has done this yet.** Hyle has run only in QEMU so far. This page says what you need, what the command does, and what you can expect.

## What you need

- A 64-bit computer from Intel or AMD that starts through **UEFI**, with **Secure Boot** switched off. The bootloader Limine has no signature that the firmware would accept. If Windows is on the computer, have the recovery key of BitLocker at hand before you change this, because Windows can ask for it afterwards.
- Only for [the second way](#install-it): Linux on it, which starts through **GRUB**, and its EFI partition at `/boot/efi`.
- A **keyboard** of one of these two kinds. Both have [the same layouts](../spec/settings.md#settings-of-the-user):
  - PS/2. In most laptops, the one built in is of this kind.
  - [USB](#a-usb-keyboard), at a computer from about 2015 or later.

**Hyle does not write to the disks in your computer,** unless one has [a partition with Hyle's own mark](../spec/partitions.md). It does not make one by itself. Without one, files in `/home` lie in RAM, and are gone when you switch off.

There are two ways:

| | On a USB stick | On the disk of the computer |
|---|---|---|
| Command | [`cargo xtask stick`](#hyle-on-a-usb-stick) | [`cargo xtask laptop`](#install-it) |
| Changes on your computer | None | A folder and an entry in the menu of GRUB |
| Your files | On the stick | In RAM |

## Hyle on a USB stick

```sh
cargo xtask stick
```

This builds an image with the bootloader, the kernel, all programs and an empty `/home`, and prints the command that writes it to a stick. **That deletes everything on the stick,** so look twice at its name. The rest of a larger stick stays unused, unless you say how many MiB you want, as in `cargo xtask stick --size 2048`. That must be less than the stick has. One sold with 4 GB has about 3,800 MiB.

Then start the computer with the stick in it, and choose it in the menu of the firmware. Most computers show that with F12, F10 or Esc.

- **Leave the stick in.** Your files are on it. If you pull it out, `/home` is gone until you restart, also if you plug it in again. The shell goes on after `cd /`.
- What a finished command has written is on the stick, and survives pulling it out or a power cut. A few sticks cannot promise that. The log then has a line with `the stick does not say when files are stored`.
- **It works at another computer too,** with the same files.
- **Do not plug in a copy of the stick at the start.** Hyle cannot know which one you mean, and uses neither. Two sticks with the same image are copies too, so build a new image for each one. **On a computer from before about 2015, this matters most:** it can have ports that Hyle cannot see. If you start from a stick there and a copy is at another port, Hyle takes the copy for the original, and writes to it.
- A second stick with FAT appears as [`/usb`](#a-usb-stick).
- Building the image again makes an empty `/home`, and there is no way yet to put a newer Hyle on the stick without that. To keep your files, copy them to another stick before.

**Before you keep files there for the first time, type `log`,** and look for a line with `stick-disk: /home is on the stick`. Without it, `/home` is in RAM, and everything in it is lost when you switch off. The reason is in the lines that begin with `init:`, `stick-disk:` or `usb/`. Often it is another USB device that Hyle cannot read, such as a dock, a card reader or a disk case. Pull it out, and restart.

## Install it

```sh
cargo xtask laptop
```

This builds a folder with the bootloader, the kernel and all programs. It changes nothing outside of `target`. Then it prints the commands to copy the folder to the EFI partition, to add Hyle to the menu of GRUB, and to remove both again. You run them yourself. Linux stays the first choice in the menu.

## A USB keyboard

[`usb`](../spec/usb.md) is the driver. **Only QEMU has tried it so far,** with a controller and a hub that exist only there. So have a PS/2 keyboard at hand if you can.

| Works | Does not work |
|---|---|
| Keyboards in any port, also behind a hub | Mice and all other devices, except for [sticks](#a-usb-stick) |
| Plugging one in or out while Hyle runs | The lights for Caps Lock, and keys for the volume |
| Up to 8 USB controllers that speak xHCI | Controllers of the older kinds. Some computers from about 2012 to 2014 connect their ports to these |

**Many firmwares imitate a PS/2 keyboard** for one with USB, until a system takes the controller for itself. Hyle does that at each start. If your USB keyboard then does not work, you can leave it to the firmware:

1. Change the line `usb.interrupts` in the file `user/init/system.conf` to `usb.interrupts = none`.
2. Run `cargo xtask laptop` again, and copy the folder as before.

Hyle then touches no USB controller, so **it cannot use sticks either:** no `/usb`, and no `/home` on a stick. `cargo xtask stick` refuses this setting, because all files would be lost at the end. Whether the firmware imitates a keyboard, and how well, is up to the firmware.

## A USB stick

**No real stick has been tried yet.** So use one whose files you also have somewhere else.

While a stick is plugged in, its files are in the folder `/usb`. Without one, there is no such folder. The programs [`stick`](../spec/stick.md) and `usb` do the work.

| Works | Does not work |
|---|---|
| The file system FAT, which most small sticks have when they are bought | exFAT, which many sticks with more than 32 GB have, and NTFS |
| One stick at a time | A second one. Hyle ignores it until you pull it out and plug it in again |
| Reading, writing and removing files, and making folders | Making a new file system, and repairing one |

**When you can pull it out:** as soon as the last program that has written to it has ended. Its data is on the stick then. If you wait one second more, the stick is also marked as clean. Otherwise another computer may offer to check it, but nothing is lost.

**If you pull it out while a program writes,** that file can be incomplete. The other files usually stay as they are, but that is not certain.

**Example:** `cp notes /usb` copies a file to the stick. When the shell shows its next line, count to two, and pull the stick out.

If `/usb` does not appear, type `log`. The lines that begin with `stick:` say why.

With `usb.interrupts = none`, as above, there are no sticks either.

## What you see

The kernel writes one line for each step of the boot, until the shell appears. After `starting the first program`, Hyle touches all of the RAM once. In QEMU, that took 0.12 seconds for each GiB, so with 16 GiB expect a pause of about 2 seconds there.

| What happens | What it means | What to do |
|---|---|---|
| The shell appears | It works | Type `log` to read what the kernel and the servers have written. `shutdown` switches the computer off |
| The shell appears, but the USB keyboard does nothing | `usb` does not know the controller or the keyboard, or has crashed | Try another port, and then `usb.interrupts = none`, as above. With a second keyboard, look for `usb/1` in what `log` shows |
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
