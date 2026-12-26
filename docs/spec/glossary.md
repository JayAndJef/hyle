# Glossary

The names used in the code and in these pages. The last column gives seL4's name where it differs, for readers of its manual.

| Name | Meaning | seL4 |
|---|---|---|
| **Kernel object** | A piece of RAM that the kernel uses for one purpose, such as a thread. Programs cannot read or write it directly, except for a Page | |
| **Capability** | A record that names one object and says what its holder may do with it. Only the kernel can create or change one | |
| **Slot** | A 64-byte place that holds one capability or is empty | CTE |
| **CapTable** | An object that is an array of slots. A program names a slot by its index | CNode |
| **Untyped** | An object that is free RAM, waiting to be turned into other objects | |
| **Retype** | To turn part of an Untyped into new objects | |
| **Page** | A 4 KiB object that programs can map, read and write | Frame |
| **PageTable** | An object that holds part of the map from a program's addresses to Pages | Paging structure |
| **AddressSpace** | The object at the top of that map. A Thread runs in one | VSpace |
| **IOMMU** | The part of a computer that limits which RAM a device can reach | The same, SMMU on Arm |
| **[DeviceSpace](device-spaces.md)** | The AddressSpace of a device | IOSpace |
| **Map, unmap** | To make a Page or PageTable part of an address space, or to undo that | |
| **Vector registers** | Wide registers that hold several numbers at once: 16 bytes with SSE, 32 with AVX, 64 with AVX-512 | |
| **Base of `fs` or `gs`** | An address that the processor adds to every access through `fs` or `gs`. Programs keep the data of one Thread there | |
| **Priority** | A number from 0 to 63 that says which Thread runs first. Higher runs first | |
| **Thread** | An object that runs code: saved registers, a priority and a state | TCB |
| **Endpoint** | An object where a sending thread and a receiving thread meet | |
| **Notification** | An object that records signals until a thread collects them | |
| **Reply** | An object that remembers which thread is waiting for an answer | |
| **Rights** | The part of a capability that says which uses are allowed | |
| **Badge** | A number stored in an Endpoint or Notification capability. The kernel gives it to the receiver of each message, so a server can tell its callers apart | |
| **Parent, child** | A capability made from another one is its child: a copy of it, or an object retyped from an Untyped | |
| **Descendant** | A child, a child of a child, and so on | |
| **Delete** | To empty one slot | |
| **Revoke** | To delete all descendants of a capability, but not the capability itself | |
| **Live object** | An object that at least one capability names | |
| **Container** | An object with slots inside: a CapTable or a Thread | |
| **Dying container** | A container that no capability names, whose slots the kernel is still emptying. Its RAM is not free yet | Zombie |
| **Dying object** | A dying container, or an Endpoint or Notification that no capability names and where Threads still wait, also for the answer to a message that came through the Endpoint | |
| **Message, label, word** | A label and four words are the numbers that one Thread passes to another | |
| **Signal** | A bit that is set in a Notification | |
| **Program** | One AddressSpace with its Thread, started by the root program | Process, in other systems |
| **Root program** | The first program. It starts all others and gives them memory | Root task |
| **Server, client** | A program that answers requests, and one that sends them | |
| **Service** | The name under which clients find a server | |
| **Stream** | A row of bytes that a server keeps, and that programs read or write in pieces | File descriptor, in other systems |
| **Pipe** | A stream in RAM, from the program that writes to the one that reads | |
| **Pipeline** | Several commands in one line, each connected with the next by a pipe | |
| **User of a stream** | A program that may use it | |
| **To admit** | To let a new program use a stream, or see a part of the files | |
| **Start page** | Memory of a new program with the words of its command and its streams | |
| **Terminal** | A program that shows text and reads what is typed. There are four | |
| **Controller** | The program that a terminal tells when somebody presses Ctrl+C. It is the shell | |
| **Combine** | A way to map device memory in which the processor collects writes | Write-combining |
| **Archive** | A file with other programs, which the bootloader loads and the first program can read | |
| **Interrupts** | A capability for a range of interrupt numbers | IRQHandler |
| **Share** | A part of the [processor's time](processor-time.md) that some Threads can count on | Similar to a scheduling context |
| **Untrusted** | Marked as a program that could [spy through the processor](untrusted-programs.md) | |
| **Shares** | A capability for a range of shares | |
| **Covered** | A Thread is covered if the share that pays for it has [time left](processor-time.md#who-runs) | |
| **Ports** | A capability for a range of I/O ports, a small address space of x86 for devices | IOPort |
| **Line** | A wire on which a device reports an interrupt | |
| **Message interrupt** | An interrupt that a device sends by writing a number to a certain address, without a wire | MSI, MSI-X |
| **Bridge** | A PCI device with a further bus behind it | |
| **Device memory** | Physical addresses that lead to a device instead of RAM | |
| **Same object** | Two capabilities name the same object if their kind and their address are equal. An Untyped and a Page made from it can start at the same address, but they are different objects. Two Untyped capabilities never name the same object, even if one covers all the RAM of the other | |
| **Reset** | To make all of an Untyped's RAM free again, once it has no children left | |
| **Address** | Without further detail, a physical address: a byte of RAM as the hardware numbers it. Programs see them only in the boot information, and cannot use one to reach anything | |
