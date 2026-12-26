//! Small drivers for two devices: the old PC timer, and `edu`, which QEMU has for
//! testing drivers.

use core::arch::x86_64::_rdtsc;
use core::sync::atomic::{AtomicU64, Ordering};

use abi::{BootInfo, Error, SlotName, object, rights};
use ktest::kernel::{self, Message};
use ktest::say;

use crate::iommu;
use crate::kit::{DATA, HIGHEST, Kit, SPACE};

/// All interrupts.
pub const INTERRUPTS: SlotName = SlotName::own(BootInfo::INTERRUPTS);
/// All I/O ports.
pub const PORTS: SlotName = SlotName::own(BootInfo::PORTS);
/// The places of all devices.
pub const PLACES: SlotName = SlotName::own(BootInfo::DEVICES);

/// The interrupt of the old PC timer. In QEMU it arrives on line 2.
const PIT: u64 = 0;
/// The port of its first channel.
const PIT_CHANNEL: u64 = 0x40;
/// The port for its mode.
const PIT_MODE: u64 = 0x43;
/// How often it counts in a second.
const PIT_CLOCK: u64 = 1_193_182;

/// How often each measurement of time is repeated, from the start.
///
/// The computer that runs QEMU can stop it for a moment at any time, which makes a
/// result worse but never better. So the best one counts. A mistake of the kernel
/// would make all of them bad.
const TRIES: usize = 3;

/// Runs all tests of this module.
pub fn run(info: &BootInfo) {
    refused();
    pit_ticks(info.clock_rate);
    clients_and_device();
    device_without_driver();
    sleeping_is_no_free_time();
    fast_device();
    cleaning_up_can_wait();
    screen(info);
    edu(info);
}

/// Ends the test with an error that must not happen.
pub fn fail<T>(error: Error) -> T {
    panic!("unexpected error {error:?}")
}

/// Each kind of mistake gives the specified error.
fn refused() {
    let mut kit = Kit::new();
    let some = kit.slot();
    assert_eq!(kernel::narrow(PORTS, some, 0x40, 4), Ok(()));
    let outside = Err(Error::OutOfRange);
    assert_eq!(kernel::port_out(some, 0x44, 1, 0), outside);
    assert_eq!(kernel::port_in(some, 0x43, 2).map(drop), outside);
    assert_eq!(kernel::port_in(some, 0x3f, 1).map(drop), outside);
    let size = kernel::port_in(some, 0x40, 3).map(drop);
    assert_eq!(size, Err(Error::InvalidSize));
    // The old timer arrives on line 2, so there is no interrupt 2.
    let missing = kernel::acknowledge(INTERRUPTS, 2);
    assert_eq!(missing, Err(Error::InvalidInterrupt));
    assert_eq!(kernel::acknowledge(INTERRUPTS, 177), outside);
    assert_eq!(kernel::delete(some), Ok(()));
    kit.finish();
}

/// Lets the old timer fire this many times per second.
fn start_pit(ports: SlotName, per_second: u64) {
    let count = PIT_CLOCK / per_second;
    for (port, value) in [
        // The first channel fires again and again, from a number of two bytes.
        (PIT_MODE, 0x34),
        (PIT_CHANNEL, count & 0xff),
        (PIT_CHANNEL, count >> 8),
    ] {
        assert_eq!(kernel::port_out(ports, port, 1, value), Ok(()));
    }
}

/// Stops the old timer. In this mode it waits for a number that never comes.
fn stop_pit() {
    assert_eq!(kernel::port_out(PORTS, PIT_MODE, 1, 0x30), Ok(()));
    assert_eq!(kernel::bind(INTERRUPTS, PIT, 0), Ok(()));
}

/// Makes a Notification and connects the old timer with it.
fn connect_pit(kit: &mut Kit) -> SlotName {
    let notification = kit.object(object::NOTIFICATION, 0);
    assert_eq!(kernel::bind(INTERRUPTS, PIT, notification.raw()), Ok(()));
    notification
}

/// Reads the processor's counter of cycles.
fn cycles() -> u64 {
    // SAFETY: every processor with 64-bit mode has it.
    unsafe { _rdtsc() }
}

/// The example of the specification. While this Thread waits, nobody can run, so the
/// processor sleeps.
fn pit_ticks(second: u64) {
    let mut kit = Kit::new();
    let [ports, interrupts, notification] = [(); 3].map(|()| kit.slot());
    assert_eq!(kernel::narrow(PORTS, ports, 0x40, 4), Ok(()));
    assert_eq!(kernel::narrow(INTERRUPTS, interrupts, PIT, 1), Ok(()));
    let original = kit.object(object::NOTIFICATION, 0);
    let copy = kernel::copy(original, notification, DATA, 1);
    assert_eq!(copy, Ok(()));
    let bound = kernel::bind(interrupts, PIT, notification.raw());
    assert_eq!(bound, Ok(()));
    let wait = || {
        assert_eq!(kernel::wait(notification), Ok(1));
        assert_eq!(kernel::acknowledge(interrupts, PIT), Ok(()));
    };
    let ticks = |per_second| {
        start_pit(ports, per_second);
        // The first ones can be from before the new speed.
        wait();
        wait();
        let start = cycles();
        for _ in 0..20 {
            wait();
        }
        cycles() - start
    };
    let slow = least(|| ticks(100));
    let fast = least(|| ticks(400));
    say!("ktest: 20 ticks took {slow} cycles, and {fast} at four times the speed");
    assert!(slow > 2 * fast, "the interrupts do not follow the device");
    // 20 ticks at 100 per second take a fifth of a second.
    let measured = 5 * slow;
    assert!(
        measured * 10 > second * 8 && measured * 10 < second * 15,
        "the clock does not count {second} times per second"
    );

    stop_pit();
    for slot in [ports, interrupts] {
        assert_eq!(kernel::delete(slot), Ok(()));
    }
    kit.finish();
}

/// How many answers [`ask_for_ever`] has had.
static ANSWERS: AtomicU64 = AtomicU64::new(0);

/// Asks a server for the next number, again and again.
extern "C" fn ask_for_ever(endpoint: u64) -> ! {
    let endpoint = SlotName::from_raw(endpoint);
    for number in 0.. {
        let question = Message::new(1, &[number]);
        let answer = kernel::call_endpoint(endpoint, question, 0).unwrap_or_else(fail);
        assert_eq!(answer.words[0], number + 1);
        ANSWERS.fetch_add(1, Ordering::SeqCst);
    }
    panic!("no number is left")
}

/// One Thread serves a client and a device at the same time. This is what a driver
/// with clients does.
fn clients_and_device() {
    let mut kit = Kit::new();
    let endpoint = kit.object(object::ENDPOINT, 0);
    let reply = kit.object(object::REPLY, 0);
    let client = kit.slot();
    assert_eq!(kernel::copy(endpoint, client, rights::WRITE, 9), Ok(()));
    let notification = connect_pit(&mut kit);
    start_pit(PORTS, 200);
    let thread = kit.thread(HIGHEST, ask_for_ever, client.raw());
    assert_eq!(kernel::start(thread), Ok(()));

    let [mut ticks, mut requests] = [0_u64; 2];
    let receive = || kernel::recv_or_signal(endpoint, reply.raw(), 0, notification.raw());
    let mut next = receive();
    // The client asks all the time, and must not hide the ticks.
    while ticks < 20 {
        let arrived = next.unwrap_or_else(fail);
        next = if arrived.is_signal {
            assert_eq!(arrived.badge, 1);
            assert_eq!(kernel::acknowledge(INTERRUPTS, PIT), Ok(()));
            ticks += 1;
            receive()
        } else {
            assert_eq!((arrived.badge, arrived.label), (9, 1));
            requests += 1;
            let answer = Message::new(0, &[arrived.words[0] + 1]);
            kernel::reply_recv_or_signal(endpoint, reply, answer, 0, notification.raw())
        };
    }
    let answers = ANSWERS.load(Ordering::SeqCst);
    say!("ktest: one Thread served {ticks} ticks and {requests} requests");
    // The last answer may still be on its way.
    assert!(answers <= requests && requests <= answers + 1);
    assert!(requests > ticks, "the device has hidden the client");
    stop_pit();
    kit.finish();
}

/// Taking the Notification back ends the connection, and the line is switched off at
/// the next interrupt. If it was not, the interrupts would take most of the time.
fn device_without_driver() {
    let mut kit = Kit::new();
    let disturbed = most(|| {
        let notification = connect_pit(&mut kit);
        start_pit(PORTS, 100);
        assert_eq!(kernel::wait(notification), Ok(1));
        assert_eq!(kernel::acknowledge(INTERRUPTS, PIT), Ok(()));
        // Deleting it would leave the kernel's copy.
        assert_eq!(kernel::revoke(notification), Ok(()));
        // Only now. Otherwise the line would be off because nobody serves the
        // device.
        start_pit(PORTS, 50_000);
        let rounds = spin();
        stop_pit();
        rounds
    });
    let undisturbed = most(spin);
    say!("ktest: {disturbed} rounds next to a device without a driver, {undisturbed} usually");
    assert!(is_calm(disturbed, undisturbed), "the line is still on");
    assert_eq!(kernel::acknowledge(INTERRUPTS, PIT), Ok(()));
    kit.finish();
}

/// How often [`count`] has gone round.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Counts for ever.
extern "C" fn count(_: u64) -> ! {
    loop {
        COUNTER.fetch_add(1, Ordering::Relaxed);
    }
}

/// A Thread that has slept longer than its turn is still interrupted by the timer.
fn sleeping_is_no_free_time() {
    let mut kit = Kit::new();
    let notification = connect_pit(&mut kit);
    // Each tick takes 50 ms, and a turn 10.
    start_pit(PORTS, 20);
    for _ in 0..3 {
        assert_eq!(kernel::wait(notification), Ok(1));
        assert_eq!(kernel::acknowledge(INTERRUPTS, PIT), Ok(()));
    }
    stop_pit();
    COUNTER.store(0, Ordering::Relaxed);
    let other = kit.thread(HIGHEST, count, 0);
    assert_eq!(kernel::start(other), Ok(()));
    // This Thread never gives up its turn.
    while COUNTER.load(Ordering::Relaxed) == 0 {
        core::hint::spin_loop();
    }
    kit.finish();
}

/// Returns how many rounds this Thread manages in a fixed time.
fn spin() -> u64 {
    let start = cycles();
    let mut rounds = 0;
    while cycles() - start < 50_000_000 {
        rounds += 1;
    }
    rounds
}

/// Returns the largest result of a measurement that is repeated.
fn most(mut measure: impl FnMut() -> u64) -> u64 {
    (0..TRIES).map(|_| measure()).max().unwrap_or(0)
}

/// Returns the smallest result of a measurement that is repeated.
fn least(mut measure: impl FnMut() -> u64) -> u64 {
    (0..TRIES).map(|_| measure()).min().unwrap_or(0)
}

/// Reports whether the kernel can have handled only a few interrupts, by the rounds
/// that [`spin`] has managed with and without them.
const fn is_calm(disturbed: u64, undisturbed: u64) -> bool {
    disturbed * 2 > undisturbed
}

/// While nobody can run, the kernel empties a large table that has died. It stops
/// that for a moment when a device calls.
fn cleaning_up_can_wait() {
    let mut kit = Kit::new();
    let notification = connect_pit(&mut kit);
    start_pit(PORTS, 1000);
    let wait_often = || {
        let start = cycles();
        for _ in 0..20 {
            assert_eq!(kernel::wait(notification), Ok(1));
            assert_eq!(kernel::acknowledge(INTERRUPTS, PIT), Ok(()));
        }
        cycles() - start
    };
    wait_often();
    let usual = least(wait_often);
    let meanwhile = least(|| {
        // It has 65,535 slots, and the kernel looks at each one.
        let table = kit.object(object::CAP_TABLE, 22);
        assert_eq!(kernel::delete(table), Ok(()));
        wait_often()
    });
    say!("ktest: 20 ticks took {usual} cycles, and {meanwhile} while the kernel cleaned up");
    assert!(meanwhile < 3 * usual, "the device had to wait");
    stop_pit();
    kit.finish();
}

/// A device that interrupts as often as it can does not keep programs from running,
/// also if nobody serves it.
fn fast_device() {
    let mut kit = Kit::new();
    let notification = connect_pit(&mut kit);
    let undisturbed = most(spin);
    // The timer can fire 600,000 times per second, but then QEMU itself has no time
    // left. At this speed, handling every interrupt would already take most of it.
    let disturbed = most(|| {
        start_pit(PORTS, 50_000);
        let rounds = spin();
        // What came meanwhile is not lost, and more can come.
        for _ in 0..2 {
            assert_eq!(kernel::wait(notification), Ok(1));
            assert_eq!(kernel::acknowledge(INTERRUPTS, PIT), Ok(()));
        }
        rounds
    });
    say!("ktest: {disturbed} rounds next to a fast device, {undisturbed} without it");
    assert!(
        is_calm(disturbed, undisturbed),
        "the device takes too much time"
    );
    stop_pit();
    kit.finish();
}

/// Reads four bytes of the configuration of a PCI device in the first group.
pub fn pci_read(device: u64, offset: u64) -> u64 {
    pci_select(device, offset);
    kernel::port_in(PORTS, 0xcfc, 4).unwrap_or_else(fail)
}

/// Writes four bytes of the configuration of a PCI device.
fn pci_write(device: u64, offset: u64, value: u64) {
    pci_select(device, offset);
    assert_eq!(kernel::port_out(PORTS, 0xcfc, 4, value), Ok(()));
}

/// Says which part of the configuration the next access is about.
fn pci_select(device: u64, offset: u64) {
    let address = 1 << 31 | device << 11 | offset;
    assert_eq!(kernel::port_out(PORTS, 0xcf8, 4, address), Ok(()));
}

/// Makes a Page for the physical address `wanted` out of device memory.
fn device_page(kit: &mut Kit, info: &BootInfo, wanted: u64) -> SlotName {
    let devices = &info.devices[..info.device_count as usize];
    let holds = |start: u64, size: u64| start <= wanted && wanted < start + (1 << size);
    let index = devices
        .iter()
        .position(|block| holds(block.start, block.size));
    assert!(index.is_some(), "no device memory at {wanted:#x}");
    let index = index.unwrap_or(0);
    let mut start = devices[index].start;
    let mut size = devices[index].size;
    let first = u64::from(BootInfo::FIRST_UNTYPED) + info.untyped_count;
    let mut untyped = SlotName::from_raw(first + index as u64);
    // Splits it into halves, and goes on with the right one.
    while size > 12 {
        size -= 1;
        let lower = kit.slot();
        let upper = kit.slot();
        let split = kernel::retype(untyped, object::UNTYPED, size, 2, lower);
        assert_eq!(split, Ok(()));
        untyped = if holds(start, size) {
            lower
        } else {
            start += 1 << size;
            upper
        };
    }
    let page = kit.slot();
    assert_eq!(kernel::retype(untyped, object::PAGE, 0, 1, page), Ok(()));
    page
}

/// Maps the start of the screen so that the processor may collect writes, and finds what
/// it has written there. RAM cannot be mapped in this way.
fn screen(info: &BootInfo) {
    let mut kit = Kit::new();
    let access = rights::READ | rights::WRITE | abi::COMBINE;
    let (ram, there) = kit.page();
    assert_eq!(kernel::unmap(ram), Ok(()));
    let refused = kernel::map_page(ram, SPACE, there, access);
    assert_eq!(refused, Err(Error::InvalidAccess));

    let page = device_page(&mut kit, info, info.screen.address);
    let address = kit.address(1);
    kit.map(page, SPACE, address, access);
    let word = |index: u64| (address + 8 * index) as *mut u64;
    let value = |index: u64| index.wrapping_mul(0x0101_0101_0101_0101);
    for index in 0..512 {
        // SAFETY: the Page is mapped there, and nothing else uses the screen.
        unsafe { word(index).write_volatile(value(index)) };
    }
    for index in 0..512 {
        // SAFETY: as above.
        assert_eq!(unsafe { word(index).read_volatile() }, value(index));
    }
    end_device_pages(info);
    kit.finish();
}

/// Takes back everything that was made from device memory.
pub fn end_device_pages(info: &BootInfo) {
    let first = u64::from(BootInfo::FIRST_UNTYPED) + info.untyped_count;
    for index in 0..info.device_count {
        assert_eq!(kernel::revoke(SlotName::from_raw(first + index)), Ok(()));
    }
}

/// The registers of `edu`, by their distance from its start.
mod register {
    /// Says which device this is.
    pub const IDENTITY: u64 = 0x00;
    /// Returns the opposite of every bit written to it.
    pub const OPPOSITE: u64 = 0x04;
    /// The reasons for an interrupt that have not been cleared.
    pub const REASONS: u64 = 0x24;
    /// Adds reasons, and interrupts.
    pub const RAISE: u64 = 0x60;
    /// Clears reasons.
    pub const CLEAR: u64 = 0x64;
    /// From where the device copies.
    pub const SOURCE: u64 = 0x80;
    /// To where it copies.
    pub const TARGET: u64 = 0x88;
    /// How many bytes it copies.
    pub const LENGTH: u64 = 0x90;
    /// Starts to copy, and says whether it is done.
    pub const START: u64 = 0x98;
}

/// The buffer of `edu`, as it names it itself. It has 4,096 bytes.
const BUFFER: u64 = 0x4_0000;

/// The device `edu`.
pub struct Edu {
    /// Where its registers are mapped.
    registers: u64,
    /// Where the processor would find them without page tables.
    start: u64,
    /// Its number on the first bus.
    device: u64,
}

impl Edu {
    /// Finds the device and maps its registers. The caller takes back the Pages with
    /// [`end_device_pages`].
    pub fn find(kit: &mut Kit, info: &BootInfo) -> Self {
        let device = Self::device();
        // Lets the device answer to accesses to its memory, and access RAM itself. It sends
        // its messages in that way.
        pci_write(device, 4, pci_read(device, 4) | 1 << 1 | 1 << 2);
        let start = pci_read(device, 0x10) & !0xf;
        let page = device_page(kit, info, start);
        let registers = kit.address(1);
        kit.map(page, SPACE, registers, rights::READ | rights::WRITE);
        Self {
            registers,
            start,
            device,
        }
    }

    /// Returns its number on the first bus.
    pub fn device() -> u64 {
        let found = (0..32).find(|device| pci_read(*device, 0) == 0x11e8_1234);
        assert!(found.is_some(), "QEMU has no `edu`");
        found.unwrap_or(0)
    }

    /// Returns its place, as the kernel names it.
    pub const fn place(&self) -> u64 {
        self.device << 3
    }

    /// Lets the device interrupt for this reason.
    pub fn raise(&self, reason: u32) {
        self.write(register::RAISE, reason);
    }

    /// Clears a reason.
    pub fn clear(&self, reason: u32) {
        self.write(register::CLEAR, reason);
    }

    /// Lets the device interrupt by writing this value to this address.
    pub fn use_messages(&self, address: u64, value: u64) {
        let device = self.device;
        let place = find_message_settings(device);
        pci_write(device, place + 4, address);
        pci_write(device, place + 8, address >> 32);
        pci_write(device, place + 12, value);
        // Bit 16 of these four bytes switches messages on, and the line off.
        pci_write(device, place, pci_read(device, place) | 1 << 16);
    }

    /// Lets the device use its line again.
    pub fn use_line(&self) {
        let place = find_message_settings(self.device);
        let settings = pci_read(self.device, place);
        pci_write(self.device, place, settings & !(1 << 16));
    }

    /// Lets the device write the first `len` bytes of its buffer to an address, and waits
    /// until it has done that.
    ///
    /// # Safety
    /// Whatever the device reaches at this address must belong to the caller, who holds no
    /// reference to it.
    pub unsafe fn copy_to(&self, address: u64, len: u64) {
        // Bit 1 means "out of the buffer".
        self.copy(BUFFER, address, len, 1 << 1);
    }

    /// Lets the device read `len` bytes from an address into its buffer, and waits.
    ///
    /// # Safety
    /// As for [`Edu::copy_to`].
    pub unsafe fn copy_from(&self, address: u64, len: u64) {
        self.copy(address, BUFFER, len, 0);
    }

    /// Lets the device copy, and waits. QEMU takes a tenth of a second for that.
    fn copy(&self, source: u64, target: u64, len: u64, direction: u64) {
        let start = self.wide(register::START);
        for (register, value) in [
            (register::SOURCE, source),
            (register::TARGET, target),
            (register::LENGTH, len),
            (register::START, direction | 1),
        ] {
            // SAFETY: `find` has mapped the registers there. The callers of `copy_to` and
            // `copy_from` answer for what the device does.
            unsafe { self.wide(register).write_volatile(value) };
        }
        // SAFETY: as above, and reading changes nothing.
        while unsafe { start.read_volatile() } & 1 != 0 {}
    }

    /// Returns where a register of eight bytes is mapped.
    const fn wide(&self, register: u64) -> *mut u64 {
        (self.registers + register) as *mut u64
    }

    /// Reads a register.
    fn read(&self, register: u64) -> u32 {
        // SAFETY: `find` has mapped the registers there.
        unsafe { ((self.registers + register) as *const u32).read_volatile() }
    }

    /// Writes a register.
    fn write(&self, register: u64, value: u32) {
        // SAFETY: as above. The registers of four bytes do not let the device access RAM.
        unsafe { ((self.registers + register) as *mut u32).write_volatile(value) };
    }
}

/// Receives the interrupts of `edu`, first over a line and then as messages.
fn edu(info: &BootInfo) {
    let mut kit = Kit::new();
    let edu = Edu::find(&mut kit, info);
    assert_eq!(edu.read(register::IDENTITY) & 0xffff, 0xed);
    edu.write(register::OPPOSITE, 0x1234_5678);
    assert_eq!(edu.read(register::OPPOSITE), !0x1234_5678);

    let line = find_line(&mut kit, &edu);
    let notification = kit.object(object::NOTIFICATION, 0);
    assert_eq!(kernel::bind(INTERRUPTS, line, notification.raw()), Ok(()));
    serve_some(&edu, notification, line);
    line_stays_active(&edu, notification, line);
    assert_eq!(kernel::bind(INTERRUPTS, line, 0), Ok(()));

    let start = edu.start;
    let iommu = iommu::Kind::of(info);
    if iommu == iommu::Kind::RefusesAll {
        say!("ktest: edu at {start:#x} interrupts on line {line}");
        end_device_pages(info);
        kit.finish();
        return;
    }
    let number = 130;
    assert_eq!(kernel::bind(INTERRUPTS, number, notification.raw()), Ok(()));
    if iommu != iommu::Kind::None {
        // Only a connected device can send messages. It needs no RAM for that.
        let space = kit.object(object::DEVICE_SPACE, 0);
        let connected = kernel::connect_device(PLACES, edu.place(), space.raw());
        assert_eq!(connected, Ok(()));
    }
    let message = kernel::message_of(INTERRUPTS, number, PLACES, edu.place());
    let (target, value) = message.unwrap_or_else(fail);
    edu.use_messages(target, value);
    serve_some(&edu, notification, number);
    edu.use_line();
    assert_eq!(kernel::bind(INTERRUPTS, number, 0), Ok(()));
    say!("ktest: edu at {start:#x} interrupts on line {line} and by messages");
    end_device_pages(info);
    kit.finish();
}

/// Finds out on which line the device interrupts, by listening to all that PCI uses.
/// A real driver system reads this in the firmware's tables.
pub fn find_line(kit: &mut Kit, edu: &Edu) -> u64 {
    let all = kit.object(object::NOTIFICATION, 0);
    let lines = 16..24_u64;
    for line in lines.clone() {
        let one = kit.slot();
        let bit = 1 << line;
        assert_eq!(kernel::copy(all, one, rights::WRITE, bit), Ok(()));
        assert_eq!(kernel::bind(INTERRUPTS, line, one.raw()), Ok(()));
    }
    edu.write(register::RAISE, 1);
    let bits = kernel::wait(all).unwrap_or_else(fail);
    edu.write(register::CLEAR, 1);
    for line in lines {
        assert_eq!(kernel::bind(INTERRUPTS, line, 0), Ok(()));
    }
    assert!(bits.is_power_of_two(), "several lines at once: {bits:#x}");
    u64::from(bits.trailing_zeros())
}

/// Lets the device interrupt a few times, and serves it.
pub fn serve_some(edu: &Edu, notification: SlotName, interrupt: u64) {
    for reason in 1..10 {
        edu.write(register::RAISE, reason);
        // A signal can come without a reason, from before.
        while edu.read(register::REASONS) != reason || kernel::wait(notification) != Ok(1) {}
        edu.write(register::CLEAR, reason);
        assert_eq!(edu.read(register::REASONS), 0);
        assert_eq!(kernel::acknowledge(INTERRUPTS, interrupt), Ok(()));
    }
}

/// The line of a PCI device stays active until the device is served. So a driver that
/// forgets to do that hears of it again.
fn line_stays_active(edu: &Edu, notification: SlotName, line: u64) {
    edu.write(register::RAISE, 1);
    for _ in 0..3 {
        assert_eq!(kernel::wait(notification), Ok(1));
        assert_eq!(kernel::acknowledge(INTERRUPTS, line), Ok(()));
    }
    // One more signal has come in between.
    assert_eq!(kernel::wait(notification), Ok(1));
    edu.write(register::CLEAR, 1);
    assert_eq!(kernel::acknowledge(INTERRUPTS, line), Ok(()));
}

/// Finds the place in the configuration of a PCI device where its messages are set
/// up.
fn find_message_settings(device: u64) -> u64 {
    let mut place = pci_read(device, 0x34) & 0xfc;
    while place != 0 {
        let header = pci_read(device, place);
        if header & 0xff == 5 {
            return place;
        }
        place = header >> 8 & 0xfc;
    }
    panic!("the device cannot send messages");
}
