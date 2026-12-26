# System calls

A system call is how a program asks the kernel to do something. This page specifies all calls.

## Naming a slot

A call names a slot by two numbers, written `table:index`.

- `table` is the index of a slot in the caller's own CapTable that holds a CapTable capability. The value 0 means the caller's own CapTable, which slot 1 of its Thread names.
- `index` is the slot in that table.

So `0:5` is the caller's slot 5, and `8:5` is slot 5 of the table that the caller's slot 8 names.

No call can name a slot of a Thread this way. Only `attach` fills them.

The kernel looks at `table` first: whether that index exists, then what the slot holds. Only then does it look at `index`. So `9:0` fails with `EmptySlot` if slot 9 is empty.

**Finding a slot can fail**, in every call, with:

| Error | When |
|---|---|
| `InvalidSlot` | An index is past the end of its table, or `index` is 0. For `retype`, the same goes for every slot after `target` that it needs |
| `EmptySlot` | The slot `table` is empty, or `table` is 0 and the caller has no CapTable |
| `WrongKind` | The slot `table` holds something other than a CapTable, or `table` is 0 and slot 1 of the caller's Thread does |

## Errors

| Error | Meaning |
|---|---|
| `InvalidSlot`, `EmptySlot`, `WrongKind` | As above. The last two also apply to the capability a call works on |
| `SlotInUse` | A slot that must be empty holds a capability |
| `InvalidType` | There is no object type with this number |
| `InvalidSize` | The size is not allowed for this object type |
| `InvalidCount` | The number of objects is 0 or more than 256 |
| `NotEnoughRam` | The new objects do not fit in the Untyped |
| `DeviceMemory` | Device memory cannot become this type of object |
| `CannotCopy` | This kind of capability cannot be copied |
| `InvalidBadge` | A badge was given for a capability that has one, or that cannot have one |
| `InvalidAddress` | The address is not one that programs can use, or not a multiple of 4,096 where that is needed |
| `InvalidAccess` | `access` lacks Read, has an unknown bit, asks for a right that the capability lacks, asks for Combine for a Page of RAM, or asks for more than Read and Write or names a Page of device memory for a [DeviceSpace](device-spaces.md) |
| `AlreadyMapped` | The capability is mapped already |
| `AddressInUse` | Something is mapped at this address already |
| `NoPageTable` | A PageTable is missing on the way to this address |
| `TableNotEmpty` | Something is still mapped in the PageTable |
| `InvalidPriority` | The priority is above 63 or above the caller's own |
| `InvalidAmount` | A share cannot be more than 1,000 thousandths |
| `NotStopped` | The Thread must be Stopped for this |
| `NotConfigured` | The Thread has no CapTable or no AddressSpace |
| `MissingRight` | The capability lacks the right that the call needs |
| `ReplyInUse` | The Reply is connected to a caller, or another Thread waits to receive with it |
| `NotificationInUse` | Another Thread waits for signals of this Notification, in a way that excludes this call |
| `NoCaller` | No Thread waits for the answer of this Reply |
| `Cancelled` | The wait has ended, and no message has passed |
| `NoReply` | The message has arrived, but no answer will come |
| `OutOfRange` | A number is not in the range that the capability names |
| `InvalidInterrupt` | The computer has no such interrupt, or it cannot be used in this way |
| `NoIommu` | The kernel uses no IOMMU, so it cannot limit devices |
| `NotConnected` | The device is not connected with a DeviceSpace |
| `InvalidDevice` | The place belongs to a part of the computer that the kernel needs itself, or no IOMMU can limit it safely |
| `TooManyDevices` | 64 devices are connected already |
| `NoProtection` | The kernel cannot protect others from untrusted programs on this processor |

If several apply, the call returns the first one in this order: errors in the numbers it was given, errors of finding its slots in the order they are listed, then the other checks in the order below. A call that returns an error has changed nothing a program can observe. The exceptions are:

- `revoke` can stop with part of its work done, and `retype` can empty dying objects before it fails.
- `call` with `NoReply`: the message has arrived, and maybe a capability with it.
- `reply_recv` with `Cancelled`: the answer has been sent.

## retype

`retype(source, type, size, count, target)` turns part of the Untyped in slot `source` into `count` new objects. It puts a capability for each into the slot `target` and the slots after it.

`type` is a number: 0 Untyped, 1 CapTable, 2 Thread, 3 Endpoint, 4 Notification, 5 Reply, 6 PageTable, 7 Page, 8 AddressSpace, 9 [DeviceSpace](device-spaces.md).

`size` is the power of two that is each object's size in bytes. For types with one fixed size it must be 0. For a Thread it is 11, or 12 for one that can use [AVX-512](threads.md#floating-point-and-vector-registers). 0 means 11. 12 is allowed only if the processor has AVX-512 (`cpuid` leaf 7 with `ecx` 0, bit 16 of `ebx`), if leaf `0xd` with `ecx` 0 has the bits 5, 6 and 7 of `eax` set, and if the registers up to AVX-512 end within the first 3,456 bytes of what `xsave` stores. That is so on all processors with AVX-512 that we know of.

Checks, in order:

1. `type` exists, `size` is allowed for it, and `count` is from 1 to 256: `InvalidType`, `InvalidSize`, `InvalidCount`.
2. `source` holds an Untyped: `EmptySlot`, `WrongKind`.
3. For device memory, `type` is Page or Untyped: `DeviceMemory`.
4. All `count` slots from `target` on are empty: `SlotInUse`.
5. The objects fit: `NotEnoughRam`.

The objects are placed one after another at multiples of their size. Where they start depends on the Untyped's children:

| Children | What happens |
|---|---|
| None | The kernel resets the Untyped, unless `used` is already 0. The objects start at its beginning |
| Some, and the objects fit in the free part | The objects start there |
| Some, and the objects do not fit in the free part | The kernel empties dying children, from the first child on, until it meets a live one. If none is left, it continues as in the first row. Otherwise check 5 fails |

If the objects are too large for the whole Untyped, check 5 fails at once. A call that fails later may have emptied some dying children. The kernel would have done that anyway.

One of those dying children can hold the last capability for the calling Thread. The Thread then dies, and the call never returns to it.

The new capabilities are children of the Untyped, after its existing children.

## copy

`copy(source, target, rights, badge)` puts a second capability for the same object into an empty slot. The copy is a child of the source.

- The copy has the rights that are in both the source and `rights`. Asking for a right the source lacks is not an error: the copy does not get it. For kinds without rights, `rights` is ignored.
- `badge` 0 means the copy gets the source's badge. Any other value sets the copy's badge. This works only for an Endpoint or Notification capability without a badge.
- A copy of a Page capability starts unmapped. [Address spaces](address-spaces.md) explains mapping.

The badge tells a receiver which copy a message came through. Whoever has a copy *without* a badge can make copies with any badge, and so pose as someone else. Give programs only copies that already have one.

Checks, in order:

1. `source` holds a capability: `EmptySlot`.
2. It is not an Untyped or a PageTable: `CannotCopy`.
3. The badge is allowed: `InvalidBadge`.
4. `target` is empty: `SlotInUse`.

## move

`move(source, target)` moves a capability to an empty slot. Its parent, children, rights, badge and mapping stay the same. The source becomes empty.

Checks, in order: `source` holds a capability (`EmptySlot`), `target` is empty (`SlotInUse`). Moving a capability to its own slot fails with `SlotInUse`.

## delete

`delete(slot)` empties a slot. Copies of the capability keep working. Its children become children of its parent, in the same place among the parent's children.

If it was the last capability for its object, the object dies, as [Objects](objects.md) describes. The call does not wait until a dying container is empty.

Deleting an empty slot succeeds. The only errors are those of finding the slot.

## revoke

`revoke(slot)` deletes all descendants of a capability, and empties the dying containers among them. The capability itself stays. If the slot is empty, the error is `EmptySlot`.

When the call succeeds, nothing made from the capability is left. After revoking an Untyped, all its RAM can be used again.

**Revoke from outside.** A capability can lie in a CapTable that is itself one of its descendants. Revoking it then destroys that table, and the capability with it. The call stops with `EmptySlot`, and descendants it has not reached stay. If the calling thread is a descendant, the call stops as soon as the thread dies.

The call also cannot finish if it takes away something else that the caller needs. The capabilities in slots 1 and 2 of its Thread are copies, so revoking their originals leaves it without a CapTable or address space. Revoking an Untyped that its code Pages or PageTables came from makes its next instruction a fault.

To avoid all this, the calling Thread, its CapTable, its AddressSpace, and the PageTables and Pages of its code must not descend from the capability. If the capability was for an Untyped made at boot, its RAM is lost for good, as [Objects](objects.md#losing-ram-for-good) explains.

**Revoke is sure to finish only if it is faster than the copying.** Another thread that holds a descendant can copy it or retype it between two steps. A caller with a higher priority than those threads always finishes.

## map_page

`map_page(page, space, address, access)` makes a Page visible in an address space, or [in that of a device](device-spaces.md).

Checks, in order:

1. `address` is a multiple of 4,096 below `0x7fff_ffff_f000` (`InvalidAddress`), and `access` has the bit for Read and no unknown one (`InvalidAccess`).
2. `page` holds a Page, and `space` an AddressSpace or a DeviceSpace: `EmptySlot`, `WrongKind`, first for `page`.
   For a DeviceSpace, the address is not one of [those that are refused](device-spaces.md#devicespaces) (`InvalidAddress`), `access` has neither the bit for Extra nor that for Combine, and the Page is no device memory (`InvalidAccess`).
3. The capability has every right in `access`. If `access` has the bit for Combine, the Page is device memory: `InvalidAccess`.
4. The capability is not mapped: `AlreadyMapped`.
5. All three PageTables on the way exist: `NoPageTable`.
6. Nothing is mapped at the address: `AddressInUse`.

## map_table

`map_table(table, space, address)` puts a PageTable into the highest level that is missing on the way to `address`.

Checks, in order:

1. `address` is as for `map_page`, but need not be a multiple of 4,096: `InvalidAddress`.
2. `table` holds a PageTable, and `space` an AddressSpace or a DeviceSpace: `EmptySlot`, `WrongKind`, first for `table`. For a DeviceSpace, the address is not one of [those that are refused](device-spaces.md#devicespaces): `InvalidAddress`.
3. The PageTable is not mapped: `AlreadyMapped`.
4. The PageTable is empty: `TableNotEmpty`.
5. A level is missing: `AddressInUse` if all three PageTables exist.

## unmap

`unmap(slot)` removes the mapping of a Page or PageTable capability, if it has one. For a PageTable, it also unmaps everything that is mapped directly in it, even if the PageTable itself is not mapped. When the call returns, no program and no device can use the old mappings.

Check: `slot` holds a Page or a PageTable: `EmptySlot`, `WrongKind`.

## attach

`attach(thread, index, source)` gives a Thread the capability it needs to run. It puts a copy of `source` into slot `index` of the Thread. If that slot held something, it is deleted first. The copy is a child of `source`, so revoking `source` takes it away again.

This works in every state of the Thread. If it is the caller, the change applies when the call returns. If the caller is [marked as untrusted](untrusted-programs.md#the-mark), the Thread is marked too, because it can now run what the caller has prepared.

Checks, in order:

1. `index` is 1, 2 or 3: `InvalidSlot`.
2. `thread` holds a Thread: `EmptySlot`, `WrongKind`.
3. `source` holds a CapTable if `index` is 1, an AddressSpace if it is 2, or an Endpoint if it is 3: `EmptySlot`, `WrongKind`.
4. An Endpoint has the Write right: `MissingRight`.

## set_registers

`set_registers(thread, entry, stack, argument)` prepares a Stopped Thread to run from the address `entry`, with `stack` in `rsp` and `argument` in `rdi`. All other registers and flags become as [at the start of the first program](abi.md#the-first-program), also those for floating point and the bases of `fs` and `gs`. A new Thread has the registers that this call gives it with `entry`, `stack` and `argument` 0.

The kernel does not check `stack`. A compiled function expects it to be 8 less than a multiple of 16, as after a `call`.

Checks, in order: `entry` is below `0x7fff_ffff_f000` (`InvalidAddress`), `thread` holds a Thread (`EmptySlot`, `WrongKind`), it is Stopped (`NotStopped`).

## set_priority

`set_priority(thread, priority)` changes the priority of a Thread. A Ready one goes to the back of its new queue.

Checks, in order: `priority` is at most 63 and at most the caller's own (`InvalidPriority`), `thread` holds a Thread (`EmptySlot`, `WrongKind`).

A Thread that lowers its own priority cannot raise it again by itself. If a Ready Thread then has a higher priority, that one runs, and the caller goes to the front of its new queue.

## start and stop

`start(thread)` makes a Stopped Thread Ready, at the back of the queue of its priority and with a new turn. It continues with the registers it has. If it uses no [share](processor-time.md#shares), it gets the caller's own one. If the caller is [marked as untrusted](untrusted-programs.md#the-mark), the Thread is marked too. For a Thread in any other state, the call does nothing.

`stop(thread)` makes a Thread Stopped. If it was waiting, the wait ends early, as [Messages](messages.md#when-waiting-ends-early) describes. Its registers stay as they are, apart from the result of a call that it was waiting in. If the caller stops itself, its call returns 0 after somebody starts it again.

Checks, in order: `thread` holds a Thread (`EmptySlot`, `WrongKind`). For `start` of a Stopped Thread also: its slot 1 holds a CapTable and its slot 2 an AddressSpace (`NotConfigured`).

## distrust

`distrust(thread)` marks a Stopped Thread as [untrusted](untrusted-programs.md). Nothing takes the mark away. If the Thread is marked already, nothing changes.

Checks, in order: `thread` holds a Thread (`EmptySlot`, `WrongKind`), it is Stopped (`NotStopped`), and the kernel can protect others from it (`NoProtection`).

## yield

`yield()` ends the turn of the caller, which goes to the back of its queue. It always succeeds.

## send, call and recv

`send(endpoint, message, capability)` passes a message to a Thread that receives at this Endpoint. `call` does the same and then waits for an answer, which it returns. `recv(endpoint, reply, target, notification)` receives a message, or a signal. [Messages](messages.md) explains what they do, and [Calling the kernel](abi.md#messages) where the parts of a message go.

Here `capability` is the slot of a capability to send along, `target` the slot for one that arrives, `reply` the slot of a Reply, and `notification` the slot of a Notification whose signals also end the wait. Each of these can be 0 for none. `call` has a `target` too, for a capability that comes with the answer.

As for every call, all slots are looked up first, in the order `endpoint`, `reply`, `capability`, `notification`. Only then come the checks of what they hold.

Checks of `send` and `call`, in order:

1. `endpoint` holds an Endpoint: `EmptySlot`, `WrongKind`.
2. It has the Write right: `MissingRight`.
3. If `capability` is not 0: the slot holds a capability (`EmptySlot`) that can be copied (`CannotCopy`), and the one for the Endpoint has the Extra right (`MissingRight`).

Checks of `recv`, in order:

1. `endpoint` holds an Endpoint: `EmptySlot`, `WrongKind`.
2. It has the Read right: `MissingRight`.
3. If `reply` is not 0: the slot holds a Reply (`EmptySlot`, `WrongKind`) that no Thread uses (`ReplyInUse`).
4. If `notification` is not 0: the slot holds a Notification (`EmptySlot`, `WrongKind`) with the Read right (`MissingRight`), and no Thread waits there, neither in `wait` nor in a `recv` or `reply_recv` that has named it (`NotificationInUse`).

`target` is not looked up in advance. If it cannot take the capability when one comes, the message arrives without it.

After the checks, `send` can still fail with `Cancelled`, `recv` with `Cancelled`, and `call` with `Cancelled` or `NoReply`.

## reply and reply_recv

`reply(reply, message, capability)` answers the caller that is connected to a Reply. It never waits.

Checks, in order: `reply` holds a Reply (`EmptySlot`, `WrongKind`). If `capability` is not 0, its slot holds a capability that can be copied (`EmptySlot`, `CannotCopy`). A caller is connected (`NoCaller`).

`reply_recv(endpoint, reply, message, capability, target, notification)` is `reply` followed by `recv` with the same Reply, in one call. It first makes the checks 1 and 2 of `recv`, then those of `reply`, then check 4 of `recv`. A missing caller is not an error here, because a caller can disappear at any time and the server must go on. But if another Thread waits to receive with this Reply, the error is `ReplyInUse`, in the place of `NoCaller`: after the checks of `capability`, and before check 4. If any check fails, nothing has been sent. If bits of the Notification are set already, the answer is sent first, and then the call returns the signal.

## signal and wait

`signal(notification)` sets bits in a Notification, or wakes a Thread that waits there. It never waits. The capability needs the Write right.

`wait(notification)` returns the bits that are set and clears them, or waits until some are. The capability needs the Read right. It can fail with `Cancelled`.

Checks of both, in order: the slot holds a Notification (`EmptySlot`, `WrongKind`), it has the right (`MissingRight`). For `wait` also: no receiver [uses it](messages.md#waiting-for-a-message-or-a-signal) (`NotificationInUse`).

## narrow

`narrow(source, target, first, count)` puts a capability for a part of a range into an empty slot. The new one is a child of the source.

Checks, in order: `count` is at least 1 (`InvalidCount`), `source` holds Interrupts, Ports, Shares or Devices (`EmptySlot`, `WrongKind`), all `count` numbers from `first` on exist and are in its range (`OutOfRange`), `target` is empty (`SlotInUse`).

## bind and acknowledge

`bind(interrupts, number, notification)` connects an interrupt with a Notification and switches it on. If `notification` is 0, it ends the connection instead. `acknowledge(interrupts, number)` says that the driver has served the device. [Devices](devices.md#interrupts) explains both.

Checks, in order: `interrupts` holds Interrupts (`EmptySlot`, `WrongKind`), `number` is in its range (`OutOfRange`), it is a message, the timer, or the computer has a line with this number (`InvalidInterrupt`). For `bind` also, if it is not 0: `notification` holds a Notification (`EmptySlot`, `WrongKind`) with the Write right (`MissingRight`).

## message_of

`message_of(interrupts, number, devices, place)` returns the address and the value that the device at this place must write to send this interrupt as a message. With an IOMMU, it also [gives the number to this device](device-spaces.md#interrupts-as-messages).

Checks, in order: as for `acknowledge`, but `InvalidInterrupt` if the number is not from 128 to 175. Then `devices` holds Devices (`EmptySlot`, `WrongKind`), and `place` is in its range (`OutOfRange`). If the kernel uses an IOMMU, the device is connected (`NotConnected`).

## connect_device

`connect_device(devices, place, space)` lets a device [use a DeviceSpace](device-spaces.md#connecting-a-device). If `space` is 0, it ends the connection instead. That is no error if there is none.

Checks, in order:

1. `devices` holds Devices (`EmptySlot`, `WrongKind`), and `place` is in its range (`OutOfRange`).
2. The kernel uses an IOMMU: `NoIommu`.
3. The place is not that of an IOMMU or an interrupt controller, and there is an IOMMU for it, as far as the kernel knows, that can force accesses through the processor's caches: `InvalidDevice`.
4. If `space` is not 0, it holds a DeviceSpace: `EmptySlot`, `WrongKind`.
5. If `space` is not 0, the device is connected already, or fewer than 64 are: `TooManyDevices`.

## set_timer

`set_timer(interrupts, number, nanoseconds)` asks for one signal from the [timer](devices.md#the-timer) after this time, instead of the one asked for before. 0 only ends that one. It returns the kernel's time: how many nanoseconds have passed since boot when the kernel was entered for this call, rounded down.

Checks, in order: as for `acknowledge`, but `InvalidInterrupt` if the number is not 176.

## set_share, use_share and time_used

`set_share(shares, number, amount)` gives a [share](processor-time.md) its amount, in thousandths of the time, and starts it afresh. `time_used(shares, number)` returns how long its Threads have run since then, in nanoseconds. That includes those that work on requests of its Threads. `set_share` can be a [long call](#long-calls): from its first step on, the share has the amount 0 and all Threads that used it have lost it. It has its new amount after the last one. Between two steps, `time_used` returns 0. If the caller does not finish it, the amount stays 0, and the next `set_share` goes on with the work. A Thread that gets the share between two steps loses it again. Ready Threads that lose the share go to the back of their queues, in the order that they had, unless a client pays for them. For servers that work for them, the share is used up from the first step on, so [they pay for themselves](processor-time.md#requests). These go to the front, also if they lose the share themselves. The steps of the call move them, before the others.

`use_share(thread, shares, number)` lets a Thread use a share instead of the one it had. Its state and its turn stay as they are. A Ready Thread goes to the back of its queue, unless a client pays for it. If it is the caller, its time counts for the new share from this call on. If it works on a request, the client goes on paying. If it waits in `call`, the share counts that it uses when its message arrives. Whether the share has an amount does not matter.

Checks of `set_share` and `time_used`, in order: `amount` is at most 1,000 (`InvalidAmount`), `shares` holds Shares (`EmptySlot`, `WrongKind`), `number` is in its range (`OutOfRange`). `use_share` first checks that `thread` holds a Thread (`EmptySlot`, `WrongKind`), and then `shares` and `number`.

## port_in and port_out

`port_in(ports, port, size)` returns what a port holds. `port_out(ports, port, size, value)` writes to it.

Checks, in order: `size` is 1, 2 or 4 (`InvalidSize`), `ports` holds Ports (`EmptySlot`, `WrongKind`), all of the `size` ports from `port` on are in its range (`OutOfRange`). Bits of `value` that do not fit into `size` bytes are ignored.

## Long calls

`retype`, `revoke` and `set_share` can take many steps. Interrupts stay off inside the kernel, so these calls work in steps of bounded length. When such a call has used up its steps, the kernel returns to the program at the `syscall` instruction itself. A waiting interrupt is then handled, and the program makes the same call again, with the same arguments. Each run continues where the last one stopped, because the finished part is already done: fewer descendants are left, `used` is lower, or fewer Threads are in the queues that have used the share.

Other threads can run in between. If one of them deletes the capability being revoked, the next run fails with `EmptySlot`, and the remaining descendants stay. If it also puts another capability into the slot, the next run revokes that one. Threads that share a CapTable must agree on who uses which slot.

All other calls always finish in one run. The longest is deleting or unmapping a PageTable, or deleting the last capability for an AddressSpace or DeviceSpace, because the kernel looks at up to 512 entries. If an IOMMU is in use, all calls that change something for a device also wait for its answer.

## Example: taking memory back

A memory server gave the shell a shared Page. The server's slot 50 holds the original capability, a child of the Untyped in slot 90. The shell's slot 7 holds a copy with only the Read right.

```text
slot 90 (server)   Untyped at 0x4a2000
  slot 50 (server)   Page at 0x4a2000, Read Write Extra
    slot 7 (shell)     Page at 0x4a2000, Read
```

| The server calls | Result |
|---|---|
| `revoke(0:50)` | The shell's slot 7 is empty. The server still has the Page |
| `delete(0:50)` instead | The shell keeps its copy, now a child of slot 90. The Page lives on |
| `revoke(0:90)` instead | Slots 50 and 7 are empty and the Page is destroyed. The RAM can be reused |
