//! The system calls, as `docs/spec/abi.md` specifies them.

use core::arch::asm;

use abi::{Error, LAST_WORDS, LAST_WORDS_LENGTH, SlotName, number};

/// Makes a system call.
///
/// # Errors
/// Whatever the kernel returns.
fn call(number: u64, arguments: [u64; 5]) -> Result<(), Error> {
    let [a, b, c, d, e] = arguments;
    let result: u64;
    // SAFETY: the kernel changes no register but these three, and writes to no memory of
    // this program. `unmap` and `revoke` can take Pages away from it, if it names its own.
    // Using one after that is a fault, which ends the program.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number => result,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
            in("r8") e,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    };
    check(result)
}

/// Turns the result of a call into an error, unless it is 0.
///
/// # Errors
/// The one that the kernel returned.
///
/// # Panics
/// If the kernel returned a number that is no error.
fn check(result: u64) -> Result<(), Error> {
    let error = Error::from_number(result);
    assert!(
        result == 0 || error.is_some(),
        "the kernel returned the unknown error {result}"
    );
    error.map_or(Ok(()), Err)
}

/// Makes a call that need not exist.
///
/// # Errors
/// Whatever the kernel returns.
pub fn raw(number: u64) -> Result<(), Error> {
    call(number, [0; 5])
}

/// Turns part of an Untyped into `count` objects.
///
/// # Errors
/// As the specification of `retype` says.
pub fn retype(
    source: SlotName,
    kind: u64,
    size: u64,
    count: u64,
    target: SlotName,
) -> Result<(), Error> {
    let arguments = [source.raw(), kind, size, count, target.raw()];
    call(number::RETYPE, arguments)
}

/// Makes a second capability for the same object.
///
/// # Errors
/// As the specification of `copy` says.
pub fn copy(source: SlotName, target: SlotName, rights: u64, badge: u64) -> Result<(), Error> {
    call(number::COPY, [source.raw(), target.raw(), rights, badge, 0])
}

/// Moves a capability.
///
/// # Errors
/// As the specification of `move` says.
pub fn move_cap(source: SlotName, target: SlotName) -> Result<(), Error> {
    call(number::MOVE, [source.raw(), target.raw(), 0, 0, 0])
}

/// Empties a slot.
///
/// # Errors
/// As the specification of `delete` says.
pub fn delete(slot: SlotName) -> Result<(), Error> {
    call(number::DELETE, [slot.raw(), 0, 0, 0, 0])
}

/// Deletes everything made from a capability.
///
/// # Errors
/// As the specification of `revoke` says.
pub fn revoke(slot: SlotName) -> Result<(), Error> {
    call(number::REVOKE, [slot.raw(), 0, 0, 0, 0])
}

/// Makes a Page visible in an address space.
///
/// # Errors
/// As the specification of `map_page` says.
pub fn map_page(page: SlotName, space: SlotName, address: u64, access: u64) -> Result<(), Error> {
    call(
        number::MAP_PAGE,
        [page.raw(), space.raw(), address, access, 0],
    )
}

/// Adds a PageTable to an address space.
///
/// # Errors
/// As the specification of `map_table` says.
pub fn map_table(table: SlotName, space: SlotName, address: u64) -> Result<(), Error> {
    call(number::MAP_TABLE, [table.raw(), space.raw(), address, 0, 0])
}

/// Removes a mapping.
///
/// # Errors
/// As the specification of `unmap` says.
pub fn unmap(slot: SlotName) -> Result<(), Error> {
    call(number::UNMAP, [slot.raw(), 0, 0, 0, 0])
}

/// Gives a Thread its CapTable (`index` 1) or its AddressSpace (`index` 2).
///
/// # Errors
/// As the specification of `attach` says.
pub fn attach(thread: SlotName, index: u64, source: SlotName) -> Result<(), Error> {
    call(number::ATTACH, [thread.raw(), index, source.raw(), 0, 0])
}

/// Prepares a Stopped Thread to run.
///
/// # Errors
/// As the specification of `set_registers` says.
pub fn set_registers(thread: SlotName, entry: u64, stack: u64, argument: u64) -> Result<(), Error> {
    call(
        number::SET_REGISTERS,
        [thread.raw(), entry, stack, argument, 0],
    )
}

/// Changes the priority of a Thread.
///
/// # Errors
/// As the specification of `set_priority` says.
pub fn set_priority(thread: SlotName, priority: u64) -> Result<(), Error> {
    call(number::SET_PRIORITY, [thread.raw(), priority, 0, 0, 0])
}

/// Lets a Thread run.
///
/// # Errors
/// As the specification of `start` says.
pub fn start(thread: SlotName) -> Result<(), Error> {
    call(number::START, [thread.raw(), 0, 0, 0, 0])
}

/// Stops a Thread.
///
/// # Errors
/// As the specification of `stop` says.
pub fn stop(thread: SlotName) -> Result<(), Error> {
    call(number::STOP, [thread.raw(), 0, 0, 0, 0])
}

/// Lets the next Thread of the same priority run.
pub fn yield_now() {
    // It always succeeds.
    let _ = call(number::YIELD, [0; 5]);
}

/// A label and four words, with the slots that go with them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Message {
    /// What the message is about.
    pub label: u64,
    /// Its contents.
    pub words: [u64; 4],
    /// The slot of a capability to send along, or 0.
    pub capability: u64,
}

impl Message {
    /// Makes a message without a capability. Missing words are 0.
    #[must_use]
    pub fn new(label: u64, contents: &[u64]) -> Self {
        let mut words = [0; 4];
        for (word, content) in words.iter_mut().zip(contents) {
            *word = *content;
        }
        Self {
            label,
            words,
            capability: 0,
        }
    }
}

/// What a Thread has received.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Received {
    /// The badge of the capability that the sender used, or 0 for an answer. The bits
    /// of the Notification for a signal.
    pub badge: u64,
    /// What the message is about.
    pub label: u64,
    /// Its contents.
    pub words: [u64; 4],
    /// Whether a capability has arrived in the slot named for it.
    pub has_capability: bool,
    /// Whether this is a signal and not a message.
    pub is_signal: bool,
}

/// Makes a system call that uses the registers for messages. `object` is an
/// Endpoint or a Reply, `target` the slot for a capability that arrives, `reply` the
/// slot of a Reply, and `notification` that of a Notification. Each of the last three
/// can be 0.
///
/// # Errors
/// Whatever the kernel returns.
fn message_call(
    number: u64,
    object: SlotName,
    message: Message,
    target: u64,
    reply: u64,
    notification: u64,
) -> Result<Received, Error> {
    let [mut a, mut b, mut c, mut d] = message.words;
    let (mut badge, mut label) = (object.raw(), message.label);
    let (result, arrived): (u64, u64);
    // SAFETY: the kernel changes no register but these, and no memory that this
    // Thread uses.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number => result,
            inlateout("rdi") badge,
            inlateout("rsi") label,
            inlateout("rdx") a,
            inlateout("r10") b,
            inlateout("r8") c,
            inlateout("r9") d,
            inlateout("r12") message.capability => _,
            in("r13") target,
            in("r14") reply,
            inlateout("r15") notification => arrived,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    };
    check(result)?;
    Ok(Received {
        badge,
        label,
        words: [a, b, c, d],
        has_capability: arrived & abi::arrived::CAPABILITY != 0,
        is_signal: arrived & abi::arrived::SIGNAL != 0,
    })
}

/// Sends a message and waits until somebody has received it.
///
/// # Errors
/// As the specification of `send` says.
pub fn send(endpoint: SlotName, message: Message) -> Result<(), Error> {
    message_call(number::SEND, endpoint, message, 0, 0, 0).map(drop)
}

/// Sends a message and waits for the answer. A capability that comes with it goes
/// into the slot `target`, unless that is 0.
///
/// # Errors
/// As the specification of `call` says.
pub fn call_endpoint(endpoint: SlotName, message: Message, target: u64) -> Result<Received, Error> {
    message_call(number::CALL, endpoint, message, target, 0, 0)
}

/// Waits for a message. `reply` is the slot of a Reply, or 0, and `target` as for
/// [`call_endpoint`].
///
/// # Errors
/// As the specification of `recv` says.
pub fn recv(endpoint: SlotName, reply: u64, target: u64) -> Result<Received, Error> {
    recv_or_signal(endpoint, reply, target, 0)
}

/// Waits for a message, or for a signal of the Notification in the slot
/// `notification`. The others are as for [`recv`].
///
/// # Errors
/// As the specification of `recv` says.
pub fn recv_or_signal(
    endpoint: SlotName,
    reply: u64,
    target: u64,
    notification: u64,
) -> Result<Received, Error> {
    let nothing = Message::default();
    message_call(number::RECV, endpoint, nothing, target, reply, notification)
}

/// Answers the caller that is connected to a Reply.
///
/// # Errors
/// As the specification of `reply` says.
pub fn reply(reply: SlotName, message: Message) -> Result<(), Error> {
    message_call(number::REPLY, reply, message, 0, 0, 0).map(drop)
}

/// Answers a message and waits for the next one.
///
/// # Errors
/// As the specification of `reply_recv` says.
pub fn reply_recv(
    endpoint: SlotName,
    reply: SlotName,
    message: Message,
    target: u64,
) -> Result<Received, Error> {
    reply_recv_or_signal(endpoint, reply, message, target, 0)
}

/// Answers a message, and waits for the next one or for a signal of the Notification
/// in the slot `notification`.
///
/// # Errors
/// As the specification of `reply_recv` says.
pub fn reply_recv_or_signal(
    endpoint: SlotName,
    reply: SlotName,
    message: Message,
    target: u64,
    notification: u64,
) -> Result<Received, Error> {
    let number = number::REPLY_RECV;
    message_call(number, endpoint, message, target, reply.raw(), notification)
}

/// Sets the bits of the capability's badge in a Notification.
///
/// # Errors
/// As the specification of `signal` says.
pub fn signal(notification: SlotName) -> Result<(), Error> {
    call(number::SIGNAL, [notification.raw(), 0, 0, 0, 0])
}

/// Waits until bits are set in a Notification, and returns them.
///
/// # Errors
/// As the specification of `wait` says.
pub fn wait(notification: SlotName) -> Result<u64, Error> {
    let object = notification;
    message_call(number::WAIT, object, Message::default(), 0, 0, 0).map(|received| received.badge)
}

/// Puts a capability for a part of a range of interrupts or ports into a slot.
///
/// # Errors
/// As the specification of `narrow` says.
pub fn narrow(source: SlotName, target: SlotName, first: u64, count: u64) -> Result<(), Error> {
    call(
        number::NARROW,
        [source.raw(), target.raw(), first, count, 0],
    )
}

/// Connects an interrupt with a Notification. 0 ends the connection.
///
/// # Errors
/// As the specification of `bind` says.
pub fn bind(interrupts: SlotName, number: u64, notification: u64) -> Result<(), Error> {
    call(number::BIND, [interrupts.raw(), number, notification, 0, 0])
}

/// Says that the device behind an interrupt has been served.
///
/// # Errors
/// As the specification of `acknowledge` says.
pub fn acknowledge(interrupts: SlotName, number: u64) -> Result<(), Error> {
    call(number::ACKNOWLEDGE, [interrupts.raw(), number, 0, 0, 0])
}

/// Lets the device at a place send an interrupt as a message. Returns the address and the value
/// that it must write.
///
/// # Errors
/// As the specification of `message_of` says.
pub fn message_of(
    interrupts: SlotName,
    number: u64,
    devices: SlotName,
    place: u64,
) -> Result<(u64, u64), Error> {
    let arguments = [interrupts.raw(), number, devices.raw(), place];
    returning_call(number::MESSAGE_OF, arguments)
}

/// Marks a Stopped Thread as untrusted. The processor then forgets its guesses whenever that
/// Thread could use those of others, or others those of it. Nothing takes the mark away.
///
/// # Errors
/// As the specification of `distrust` says.
pub fn distrust(thread: SlotName) -> Result<(), Error> {
    call(number::DISTRUST, [thread.raw(), 0, 0, 0, 0])
}

/// Lets the device at a place use a DeviceSpace, instead of the one that it used before. With 0,
/// it ends the connection.
///
/// # Errors
/// As the specification of `connect_device` says.
pub fn connect_device(devices: SlotName, place: u64, space: u64) -> Result<(), Error> {
    call(number::CONNECT_DEVICE, [devices.raw(), place, space, 0, 0])
}

/// Asks for one signal from the timer, at the earliest after this many billionths of a second.
/// It replaces the one asked for before, and 0 only ends that one. More than one hour counts as
/// one hour.
///
/// The signal goes to the Notification that is [connected](bind) with the number of the timer,
/// which is 176. It needs no [`acknowledge`].
///
/// Returns how many billionths of a second have passed since boot, rounded down. The new time
/// counts from this moment. Unlike [`read_counter`], this works on every computer.
///
/// # Errors
/// As the specification of `set_timer` says.
pub fn set_timer(interrupts: SlotName, number: u64, nanoseconds: u64) -> Result<u64, Error> {
    returning_call(
        number::SET_TIMER,
        [interrupts.raw(), number, nanoseconds, 0],
    )
    .map(|(now, _)| now)
}

/// Reads 1, 2 or 4 bytes from a port.
///
/// # Errors
/// As the specification of `port_in` says.
pub fn port_in(ports: SlotName, port: u64, size: u64) -> Result<u64, Error> {
    returning_call(number::PORT_IN, [ports.raw(), port, size, 0]).map(|(value, _)| value)
}

/// Writes 1, 2 or 4 bytes to a port.
///
/// # Errors
/// As the specification of `port_out` says.
pub fn port_out(ports: SlotName, port: u64, size: u64, value: u64) -> Result<(), Error> {
    call(number::PORT_OUT, [ports.raw(), port, size, value, 0])
}

/// Gives a share its amount, in thousandths of the processor's time. All Threads that used
/// it before lose it.
///
/// # Errors
/// As the specification of `set_share` says.
pub fn set_share(shares: SlotName, number: u64, amount: u64) -> Result<(), Error> {
    call(number::SET_SHARE, [shares.raw(), number, amount, 0, 0])
}

/// Lets a Thread use a share.
///
/// # Errors
/// As the specification of `use_share` says.
pub fn use_share(thread: SlotName, shares: SlotName, number: u64) -> Result<(), Error> {
    call(
        number::USE_SHARE,
        [thread.raw(), shares.raw(), number, 0, 0],
    )
}

/// Returns how long the Threads have run for which a share stands, in nanoseconds since
/// [`set_share`].
///
/// # Errors
/// As the specification of `time_used` says.
pub fn time_used(shares: SlotName, number: u64) -> Result<u64, Error> {
    returning_call(number::TIME_USED, [shares.raw(), number, 0, 0]).map(|(time, _)| time)
}

/// Reads the counter of the processor. [`clock_rate`](crate::root::Root::clock_rate) says how
/// fast it runs. This is no system call.
#[must_use]
pub fn read_counter() -> u64 {
    // SAFETY: every processor with 64 bits has this instruction, and it only reads a counter.
    // The kernel allows it for programs.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Makes a system call that returns up to two numbers, in `rdi` and `rsi`.
///
/// # Errors
/// Whatever the kernel returns.
fn returning_call(number: u64, arguments: [u64; 4]) -> Result<(u64, u64), Error> {
    let [mut a, mut b, c, d] = arguments;
    let result: u64;
    // SAFETY: the kernel changes no register but these, and no memory that this
    // Thread uses.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number => result,
            inlateout("rdi") a,
            inlateout("rsi") b,
            in("rdx") c,
            in("r10") d,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    };
    check(result)?;
    Ok((a, b))
}

/// Prints one byte.
///
/// # Errors
/// `InvalidCall` in a kernel without the feature `testing`.
pub fn debug_write(byte: u8) -> Result<(), Error> {
    call(number::DEBUG_WRITE, [u64::from(byte), 0, 0, 0, 0])
}

/// Returns how often the processor has forgotten its guesses since boot, and how often its
/// buffers have been cleared, both for untrusted programs.
///
/// # Errors
/// `InvalidCall` in a kernel without the feature `testing`.
pub fn debug_forgotten() -> Result<(u64, u64), Error> {
    returning_call(number::DEBUG_FORGOTTEN, [0; 4])
}

/// Ends QEMU and reports whether the test passed.
pub fn debug_exit(passed: bool) -> ! {
    try_debug_exit(passed);
    crash()
}

/// Does the same as [`debug_exit`], but returns if the kernel has no such call.
pub fn try_debug_exit(passed: bool) {
    // It fails only in a kernel without the feature `testing`, which is no mistake here.
    let _ = call(number::DEBUG_EXIT, [u64::from(!passed), 0, 0, 0, 0]);
}

/// Stops the first program and leaves the reason in its registers, where the kernel looks for
/// it. In any other program, this is the same as [`crash`].
///
/// Only the first 80 bytes fit. Those that the kernel cannot draw become `?`.
pub fn stop_with(reason: &str) -> ! {
    let [a, b, c, d, e, f, g, h, i, j] = last_words(reason);
    // SAFETY: `ud2` causes a fault and does nothing else.
    unsafe {
        asm!(
            "ud2",
            in("rax") LAST_WORDS,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r8") d,
            in("r9") e,
            in("r10") f,
            in("r12") g,
            in("r13") h,
            in("r14") i,
            in("r15") j,
            options(noreturn, nomem, nostack),
        )
    }
}

/// Puts the start of a text into 10 registers. The first byte is the lowest one of the first
/// register, and what is left is 0.
///
/// # Examples
/// ```
/// let [first, second, ..] = runtime::kernel::last_words("no archive\n");
/// assert_eq!(first.to_le_bytes(), *b"no archi");
/// assert_eq!(second.to_le_bytes(), *b"ve?\0\0\0\0\0");
/// ```
#[must_use]
pub fn last_words(reason: &str) -> [u64; LAST_WORDS_LENGTH / 8] {
    let mut bytes = [0; LAST_WORDS_LENGTH];
    for (place, byte) in bytes.iter_mut().zip(reason.bytes()) {
        *place = match byte {
            b' '..=b'~' => byte,
            _ => b'?',
        };
    }
    let mut words = [0; LAST_WORDS_LENGTH / 8];
    let (parts, _) = bytes.as_chunks();
    for (word, part) in words.iter_mut().zip(parts) {
        *word = u64::from_le_bytes(*part);
    }
    words
}

/// Stops the program with an invalid instruction, which is fault 6.
pub fn crash() -> ! {
    // SAFETY: `ud2` causes a fault and does nothing else.
    unsafe { asm!("ud2", options(noreturn, nomem, nostack)) }
}
