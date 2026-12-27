# Summary

# Start here

- [What Hyle is](index.md)
- [Try it out](try-it.md)
- [The big picture](how/index.md)
- [Status](status.md)

# How it works

- [All programs at a glance](how/programs.md)
- [From a key to the screen](how/key-to-screen.md)
- [A message](how/message.md)
- [Permissions](how/permissions.md)
- [How a program starts](how/program-start.md)
- [Memory](how/memory.md)
- [Streams and pipes](how/pipes.md)
- [From `edit` to the disk](how/edit-to-disk.md)
- [A file on a USB stick](how/usb-stick.md)
- [A page from the network](how/network.md)
- [When `bash` starts a command](how/unix-programs.md)
- [Who gets the processor](how/processor.md)
- [What protects what](how/protection.md)
- [How a program gets into the system](how/into-the-system.md)

# Guides

- [Write your first tool](guide/first-tool.md)
- [Write your first server](guide/first-server.md)
- [Start Hyle on a real computer](guide/real-computer.md)

# Reference: the kernel

- [Objects and capabilities](spec/objects.md)
- [Address spaces](spec/address-spaces.md)
- [Threads](spec/threads.md)
- [Processor time](spec/processor-time.md)
- [Untrusted programs](spec/untrusted-programs.md)
- [Messages, signals and faults](spec/messages.md)
- [Devices](spec/devices.md)
- [What a device can reach](spec/device-spaces.md)
- [System calls](spec/syscalls.md)
- [Calling the kernel](spec/abi.md)
- [What the kernel says](spec/kernel-text.md)
- [Invariants](spec/invariants.md)

# Reference: servers and programs

- [The protocol for servers](spec/protocol.md)
- [The memory server](spec/memory-server.md)
- [The process server](spec/process-server.md)
- [Copies of programs](spec/copies.md)
- [The first program](spec/init.md)
- [Streams](spec/streams.md)
- [The file server](spec/files.md)
- [Pipes](spec/pipes.md)
- [Terminals](spec/terminal.md)
- [The shell](spec/shell.md)
- [Unix programs](spec/unix.md)
- [The functions of POSIX](spec/unix-functions.md)
- [The tools](spec/tools.md)
- [The log server](spec/log-server.md)
- [The example server](spec/example-server.md)

# Reference: servers for devices

- [The keyboard](spec/keyboard.md)
- [The screen](spec/screen.md)
- [The clock](spec/clock.md)
- [Power](spec/power.md)
- [PCI Express](spec/pci.md)
- [USB](spec/usb.md)
- [Devices on USB for other programs](spec/usb-devices.md)
- [USB sticks](spec/stick.md)
- [A stick for `/home`](spec/stick-disk.md)
- [The disk](spec/disk.md)
- [Partitions](spec/partitions.md)
- [Network cards](spec/network-cards.md)
- [The network](spec/network.md)
- [Random numbers](spec/random.md)

# Reference: formats, settings and words

- [The archive](spec/archive.md)
- [The start page](spec/start-page.md)
- [Settings](spec/settings.md)
- [Glossary](spec/glossary.md)

# Inside

- [Capabilities and RAM](design/capabilities.md)
- [Booting into the first program](design/boot.md)
- [Threads and address spaces](design/threads.md)
- [Processor time](design/processor-time.md)
- [Messages](design/messages.md)
- [Devices](design/devices.md)
- [What a device can reach](design/iommu.md)
- [The root program](design/root.md)
- [The runtime](design/runtime.md)
- [From a key to the screen](design/terminal.md)
- [From the disk into a program](design/disk.md)
- [From an NVMe disk into a program](design/nvme.md)
- [From `write` to a USB stick](design/stick.md)
- [`/home` on a USB stick](design/stick-disk.md)
- [From a USB keyboard to a key](design/usb.md)
- [From a network cable into a program](design/virtio-net.md)
- [How a file gets to the disk](design/disk-files.md)
- [Pipes](design/pipes.md)
- [From a program to another computer](design/net.md)
- [From a C program to the servers](design/unix.md)
- [Decisions](decisions/index.md)
- [Writing guide](style.md)
