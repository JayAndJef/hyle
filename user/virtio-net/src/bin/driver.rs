//! The program around the [driver for virtio network cards](virtio_net). It expects a
//! [start page](protocol::start_page), whose words can hold [`Settings`]. It needs the registers of
//! the card, its interrupt in slot 3, and the card itself from `give_device`. It may connect to
//! `pci`, `network-cards`, `clock` and `log`. It offers no service.
//!
//! `docs/spec/network-cards.md` lists the codes for the end. After a panic it is 101, and 102 for a
//! wrong start page.
#![no_std]
#![no_main]

use core::fmt;

use abi::SlotName;
use driver_clock::{Clock, Counter, connect};
use protocol::memory::DeviceAddress;
use protocol::network_cards::{Answer, BUFFER_PAGES, NUMBER, Request, SERVICE};
use protocol::pci::{self, Setting};
use protocol::programs::INTERRUPT_SLOTS;
use protocol::start_page::Words;
use protocol::{Error, Failure, Name, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::client::Connection;
use runtime::command::Command;
use runtime::kernel;
use runtime::links::Link;
use runtime::root::{Mapping, Root};
use runtime::slots::FreeSlots;
use virtio::program::{self, Mapped};
use virtio_net::{End, Hardware, Next, Settings, Signals, reset, start};

runtime::command!(main);

/// The slot of the interrupt.
const INTERRUPT_SLOT: SlotName = {
    let [first, ..] = INTERRUPT_SLOTS;
    first
};

/// The bit for the end of the clock, or of `net`.
const GONE: u64 = 1 << 0;
/// The bit for the interrupt of the card.
const INTERRUPT: u64 = 1 << 1;
/// The bit for the alarm at the clock.
const ALARM: u64 = 1 << 2;
/// The bit for a signal of the program itself.
const ITSELF: u64 = 1 << 3;
/// The bit for `net`.
const PACKETS: u64 = 1 << 4;

/// How long the program waits if nothing would wake it in time, in thousandths of a second.
const SHORT_PAUSE: u32 = 20;

/// The counter of the processor, and the signals of the program.
#[derive(Debug)]
struct Processor {
    /// The Notification of the program.
    notification: SlotName,
    /// The same, with the bit of the program itself.
    itself: SlotName,
    /// The bits that have come, and that the program has not looked at yet.
    bits: u64,
}

impl Processor {
    /// Waits for a signal, unless there is one already. Returns the bits of all.
    fn wait(&mut self) -> Result<u64, Failure> {
        if self.bits == 0 {
            self.bits = kernel::wait(self.notification).map_err(|_| Error::Gone)?;
        }
        Ok(core::mem::take(&mut self.bits))
    }

    /// Takes the signals that have come already, without waiting.
    fn look(&mut self) {
        // The program cannot ask whether there is a signal. But after its own one, waiting ends at
        // once. Neither fails, because the Notification belongs to the program.
        let _ = kernel::signal(self.itself);
        self.bits |= kernel::wait(self.notification).unwrap_or_default();
    }
}

impl Counter for Processor {
    fn read(&mut self) -> u64 {
        kernel::read_counter()
    }

    fn rest(&mut self) {
        kernel::yield_now();
    }

    fn drop_alarm(&mut self) {
        self.look();
        self.bits &= !(ALARM | ITSELF);
    }
}

/// The connection to `net`.
struct Net {
    /// The slot for it. Nobody else uses it.
    slot: SlotName,
    /// The capability that it signals.
    signal: SlotName,
    /// The server, while the program is connected to one.
    server: Option<ProgramNumber>,
    /// The buffer that it has given out.
    buffer: Option<Mapping>,
}

impl Net {
    /// Forgets the server.
    fn forget(&mut self, root: &Root) {
        self.server = None;
        if let Some(buffer) = self.buffer.take() {
            // If this fails, the program only has a little less room for memory.
            let _ = root.unmap(buffer);
        }
    }

    /// Connects to the server that runs now.
    fn connect(&mut self, root: &Root) -> Result<(), Failure> {
        self.forget(root);
        let server = connect(root, SERVICE, self.slot)?;
        // Before anything else. Otherwise nobody would say when it ends.
        root.watch(server)?;
        let connection = Connection::new(self.slot);
        let notification = self.signal;
        connection.ask(&Request::Listen { notification })?;
        let buffer = connection.open_buffer(root, NUMBER)?;
        let is_large_enough = buffer.pages() >= BUFFER_PAGES;
        self.buffer = Some(buffer);
        if !is_large_enough {
            self.forget(root);
            return Err(Failure::Malformed);
        }
        self.server = Some(server);
        Ok(())
    }

    /// Returns whether the server has ended. It is forgotten then.
    fn hear_end(&mut self, root: &Root) -> bool {
        let has_ended = self
            .server
            .is_some_and(|server| root.watch(server).is_err());
        if has_ended {
            self.forget(root);
        }
        has_ended
    }
}

/// Everything that the driver needs from outside.
struct Computer {
    /// Maps the registers of the card.
    root: Root,
    /// The server that has its settings.
    pci: &'static Link,
    /// What the card writes where to interrupt.
    message: (u64, u32),
    /// Whether an IOMMU translates its addresses.
    is_limited: bool,
    /// The time.
    clock: Clock<Processor, SystemCalls>,
    /// The server for the packets.
    net: Net,
}

impl virtio::Hardware for Computer {
    type Page = Mapped;

    fn setting(&mut self, setting: Setting) -> Option<u32> {
        program::setting(self.pci, setting)
    }

    fn switch_on(&mut self) -> Result<(), Failure> {
        program::switch_on(self.pci)
    }

    fn map(&mut self, address: DeviceAddress) -> Option<Mapped> {
        Mapped::new(&self.root, address)
    }

    fn message(&mut self) -> (u64, u32) {
        self.message
    }

    fn is_limited(&self) -> bool {
        self.is_limited
    }
}

impl Hardware for Computer {
    fn now(&mut self) -> u64 {
        self.clock.now()
    }

    fn pause(&mut self, milliseconds: u32) {
        self.clock.pause(milliseconds);
    }

    fn set_alarm(&mut self, milliseconds: u32) -> bool {
        self.clock.set_alarm(milliseconds)
    }

    fn log(&mut self, line: fmt::Arguments<'_>) {
        runtime::println!("{line}");
    }

    fn connect_net(&mut self) -> Result<(), Failure> {
        self.net.connect(&self.root)
    }

    fn ask_net(&mut self, request: Request) -> Result<Answer, Failure> {
        // Without a server, the slot can be full after an attempt that has failed.
        self.net.server.ok_or(Error::Gone)?;
        Connection::new(self.net.slot).ask(&request)
    }

    fn read_buffer(&mut self, place: u64, copy: &mut [u8]) {
        if let Some(buffer) = &self.net.buffer {
            // The driver names only places that exist.
            let _ = buffer.read(place, copy);
        }
    }

    fn write_buffer(&mut self, place: u64, bytes: &[u8]) {
        if let Some(buffer) = &self.net.buffer {
            // As above.
            let _ = buffer.write(place, bytes);
        }
    }
}

/// Why the program cannot start.
enum Problem {
    /// The root program has refused something.
    Refused(Failure),
    /// The kernel does not let this program use the interrupt.
    NoInterrupt(abi::Error),
}

impl<F: Into<Failure>> From<F> for Problem {
    fn from(failure: F) -> Self {
        Self::Refused(failure.into())
    }
}

/// Resets or works, and returns the code for the end.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    // The first word is the name of the program.
    let settings = Settings::read(words.skip(1), |mistake| {
        runtime::println!("WARN virtio-net: {mistake}");
    });
    let end = run(command, settings).unwrap_or_else(|problem| {
        match problem {
            Problem::Refused(failure) => {
                runtime::println!("ERROR virtio-net: the root program refuses: {failure:?}");
            }
            Problem::NoInterrupt(error) => {
                runtime::println!("ERROR virtio-net: it cannot use its interrupt: {error:?}");
            }
        }
        End::CannotStart
    });
    end.code()
}

/// Makes what the driver needs, and works until it ends.
fn run(command: &'static Command, settings: Settings) -> Result<End, Problem> {
    let root = *command.root();
    let mut slots = FreeSlots::new();
    let notification = root.make_notification(&mut slots)?;
    let gone = with_badge(notification, GONE, &mut slots)?;
    let alarm = with_badge(notification, ALARM, &mut slots)?;
    let interrupt = with_badge(notification, INTERRUPT, &mut slots)?;
    let itself = with_badge(notification, ITSELF, &mut slots)?;
    let signal = with_badge(notification, PACKETS, &mut slots)?;
    let clock = slots.take().ok_or(Error::LimitReached)?;
    let net = slots.take().ok_or(Error::LimitReached)?;
    root.listen(gone)?;
    // For a reset, it needs no interrupt, and does not switch the card on.
    let message = if settings.reset {
        (0, 0)
    } else {
        let (address, value) = root.interrupt_message(settings.interrupt)?;
        let value = u32::try_from(value).map_err(|_| Failure::Malformed)?;
        kernel::bind(INTERRUPT_SLOT, settings.interrupt, interrupt.raw())
            .map_err(Problem::NoInterrupt)?;
        (address, value)
    };
    let processor = Processor {
        notification,
        itself,
        bits: 0,
    };
    let computer = Computer {
        root,
        pci: command.link(Name::new(pci::SERVICE).ok_or(Error::NotFound)?)?,
        message,
        is_limited: settings.limited,
        clock: Clock::new(root, processor, root.clock_rate()?, clock, alarm),
        net: Net {
            slot: net,
            signal,
            server: None,
            buffer: None,
        },
    };
    if settings.reset {
        return Ok(reset(computer));
    }
    let mut driver = match start(&root, computer) {
        Ok(driver) => driver,
        Err(end) => return Ok(end),
    };
    let mut signals = Signals::default();
    loop {
        let next = match driver.handle(signals) {
            Ok(next) => next,
            Err(end) => return Ok(end),
        };
        let computer = driver.hardware();
        signals = match next {
            Next::Wait => computer.wait(settings.interrupt)?,
            Next::Again => {
                computer.clock.counter().look();
                computer.wait(settings.interrupt)?
            }
            Next::Soon => {
                // The other signals stay until the driver waits again.
                computer.clock.pause(SHORT_PAUSE);
                Signals::default()
            }
        };
    }
}

impl Computer {
    /// Waits for signals, unless there are some already, and finds out what they mean.
    fn wait(&mut self, interrupt: u64) -> Result<Signals, Failure> {
        let bits = self.clock.counter().wait()?;
        if bits & INTERRUPT != 0 {
            // Before the driver looks at the card, so that it misses nothing. The interrupt is
            // connected, so this does not fail.
            let _ = kernel::acknowledge(INTERRUPT_SLOT, interrupt);
        }
        let has_ended = bits & GONE != 0;
        Ok(Signals {
            alarm: bits & ALARM != 0 && self.clock.hear_alarm(),
            clock_ended: has_ended && self.clock.hear_end(),
            net_signalled: bits & PACKETS != 0,
            net_ended: has_ended && self.net.hear_end(&self.root),
        })
    }
}

/// Returns a new capability for the Notification, with this badge.
fn with_badge(
    notification: SlotName,
    badge: u64,
    slots: &mut FreeSlots,
) -> Result<SlotName, Failure> {
    let slot = slots.take().ok_or(Error::LimitReached)?;
    // The Notification is new, and the slot is empty.
    kernel::copy(notification, slot, abi::rights::WRITE, badge).map_err(|_| Error::NotAllowed)?;
    Ok(slot)
}
