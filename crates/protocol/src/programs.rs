//! Protocol 2: starts and ends programs, and connects them with each other. The root
//! program serves it.
//!
//! `docs/spec/process-server.md` specifies it, and `docs/spec/copies.md` the operations from
//! 57 on.

mod arguments;
mod ending;
mod looking;
mod signals;

use core::num::{NonZeroU16, NonZeroU64};

use abi::SlotName;

pub use arguments::{
    Amount, FillRange, Interrupt, MessageInterrupt, ObjectKind, Permission, PortRange, Priority,
    SourceAddress, StartAddress,
};
pub use ending::{Crash, Ending};
pub use looking::{
    ClockRate, Colour, Overview, PciArea, PowerOff, ProgramNote, ProgramState, Screen, TimeNote,
};
pub use signals::{Recipients, Signal, SignalSet};

use crate::badge::ProgramNumber;
use crate::common::{DESCRIBE, Description};
use crate::error::{Argument, Error, Failure};
use crate::memory::{
    Access, Address, DeviceAddress, DeviceRange, Limit, Pages, Range, join_pages, split_pages,
};
use crate::message::{Message, TypedAnswer, TypedRequest};
use crate::name::Name;
use crate::pci;

/// The number of this protocol.
pub const NUMBER: NonZeroU16 = NonZeroU16::new(2).unwrap();

/// The version that this module describes.
pub const VERSION: NonZeroU64 = NonZeroU64::new(10).unwrap();

/// The number of [`Request::Create`].
pub const CREATE: u16 = 16;

/// The number of [`Request::Fill`].
pub const FILL: u16 = 17;

/// The number of [`Request::Allow`].
pub const ALLOW: u16 = 18;

/// The number of [`Request::Begin`].
pub const BEGIN: u16 = 19;

/// The number of [`Request::Exit`].
pub const EXIT: u16 = 20;

/// The number of [`Request::Stop`].
pub const STOP: u16 = 21;

/// The number of [`Request::Wait`].
pub const WAIT: u16 = 22;

/// The number of [`Request::Make`].
pub const MAKE: u16 = 23;

/// The number of [`Request::Offer`].
pub const OFFER: u16 = 24;

/// The number of [`Request::Connect`].
pub const CONNECT: u16 = 25;

/// The number of [`Request::ConnectLater`].
pub const CONNECT_LATER: u16 = 26;

/// The number of [`Request::Listen`].
pub const LISTEN: u16 = 27;

/// The number of [`Request::Watch`].
pub const WATCH: u16 = 28;

/// The number of [`Request::NextGone`].
pub const NEXT_GONE: u16 = 29;

/// The number of [`Request::GivePorts`]. There is no operation 30.
pub const GIVE_PORTS: u16 = 31;

/// The number of [`Request::Unwatch`].
pub const UNWATCH: u16 = 32;

/// The number of [`Request::GiveInterrupt`].
pub const GIVE_INTERRUPT: u16 = 33;

/// The number of [`Request::Screen`].
pub const SCREEN: u16 = 34;

/// The number of [`Request::GiveMemory`].
pub const GIVE_MEMORY: u16 = 35;

/// The number of [`Request::SetName`].
pub const SET_NAME: u16 = 36;

/// The number of [`Request::AllowInspect`].
pub const ALLOW_INSPECT: u16 = 37;

/// The number of [`Request::NextProgram`].
pub const NEXT_PROGRAM: u16 = 38;

/// The number of [`Request::NameOf`].
pub const NAME_OF: u16 = 39;

/// The number of [`Request::Memory`].
pub const MEMORY: u16 = 40;

/// The number of [`Request::ClockRate`].
pub const CLOCK_RATE: u16 = 41;

/// The number of [`Request::Creator`].
pub const CREATOR: u16 = 42;

/// The number of [`Request::PciArea`].
pub const PCI_AREA: u16 = 43;

/// The number of [`Request::DeviceIsOff`]. There is no operation 44.
pub const DEVICE_IS_OFF: u16 = 45;

/// The number of [`Request::GiveShare`].
pub const GIVE_SHARE: u16 = 46;

/// The number of [`Request::TimeOf`].
pub const TIME_OF: u16 = 47;

/// The number of [`Request::GiveDevice`].
pub const GIVE_DEVICE: u16 = 48;

/// The number of [`Request::InterruptMessage`].
pub const INTERRUPT_MESSAGE: u16 = 49;

/// The number of [`Request::MarkUntrusted`].
pub const MARK_UNTRUSTED: u16 = 50;

/// The number of [`Request::IsUntrusted`].
pub const IS_UNTRUSTED: u16 = 51;

/// The number of [`Request::PowerOff`].
pub const POWER_OFF: u16 = 52;

/// The number of [`Request::KernelText`].
pub const KERNEL_TEXT: u16 = 53;

/// The number of [`Request::GiveMorePorts`].
pub const GIVE_MORE_PORTS: u16 = 54;

/// The number of [`Request::BootDisk`].
pub const BOOT_DISK: u16 = 55;

/// The number of [`Request::MayConnect`].
pub const MAY_CONNECT: u16 = 56;

/// The number of [`Request::AllowCopies`].
pub const ALLOW_COPIES: u16 = 57;

/// The number of [`Request::CreateHere`].
pub const CREATE_HERE: u16 = 58;

/// The number of [`Request::Copy`].
pub const COPY: u16 = 59;

/// The number of [`Request::Become`].
pub const BECOME: u16 = 60;

/// The number of [`Request::WaitNow`].
pub const WAIT_NOW: u16 = 61;

/// The number of [`Request::Handle`].
pub const HANDLE: u16 = 62;

/// The number of [`Request::SendSignal`].
pub const SEND_SIGNAL: u16 = 63;

/// The number of [`Request::NextSignal`].
pub const NEXT_SIGNAL: u16 = 64;

/// The number of [`Request::SetGroup`].
pub const SET_GROUP: u16 = 65;

/// The number of [`Request::GroupOf`].
pub const GROUP_OF: u16 = 66;

/// How much of the processor's time the root program has for itself.
pub const ROOT_TIME: Amount = Amount::new(50).unwrap();

/// How much of it `init` has.
pub const INIT_TIME: Amount = Amount::new(20).unwrap();

/// The most thousandths of it that all programs together can have from
/// [`Request::GiveShare`].
pub const MAX_GIVEN_TIME: u64 = 920;

/// The most programs that can have a share from [`Request::GiveShare`] at once.
pub const MAX_GIVEN_SHARES: usize = 62;

/// How many programs can have a device from [`Request::GiveDevice`], together with those that
/// have ended and wait for [`Request::DeviceIsOff`].
pub const MAX_DEVICE_PROGRAMS: usize = 32;

/// How many Pages count towards the limit of a program for its device.
pub const DEVICE_COST: u64 = 12;

/// The slot in which every program finds the Endpoint of the root program when it starts.
/// Both of its protocols use it.
pub const ROOT_SLOT: SlotName = SlotName::own(1);

/// The slot in which a program finds the ports from [`Request::GivePorts`]. Without them, it
/// is empty, and is used for nothing else.
pub const PORTS_SLOT: SlotName = SlotName::own(2);

/// The slots in which a program finds the interrupts from [`Request::GiveInterrupt`], in the
/// order in which they were given. Those that hold none are empty, and are used for nothing
/// else.
pub const INTERRUPT_SLOTS: [SlotName; 4] = [
    SlotName::own(3),
    SlotName::own(4),
    SlotName::own(5),
    SlotName::own(6),
];

/// The slots in which a program finds the ports from [`Request::GiveMorePorts`], in the order in
/// which they were given. Those that hold none are empty, and are used for nothing else.
pub const MORE_PORTS_SLOTS: [SlotName; 3] = [SlotName::own(7), SlotName::own(8), SlotName::own(9)];

/// The last slot of every program. Those after [`MORE_PORTS_SLOTS`] are empty when it starts.
pub const LAST_SLOT: SlotName = SlotName::own(255);

/// The priority of the root program, which is above those of all others.
pub const ROOT_PRIORITY: u64 = 63;

/// The name of the file in the archive that becomes the first program.
pub const INIT_NAME: &str = "init";

/// The most programs that there can be at once, in all states and with `init`. With less than
/// 1.25 GiB of RAM there are fewer: one for every
/// [`PROGRAM_PAGES`](crate::memory::PROGRAM_PAGES).
pub const MAX_PROGRAMS: u64 = 4096;

/// The most Pages that one [`Request::Fill`] can copy.
pub const MAX_FILL_PAGES: u64 = 64;

/// The most names that a program can have from [`Request::Allow`].
pub const MAX_NAMES: u64 = 16;

/// The most services that a program can offer.
pub const MAX_SERVICES: u64 = 4;

/// The most objects that a program can have from [`Request::Make`].
pub const MAX_OBJECTS: u64 = 32;

/// The most servers to which a program can be connected at once.
pub const MAX_CONNECTIONS: u64 = 32;

/// The most programs that a program can watch, together with those that have ended and
/// that it has not asked for yet.
pub const MAX_WATCHED: u64 = 256;

/// The most programs in one pot, in all states.
pub const MAX_POT: u64 = 64;

/// The most Pages that one [`Request::Copy`] copies, with the PageTables for them.
pub const MAX_COPY_PAGES: u64 = 256;

/// The most interrupts that a program can have: one for each of [`INTERRUPT_SLOTS`].
pub const MAX_INTERRUPTS: u64 = 4;

/// The most bytes of text that the kernel leaves, and so the last place that
/// [`Request::KernelText`] can name.
pub const MAX_KERNEL_TEXT: u64 = 2048;

/// The most bytes in one answer to [`Request::KernelText`].
pub const KERNEL_TEXT_PIECE: usize = 24;

/// The most ranges of device memory that a program can have from [`Request::GiveMemory`].
pub const MAX_DEVICE_GRANTS: u64 = 8;

/// Where the number of the permission starts in word 1 of [`Request::Allow`].
const PERMISSION_SHIFT: u32 = 48;

/// Everything that a client can ask.
///
/// The number of a program can be any number here, also one that no program can have. The
/// page has no `InvalidArgument` for that: the server looks for the program, and answers
/// `NotFound`.
///
/// # Examples
/// ```
/// use protocol::programs::{Permission, Request};
/// use protocol::{Argument, Error, Name, ProgramNumber, TypedRequest};
///
/// let name = Name::new("echo").unwrap();
/// let program = ProgramNumber::new(3);
/// let request = Request::Allow { program, permission: Permission::Offer, name };
/// let mut message = request.encode();
/// assert_eq!(message.label, 0x2_0012);
/// assert_eq!(message.words, [0x0002_0000_0000_0003, 0x6f68_6365, 0, 0]);
///
/// // Without the permission.
/// message.words[0] = 3;
/// assert_eq!(
///     Request::decode(&message),
///     Err(Error::InvalidArgument(Argument::Word1)),
/// );
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Asks which version the server speaks.
    Describe,
    /// Makes a new program, which does not run yet.
    Create {
        /// How many Pages it may have.
        limit: Limit,
        /// Its priority.
        priority: Priority,
        /// Whether its Thread can use AVX-512.
        avx512: bool,
    },
    /// Makes a range in a new program, and copies memory of the caller into it.
    Fill {
        /// The number of the new program.
        program: u64,
        /// The range in the new program.
        target: FillRange,
        /// Where the Pages of the caller start. There are as many as in the range.
        source: SourceAddress,
        /// What the new program may do with the range.
        access: Access,
    },
    /// Lets a new program use or offer a service.
    Allow {
        /// The number of the new program. The message has only 48 bits for it, and `None`
        /// if they are 0, which is the number of no program.
        program: Option<ProgramNumber>,
        /// What it may do.
        permission: Permission,
        /// The name of the service.
        name: Name,
    },
    /// Starts a new program.
    Begin {
        /// The number of the program.
        program: u64,
        /// Where its first instruction is.
        start: StartAddress,
        /// What `rdi` holds when it starts.
        argument: u64,
    },
    /// Ends the caller. There is no [`Answer`] for it, because nobody is left to get one.
    Exit {
        /// What the creator of the caller gets to know. 0 means success.
        code: u64,
    },
    /// Ends a program that the caller has created, with its family.
    Stop {
        /// The number of the program.
        program: u64,
    },
    /// Returns how a program of the caller has ended. Waits until its whole family is gone.
    Wait {
        /// The number of the program. `None` is for whichever ends first.
        program: Option<NonZeroU64>,
    },
    /// Gives the caller a new kernel object.
    Make {
        /// What to make.
        kind: ObjectKind,
    },
    /// Registers a service of the caller.
    Offer {
        /// The name under which clients find it.
        name: Name,
    },
    /// Finds a service.
    Connect {
        /// Its name.
        name: Name,
    },
    /// Finds a service. Waits until it exists.
    ConnectLater {
        /// Its name.
        name: Name,
    },
    /// Says where the caller hears of programs that have ended.
    Listen {
        /// The slot of a capability for a Notification with the Write right. Only the
        /// server can find out whether it is one.
        notification: SlotName,
    },
    /// Asks to hear when a program ends.
    Watch {
        /// The number of the program.
        program: u64,
    },
    /// Asks for a program that has ended and that the caller has watched.
    NextGone,
    /// Hands I/O ports to a new program.
    GivePorts {
        /// The number of the new program.
        program: u64,
        /// The ports.
        ports: PortRange,
    },
    /// Asks not to hear any more when a program ends.
    Unwatch {
        /// The number of the program.
        program: u64,
    },
    /// Hands one interrupt to a new program.
    GiveInterrupt {
        /// The number of the new program.
        program: u64,
        /// The interrupt.
        interrupt: Interrupt,
    },
    /// Asks where the memory of the screen is.
    Screen,
    /// Permits a new program to use device memory.
    GiveMemory {
        /// The number of the new program.
        program: u64,
        /// The memory.
        range: DeviceRange,
    },
    /// Gives a new program a name for people.
    SetName {
        /// The number of the new program.
        program: u64,
        /// The name.
        name: Name,
    },
    /// Lets a new program look at others.
    AllowInspect {
        /// The number of the new program.
        program: u64,
    },
    /// Goes through all programs.
    NextProgram {
        /// The answer is the first program with a higher number. 0 to begin.
        after: u64,
    },
    /// Asks for the name of a program.
    NameOf {
        /// The number of the program.
        program: u64,
    },
    /// Asks how much RAM is free.
    Memory,
    /// Asks how fast the processor's counter runs.
    ClockRate,
    /// Asks who has created a client of the caller.
    Creator {
        /// The number of the client.
        program: u64,
    },
    /// Asks where the settings of the PCI devices are.
    PciArea,
    /// Promises that the device of a program that has ended writes to no RAM any more.
    DeviceIsOff {
        /// The number of the program.
        program: u64,
    },
    /// Gives a new program a share of the processor's time.
    GiveShare {
        /// The number of the new program.
        program: u64,
        /// How much of the time it gets.
        amount: Amount,
    },
    /// Asks how much time a program has used.
    TimeOf {
        /// The number of the program.
        program: u64,
    },
    /// Makes a new program the driver of a PCI device.
    GiveDevice {
        /// The number of the new program.
        program: u64,
        /// Where the device is.
        place: pci::Place,
    },
    /// Asks what the device of the caller must write, and where, to send an interrupt.
    InterruptMessage {
        /// The interrupt.
        interrupt: MessageInterrupt,
    },
    /// Marks a new program as untrusted, and with it each program that it will create.
    MarkUntrusted {
        /// The number of the new program.
        program: u64,
    },
    /// Asks whether a program is untrusted.
    IsUntrusted {
        /// The number of the program.
        program: u64,
    },
    /// Asks how to switch the computer off.
    PowerOff,
    /// Asks for a part of what the kernel has written at the start.
    KernelText {
        /// The place of the first byte, at most [`MAX_KERNEL_TEXT`].
        place: u64,
    },
    /// Hands another range of I/O ports to a new program that has some from
    /// [`GivePorts`](Self::GivePorts).
    GiveMorePorts {
        /// The number of the new program.
        program: u64,
        /// The ports.
        ports: PortRange,
    },
    /// Asks from which disk Hyle has started.
    BootDisk,
    /// Asks whether a client of the caller may connect to a name that the caller may offer.
    MayConnect {
        /// The number of the client.
        program: u64,
        /// The name.
        name: Name,
    },
    /// Lets a new program copy and replace itself.
    AllowCopies {
        /// The number of the new program.
        program: u64,
    },
    /// Makes a new program in the pot of the caller, which does not run yet.
    CreateHere {
        /// Its priority.
        priority: Priority,
        /// Whether its Thread can use AVX-512.
        avx512: bool,
    },
    /// Begins a copy of the caller, or goes on with one.
    Copy {
        /// The copy, and the address from the last answer. `None` to begin.
        begun: Option<(NonZeroU64, u64)>,
    },
    /// Puts the contents of a new program in the place of the caller. There is no [`Answer`]
    /// for it, because the caller has nothing left that could get one.
    Become {
        /// The number of the new program.
        program: u64,
        /// Where the first instruction is.
        start: StartAddress,
        /// What `rdi` holds at the start.
        argument: u64,
        /// Which signals the new contents handle.
        signals: SignalSet,
    },
    /// Returns how a program of the caller has ended, if one has.
    WaitNow {
        /// The number of the program. `None` is for whichever has ended first.
        program: Option<NonZeroU64>,
        /// Whether the result stays, so that the next request finds it again.
        keep: bool,
    },
    /// Says which signals a program handles.
    Handle {
        /// The signals.
        signals: SignalSet,
        /// A new program of the caller, or `None` for the caller itself.
        program: Option<NonZeroU64>,
    },
    /// Sends a signal.
    SendSignal {
        /// Who gets it.
        to: Recipients,
        /// The signal, or `None` to find out only whether somebody is there.
        signal: Option<Signal>,
    },
    /// Fetches a signal that waits.
    NextSignal {
        /// Which signals to fetch.
        of: SignalSet,
    },
    /// Puts a program into a group.
    SetGroup {
        /// A program of the caller, or `None` for the caller itself.
        program: Option<NonZeroU64>,
        /// The group, or `None` for one with the number of the program.
        group: Option<NonZeroU64>,
    },
    /// Asks in which group and pot a program is.
    GroupOf {
        /// The program, or `None` for the caller itself.
        program: Option<NonZeroU64>,
    },
}

/// Reads the arguments of [`Request::Copy`].
fn decode_copy([program, address]: [u64; 2]) -> Result<Request, Error> {
    match NonZeroU64::new(program) {
        Some(program) => Ok(Request::Copy {
            begun: Some((program, address)),
        }),
        None if address == 0 => Ok(Request::Copy { begun: None }),
        None => Err(Error::InvalidArgument(Argument::Word2)),
    }
}

/// Reads the arguments of [`Request::SendSignal`].
fn decode_signal([number, signal, kind]: [u64; 3]) -> Result<Request, Error> {
    let signal = match signal {
        0 => None,
        _ => Some(Signal::new(signal).ok_or(Error::InvalidArgument(Argument::Word2))?),
    };
    let to = match kind {
        0 => Recipients::Program(number),
        1 => Recipients::Group(number),
        2 if number == 0 => Recipients::Pot,
        2 => return Err(Error::InvalidArgument(Argument::Word1)),
        _ => return Err(Error::InvalidArgument(Argument::Word3)),
    };
    Ok(Request::SendSignal { to, signal })
}

/// Reads an argument that is 1 for yes and 0 for no.
fn decode_choice(word: u64, argument: Argument) -> Result<bool, Error> {
    match word {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Error::InvalidArgument(argument)),
    }
}

/// Reads the arguments of [`Request::GivePorts`] and [`Request::GiveMorePorts`].
fn decode_ports(message: &Message) -> Result<(u64, PortRange), Error> {
    let [program, first, count] = message.arguments()?;
    if first > PortRange::LAST {
        return Err(Error::InvalidArgument(Argument::Word2));
    }
    let ports = PortRange::new(first, count).ok_or(Error::InvalidArgument(Argument::Word3))?;
    Ok((program, ports))
}

/// Reads the arguments of [`Request::Fill`].
fn decode_fill([program, there, here, size]: [u64; 4]) -> Result<Request, Error> {
    let there = Address::new(there).ok_or(Error::InvalidArgument(Argument::Word2))?;
    let (pages, access) = split_pages(size);
    // If the number of Pages is right alone, but the end is too high, that is an error of
    // the address, so it counts before one in word 3.
    let target = match Pages::new(pages) {
        Some(pages) if pages.get() <= MAX_FILL_PAGES => {
            let range = Range::new(there, pages).ok_or(Error::InvalidArgument(Argument::Word2))?;
            FillRange::new(range)
        }
        _ => None,
    };
    let source = SourceAddress::new(here).ok_or(Error::InvalidArgument(Argument::Word3))?;
    let target = target.ok_or(Error::InvalidArgument(Argument::Word4))?;
    let access = Access::from_bits(access).ok_or(Error::InvalidArgument(Argument::Word4))?;
    Ok(Request::Fill {
        program,
        target,
        source,
        access,
    })
}

/// Reads a name that starts in word 1.
fn decode_name(message: &Message) -> Result<Name, Error> {
    Name::from_words(message.arguments()?).ok_or(Error::InvalidArgument(Argument::Word1))
}

/// Reads the number of a program from word 1, and a name that starts in word 2.
fn decode_program_and_name(message: &Message) -> Result<(u64, Name), Error> {
    let [program, first, second, third] = message.arguments()?;
    let name = Name::from_words([first, second, third]);
    Ok((
        program,
        name.ok_or(Error::InvalidArgument(Argument::Word2))?,
    ))
}

/// Puts a name into the first three words.
fn name_words(name: &Name) -> [u64; 4] {
    let [first, second, third] = name.words();
    [first, second, third, 0]
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, words) = match self {
            Self::Describe => (DESCRIBE, [0; 4]),
            Self::Create {
                limit,
                priority,
                avx512,
            } => {
                let words = [limit.get(), priority.get(), u64::from(*avx512), 0];
                (CREATE, words)
            }
            Self::Fill {
                program,
                target,
                source,
                access,
            } => {
                let target = target.get();
                let size = join_pages(target.pages(), access.bits());
                let there = target.address().get();
                (FILL, [*program, there, source.get(), size])
            }
            Self::Allow {
                program,
                permission,
                name,
            } => {
                let program = program.map_or(0, ProgramNumber::get);
                let [first, second, third] = name.words();
                let word = program | (permission.number() << PERMISSION_SHIFT);
                (ALLOW, [word, first, second, third])
            }
            Self::Begin {
                program,
                start,
                argument,
            } => (BEGIN, [*program, start.get(), *argument, 0]),
            Self::Exit { code } => (EXIT, [*code, 0, 0, 0]),
            Self::Stop { program } => (STOP, [*program, 0, 0, 0]),
            Self::Wait { program } => {
                let program = program.map_or(0, NonZeroU64::get);
                (WAIT, [program, 0, 0, 0])
            }
            Self::Make { kind } => (MAKE, [kind.number(), 0, 0, 0]),
            Self::Offer { name } => (OFFER, name_words(name)),
            Self::Connect { name } => (CONNECT, name_words(name)),
            Self::ConnectLater { name } => (CONNECT_LATER, name_words(name)),
            Self::Listen { notification } => {
                return Message::request(NUMBER, LISTEN, [0; 4]).with_capability(*notification);
            }
            Self::Watch { program } => (WATCH, [*program, 0, 0, 0]),
            Self::NextGone => (NEXT_GONE, [0; 4]),
            Self::GivePorts { program, ports } => {
                (GIVE_PORTS, [*program, ports.first(), ports.count(), 0])
            }
            Self::Unwatch { program } => (UNWATCH, [*program, 0, 0, 0]),
            Self::GiveInterrupt { program, interrupt } => {
                (GIVE_INTERRUPT, [*program, interrupt.get(), 0, 0])
            }
            Self::Screen => (SCREEN, [0; 4]),
            Self::GiveMemory { program, range } => {
                let words = [*program, range.address().get(), range.pages(), 0];
                (GIVE_MEMORY, words)
            }
            Self::SetName { program, name } => {
                let [first, second, third] = name.words();
                (SET_NAME, [*program, first, second, third])
            }
            Self::AllowInspect { program } => (ALLOW_INSPECT, [*program, 0, 0, 0]),
            Self::NextProgram { after } => (NEXT_PROGRAM, [*after, 0, 0, 0]),
            Self::NameOf { program } => (NAME_OF, [*program, 0, 0, 0]),
            Self::Memory => (MEMORY, [0; 4]),
            Self::ClockRate => (CLOCK_RATE, [0; 4]),
            Self::Creator { program } => (CREATOR, [*program, 0, 0, 0]),
            Self::PciArea => (PCI_AREA, [0; 4]),
            Self::DeviceIsOff { program } => (DEVICE_IS_OFF, [*program, 0, 0, 0]),
            Self::GiveShare { program, amount } => (GIVE_SHARE, [*program, amount.get(), 0, 0]),
            Self::TimeOf { program } => (TIME_OF, [*program, 0, 0, 0]),
            Self::GiveDevice { program, place } => {
                (GIVE_DEVICE, [*program, u64::from(place.0), 0, 0])
            }
            Self::InterruptMessage { interrupt } => {
                (INTERRUPT_MESSAGE, [interrupt.get().get(), 0, 0, 0])
            }
            Self::MarkUntrusted { program } => (MARK_UNTRUSTED, [*program, 0, 0, 0]),
            Self::IsUntrusted { program } => (IS_UNTRUSTED, [*program, 0, 0, 0]),
            Self::PowerOff => (POWER_OFF, [0; 4]),
            Self::KernelText { place } => (KERNEL_TEXT, [*place, 0, 0, 0]),
            Self::GiveMorePorts { program, ports } => {
                let words = [*program, ports.first(), ports.count(), 0];
                (GIVE_MORE_PORTS, words)
            }
            Self::BootDisk => (BOOT_DISK, [0; 4]),
            Self::MayConnect { program, name } => {
                let [first, second, third] = name.words();
                (MAY_CONNECT, [*program, first, second, third])
            }
            Self::AllowCopies { program } => (ALLOW_COPIES, [*program, 0, 0, 0]),
            Self::CreateHere { priority, avx512 } => {
                (CREATE_HERE, [priority.get(), u64::from(*avx512), 0, 0])
            }
            Self::Copy { begun } => {
                let (program, address) = begun.map_or((0, 0), |(copy, next)| (copy.get(), next));
                (COPY, [program, address, 0, 0])
            }
            Self::Become {
                program,
                start,
                argument,
                signals,
            } => (BECOME, [*program, start.get(), *argument, signals.0]),
            Self::WaitNow { program, keep } => {
                let program = program.map_or(0, NonZeroU64::get);
                (WAIT_NOW, [program, u64::from(*keep), 0, 0])
            }
            Self::Handle { signals, program } => {
                let program = program.map_or(0, NonZeroU64::get);
                (HANDLE, [signals.0, program, 0, 0])
            }
            Self::SendSignal { to, signal } => {
                let (number, kind) = match to {
                    Recipients::Program(number) => (*number, 0),
                    Recipients::Group(number) => (*number, 1),
                    Recipients::Pot => (0, 2),
                };
                let signal = signal.map_or(0, Signal::get);
                (SEND_SIGNAL, [number, signal, kind, 0])
            }
            Self::NextSignal { of } => (NEXT_SIGNAL, [of.0, 0, 0, 0]),
            Self::SetGroup { program, group } => {
                let [program, group] = [program, group].map(|n| n.map_or(0, NonZeroU64::get));
                (SET_GROUP, [program, group, 0, 0])
            }
            Self::GroupOf { program } => {
                let program = program.map_or(0, NonZeroU64::get);
                (GROUP_OF, [program, 0, 0, 0])
            }
        };
        Message::request(NUMBER, operation, words)
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        match message.operation(NUMBER)? {
            DESCRIBE => {
                let [] = message.arguments()?;
                Ok(Self::Describe)
            }
            CREATE => {
                let [limit, priority, avx512] = message.arguments()?;
                let limit = Limit::new(limit).ok_or(Error::InvalidArgument(Argument::Word1))?;
                let priority =
                    Priority::new(priority).ok_or(Error::InvalidArgument(Argument::Word2))?;
                let avx512 = decode_choice(avx512, Argument::Word3)?;
                Ok(Self::Create {
                    limit,
                    priority,
                    avx512,
                })
            }
            FILL => decode_fill(message.arguments()?),
            ALLOW => {
                let [word, first, second, third] = message.arguments()?;
                let permission = Permission::from_number(word >> PERMISSION_SHIFT)
                    .ok_or(Error::InvalidArgument(Argument::Word1))?;
                let name = Name::from_words([first, second, third])
                    .ok_or(Error::InvalidArgument(Argument::Word2))?;
                Ok(Self::Allow {
                    program: ProgramNumber::new(word & ProgramNumber::MAX),
                    permission,
                    name,
                })
            }
            BEGIN => {
                let [program, start, argument] = message.arguments()?;
                let start =
                    StartAddress::new(start).ok_or(Error::InvalidArgument(Argument::Word2))?;
                Ok(Self::Begin {
                    program,
                    start,
                    argument,
                })
            }
            EXIT => {
                let [code] = message.arguments()?;
                Ok(Self::Exit { code })
            }
            STOP => {
                let [program] = message.arguments()?;
                Ok(Self::Stop { program })
            }
            WAIT => {
                let [program] = message.arguments()?;
                Ok(Self::Wait {
                    program: NonZeroU64::new(program),
                })
            }
            MAKE => {
                let [kind] = message.arguments()?;
                let kind =
                    ObjectKind::from_number(kind).ok_or(Error::InvalidArgument(Argument::Word1))?;
                Ok(Self::Make { kind })
            }
            OFFER => decode_name(message).map(|name| Self::Offer { name }),
            CONNECT => decode_name(message).map(|name| Self::Connect { name }),
            CONNECT_LATER => decode_name(message).map(|name| Self::ConnectLater { name }),
            LISTEN => {
                let [] = message.arguments()?;
                let notification = message
                    .capability
                    .ok_or(Error::InvalidArgument(Argument::Capability))?;
                Ok(Self::Listen { notification })
            }
            WATCH => {
                let [program] = message.arguments()?;
                Ok(Self::Watch { program })
            }
            NEXT_GONE => {
                let [] = message.arguments()?;
                Ok(Self::NextGone)
            }
            GIVE_PORTS => {
                let (program, ports) = decode_ports(message)?;
                Ok(Self::GivePorts { program, ports })
            }
            UNWATCH => {
                let [program] = message.arguments()?;
                Ok(Self::Unwatch { program })
            }
            GIVE_INTERRUPT => {
                let [program, interrupt] = message.arguments()?;
                let interrupt =
                    Interrupt::new(interrupt).ok_or(Error::InvalidArgument(Argument::Word2))?;
                Ok(Self::GiveInterrupt { program, interrupt })
            }
            SCREEN => {
                let [] = message.arguments()?;
                Ok(Self::Screen)
            }
            GIVE_MEMORY => {
                let [program, address, pages] = message.arguments()?;
                let address =
                    DeviceAddress::new(address).ok_or(Error::InvalidArgument(Argument::Word2))?;
                let range = DeviceRange::new(address, pages)
                    .ok_or(Error::InvalidArgument(Argument::Word3))?;
                Ok(Self::GiveMemory { program, range })
            }
            SET_NAME => {
                let (program, name) = decode_program_and_name(message)?;
                Ok(Self::SetName { program, name })
            }
            ALLOW_INSPECT => {
                let [program] = message.arguments()?;
                Ok(Self::AllowInspect { program })
            }
            NEXT_PROGRAM => {
                let [after] = message.arguments()?;
                Ok(Self::NextProgram { after })
            }
            NAME_OF => {
                let [program] = message.arguments()?;
                Ok(Self::NameOf { program })
            }
            MEMORY => {
                let [] = message.arguments()?;
                Ok(Self::Memory)
            }
            CLOCK_RATE => {
                let [] = message.arguments()?;
                Ok(Self::ClockRate)
            }
            CREATOR => {
                let [program] = message.arguments()?;
                Ok(Self::Creator { program })
            }
            PCI_AREA => {
                let [] = message.arguments()?;
                Ok(Self::PciArea)
            }
            DEVICE_IS_OFF => {
                let [program] = message.arguments()?;
                Ok(Self::DeviceIsOff { program })
            }
            GIVE_SHARE => {
                let [program, amount] = message.arguments()?;
                let amount = Amount::new(amount).ok_or(Error::InvalidArgument(Argument::Word2))?;
                Ok(Self::GiveShare { program, amount })
            }
            TIME_OF => {
                let [program] = message.arguments()?;
                Ok(Self::TimeOf { program })
            }
            GIVE_DEVICE => {
                let [program, place] = message.arguments()?;
                let place =
                    pci::Place::new(place).ok_or(Error::InvalidArgument(Argument::Word2))?;
                Ok(Self::GiveDevice { program, place })
            }
            INTERRUPT_MESSAGE => {
                let [interrupt] = message.arguments()?;
                let interrupt = Interrupt::new(interrupt).and_then(MessageInterrupt::new);
                let interrupt = interrupt.ok_or(Error::InvalidArgument(Argument::Word1))?;
                Ok(Self::InterruptMessage { interrupt })
            }
            MARK_UNTRUSTED => {
                let [program] = message.arguments()?;
                Ok(Self::MarkUntrusted { program })
            }
            IS_UNTRUSTED => {
                let [program] = message.arguments()?;
                Ok(Self::IsUntrusted { program })
            }
            POWER_OFF => {
                let [] = message.arguments()?;
                Ok(Self::PowerOff)
            }
            KERNEL_TEXT => {
                let [place] = message.arguments()?;
                if place > MAX_KERNEL_TEXT {
                    return Err(Error::InvalidArgument(Argument::Word1));
                }
                Ok(Self::KernelText { place })
            }
            GIVE_MORE_PORTS => {
                let (program, ports) = decode_ports(message)?;
                Ok(Self::GiveMorePorts { program, ports })
            }
            BOOT_DISK => {
                let [] = message.arguments()?;
                Ok(Self::BootDisk)
            }
            MAY_CONNECT => {
                let (program, name) = decode_program_and_name(message)?;
                Ok(Self::MayConnect { program, name })
            }
            ALLOW_COPIES => {
                let [program] = message.arguments()?;
                Ok(Self::AllowCopies { program })
            }
            CREATE_HERE => {
                let [priority, avx512] = message.arguments()?;
                let priority =
                    Priority::new(priority).ok_or(Error::InvalidArgument(Argument::Word1))?;
                let avx512 = decode_choice(avx512, Argument::Word2)?;
                Ok(Self::CreateHere { priority, avx512 })
            }
            COPY => decode_copy(message.arguments()?),
            BECOME => {
                let [program, start, argument, signals] = message.arguments()?;
                let start =
                    StartAddress::new(start).ok_or(Error::InvalidArgument(Argument::Word2))?;
                Ok(Self::Become {
                    program,
                    start,
                    argument,
                    signals: SignalSet(signals),
                })
            }
            WAIT_NOW => {
                let [program, keep] = message.arguments()?;
                Ok(Self::WaitNow {
                    program: NonZeroU64::new(program),
                    keep: decode_choice(keep, Argument::Word2)?,
                })
            }
            HANDLE => {
                let [signals, program] = message.arguments()?;
                Ok(Self::Handle {
                    signals: SignalSet(signals),
                    program: NonZeroU64::new(program),
                })
            }
            SEND_SIGNAL => decode_signal(message.arguments()?),
            NEXT_SIGNAL => {
                let [signals] = message.arguments()?;
                Ok(Self::NextSignal {
                    of: SignalSet(signals),
                })
            }
            SET_GROUP => {
                let [program, group] = message.arguments()?;
                Ok(Self::SetGroup {
                    program: NonZeroU64::new(program),
                    group: NonZeroU64::new(group),
                })
            }
            GROUP_OF => {
                let [program] = message.arguments()?;
                Ok(Self::GroupOf {
                    program: NonZeroU64::new(program),
                })
            }
            _ => Err(Error::UnknownOperation),
        }
    }
}

/// What the server answers on success, with one variant for each [`Request`] but
/// [`Request::Exit`] and [`Request::Become`].
///
/// If an answer has to bring a capability and none has arrived, decoding fails with
/// [`Failure::Malformed`]. This also happens if the client has named no empty slot for it.
///
/// # Examples
/// ```
/// use abi::SlotName;
/// use protocol::programs::{Answer, Request};
/// use protocol::{Failure, Name, ProgramNumber, TypedAnswer};
///
/// let request = Request::Connect { name: Name::new("echo").unwrap() };
/// let server = ProgramNumber::new(3).unwrap();
/// let answer = Answer::Connect { server, capability: SlotName::own(9) };
/// let mut message = answer.encode();
/// assert_eq!((message.label, message.words), (0, [3, 0, 0, 0]));
/// assert_eq!(Answer::decode(&request, &message), Ok(answer));
///
/// message.capability = None;
/// assert_eq!(Answer::decode(&request, &message), Err(Failure::Malformed));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The server speaks this protocol.
    Describe {
        /// Its version, which is [`VERSION`] for a server built with this module.
        version: NonZeroU64,
    },
    /// The program is new.
    Create {
        /// Its number.
        program: ProgramNumber,
    },
    /// The memory is copied.
    Fill,
    /// The new program has the permission.
    Allow,
    /// The program runs.
    Begin,
    /// The program and its family are ending, or have ended already.
    Stop,
    /// A program has ended. Its number names nothing any more.
    Wait {
        /// Its number, which is the one that the client has asked for, if any.
        program: ProgramNumber,
        /// How it has ended.
        ending: Ending,
    },
    /// The object exists.
    Make {
        /// The slot of a capability for it, with all rights and no badge.
        capability: SlotName,
    },
    /// Clients can find the service.
    Offer {
        /// The slot of a capability for the Endpoint where the caller receives the
        /// requests, with the Read right.
        capability: SlotName,
    },
    /// The service exists.
    Connect {
        /// The number of the server.
        server: ProgramNumber,
        /// The slot of a capability for its Endpoint, with the rights Write and Extra.
        capability: SlotName,
    },
    /// The service exists now.
    ConnectLater {
        /// The number of the server.
        server: ProgramNumber,
        /// The slot of a capability for its Endpoint, with the rights Write and Extra.
        capability: SlotName,
    },
    /// The server has signalled once, and will do so when a watched program ends.
    Listen,
    /// The caller hears when the program ends.
    Watch,
    /// The next program that has ended.
    NextGone {
        /// Its number, or `None` if there is no other.
        program: Option<ProgramNumber>,
    },
    /// The new program has the ports.
    GivePorts,
    /// The caller does not watch the program any more.
    Unwatch,
    /// The new program has the interrupt.
    GiveInterrupt,
    /// Where the screen is.
    Screen {
        /// `None` if there is no screen.
        screen: Option<Screen>,
    },
    /// The new program may use the memory.
    GiveMemory,
    /// The new program has the name.
    SetName,
    /// The new program may look at others.
    AllowInspect,
    /// The next program.
    NextProgram {
        /// `None` if there is none with a higher number.
        program: Option<ProgramNote>,
    },
    /// The name of the program.
    NameOf {
        /// `None` if it has no name.
        name: Option<Name>,
    },
    /// How much RAM there is.
    Memory(Overview),
    /// How fast the processor's counter runs.
    ClockRate(ClockRate),
    /// Who has created the client.
    Creator {
        /// `None` for `init`.
        creator: Option<ProgramNumber>,
    },
    /// Where the settings of the PCI devices are.
    PciArea {
        /// `None` if the firmware does not say it.
        area: Option<PciArea>,
    },
    /// The RAM of the device can be used again.
    DeviceIsOff {
        /// How many Pages are free again.
        pages: u64,
    },
    /// The new program has the share.
    GiveShare,
    /// Which share the program uses.
    TimeOf {
        /// `None` if it uses none any more, because it has ended.
        time: Option<TimeNote>,
    },
    /// The new program is the driver of the device.
    GiveDevice {
        /// Whether the device reaches only the RAM that the program gets for it. Otherwise it
        /// can write to all RAM.
        is_limited: bool,
    },
    /// How the device sends the interrupt.
    InterruptMessage {
        /// Where it writes.
        address: u64,
        /// What it writes there.
        value: u64,
    },
    /// The new program is untrusted.
    MarkUntrusted,
    /// Whether the program is untrusted.
    IsUntrusted {
        /// The answer.
        is_untrusted: bool,
    },
    /// How to switch the computer off. `None` if the kernel does not know it.
    PowerOff(Option<PowerOff>),
    /// A part of what the kernel has written at the start.
    KernelText {
        /// How many bytes there are, 0 at the end of the text and after it.
        length: usize,
        /// The bytes. Those not used are 0.
        bytes: [u8; KERNEL_TEXT_PIECE],
    },
    /// The new program has the ports.
    GiveMorePorts,
    /// From which disk Hyle has started.
    BootDisk {
        /// The 16 bytes of its number in the order of its GPT, with the first one lowest. Both
        /// words are 0 if nobody knows it.
        id: [u64; 2],
    },
    /// Whether the client may connect to the name.
    MayConnect {
        /// The answer. It never changes for this client.
        is_allowed: bool,
    },
    /// The new program can copy and replace itself.
    AllowCopies,
    /// The program is new.
    CreateHere {
        /// Its number.
        program: ProgramNumber,
    },
    /// A part of the copy is there.
    Copy {
        /// Its number.
        program: ProgramNumber,
        /// The address for the next request, or `None` if the copy is complete.
        next: Option<NonZeroU64>,
    },
    /// A program has ended.
    WaitNow {
        /// Its number, which is the one that the client has asked for, if any.
        program: ProgramNumber,
        /// How it has ended.
        ending: Ending,
    },
    /// The program handles these signals.
    Handle {
        /// Which ones it has handled before.
        before: SignalSet,
    },
    /// The signal is sent.
    SendSignal {
        /// How many programs have been found.
        programs: u64,
    },
    /// What waits.
    NextSignal {
        /// The signal that has been fetched, if there was one.
        signal: Option<Signal>,
        /// All others that wait.
        others: SignalSet,
    },
    /// The program is in the group.
    SetGroup,
    /// Where the program belongs.
    GroupOf {
        /// Its group.
        group: ProgramNumber,
        /// The first program of its pot.
        first: ProgramNumber,
    },
}

/// Puts a part of the kernel's text into the words behind its length.
fn text_words(length: usize, bytes: &[u8; KERNEL_TEXT_PIECE]) -> [u64; 4] {
    let mut words = [u64::try_from(length).unwrap_or(u64::MAX), 0, 0, 0];
    let (parts, _) = bytes.as_chunks();
    for (word, part) in words.iter_mut().skip(1).zip(parts) {
        *word = u64::from_le_bytes(*part);
    }
    words
}

/// Undoes [`text_words`].
fn decode_text(message: &Message) -> Result<Answer, Failure> {
    let [length, words @ ..]: [u64; 4] = message.results()?;
    let mut bytes = [0; KERNEL_TEXT_PIECE];
    let (parts, _) = bytes.as_chunks_mut();
    for (part, word) in parts.iter_mut().zip(words) {
        *part = word.to_le_bytes();
    }
    let length = usize::try_from(length).map_err(|_| Failure::Malformed)?;
    let unused = bytes.get(length..).ok_or(Failure::Malformed)?;
    if unused.iter().any(|byte| *byte != 0) {
        return Err(Failure::Malformed);
    }
    Ok(Answer::KernelText { length, bytes })
}

/// Reads an answer that is 1 for yes and 0 for no.
fn decode_flag(message: &Message) -> Result<bool, Failure> {
    match message.results()? {
        [0] => Ok(false),
        [1] => Ok(true),
        [_] => Err(Failure::Malformed),
    }
}

/// Reads the answer to [`Request::Wait`] and [`Request::WaitNow`].
fn decode_result(
    message: &Message,
    wanted: Option<NonZeroU64>,
) -> Result<(ProgramNumber, Ending), Failure> {
    let [program, how, third, fourth] = message.results()?;
    if wanted.is_some_and(|wanted| wanted.get() != program) {
        return Err(Failure::Malformed);
    }
    let program = decode_program(program)?;
    let ending = Ending::from_words([how, third, fourth]).ok_or(Failure::Malformed)?;
    Ok((program, ending))
}

/// Reads the number of a program that can end while others go on. That is never `init`.
fn decode_program(number: u64) -> Result<ProgramNumber, Failure> {
    ProgramNumber::new(number)
        .filter(|program| *program != ProgramNumber::INIT)
        .ok_or(Failure::Malformed)
}

/// Reads the answer to [`Request::Connect`] and [`Request::ConnectLater`].
fn decode_connection(message: &Message) -> Result<(ProgramNumber, SlotName), Failure> {
    let [server] = message.results()?;
    let server = ProgramNumber::new(server).ok_or(Failure::Malformed)?;
    let capability = message.capability.ok_or(Failure::Malformed)?;
    Ok((server, capability))
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        match self {
            Self::Describe { version } => Description {
                protocol: NUMBER,
                version: *version,
            }
            .encode(),
            Self::Create { program } | Self::CreateHere { program } => {
                Message::success([program.get(), 0, 0, 0])
            }
            Self::Wait { program, ending } | Self::WaitNow { program, ending } => {
                let [how, third, fourth] = ending.words();
                Message::success([program.get(), how, third, fourth])
            }
            Self::Make { capability } | Self::Offer { capability } => {
                Message::success([0; 4]).with_capability(*capability)
            }
            Self::Connect { server, capability } | Self::ConnectLater { server, capability } => {
                Message::success([server.get(), 0, 0, 0]).with_capability(*capability)
            }
            Self::NextGone { program } => {
                let program = program.map_or(0, ProgramNumber::get);
                Message::success([program, 0, 0, 0])
            }
            Self::Screen { screen } => {
                Message::success(screen.map_or([0; 4], |screen| screen.words()))
            }
            Self::NextProgram { program } => {
                Message::success(program.map_or([0; 4], |program| program.words()))
            }
            Self::NameOf { name } => {
                Message::success(name.map_or([0; 4], |name| name_words(&name)))
            }
            Self::Memory(overview) => Message::success(overview.words()),
            Self::ClockRate(rate) => {
                let steady = u64::from(rate.is_steady);
                Message::success([rate.per_second, steady, 0, 0])
            }
            Self::Creator { creator } => {
                let creator = creator.map_or(0, ProgramNumber::get);
                Message::success([creator, 0, 0, 0])
            }
            Self::PciArea { area } => Message::success(area.map_or([0; 4], |area| area.words())),
            Self::DeviceIsOff { pages } => Message::success([*pages, 0, 0, 0]),
            Self::TimeOf { time } => Message::success(time.map_or([0; 4], |time| time.words())),
            Self::GiveDevice { is_limited } => Message::success([u64::from(*is_limited), 0, 0, 0]),
            Self::InterruptMessage { address, value } => Message::success([*address, *value, 0, 0]),
            Self::IsUntrusted { is_untrusted } => {
                Message::success([u64::from(*is_untrusted), 0, 0, 0])
            }
            Self::PowerOff(power_off) => {
                Message::success(power_off.map_or([0; 4], PowerOff::words))
            }
            Self::KernelText { length, bytes } => Message::success(text_words(*length, bytes)),
            Self::BootDisk {
                id: [first, second],
            } => Message::success([*first, *second, 0, 0]),
            Self::MayConnect { is_allowed } => Message::success([u64::from(*is_allowed), 0, 0, 0]),
            Self::Copy { program, next } => {
                let next = next.map_or(0, NonZeroU64::get);
                Message::success([program.get(), next, 0, 0])
            }
            Self::Handle { before } => Message::success([before.0, 0, 0, 0]),
            Self::SendSignal { programs } => Message::success([*programs, 0, 0, 0]),
            Self::NextSignal { signal, others } => {
                Message::success([signal.map_or(0, Signal::get), others.0, 0, 0])
            }
            Self::GroupOf { group, first } => Message::success([group.get(), first.get(), 0, 0]),
            Self::Fill
            | Self::Allow
            | Self::Begin
            | Self::Stop
            | Self::Listen
            | Self::Watch
            | Self::GivePorts
            | Self::Unwatch
            | Self::GiveInterrupt
            | Self::GiveMemory
            | Self::SetName
            | Self::AllowInspect
            | Self::GiveShare
            | Self::MarkUntrusted
            | Self::GiveMorePorts
            | Self::AllowCopies
            | Self::SetGroup => Message::success([0; 4]),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        // The answer to a request that returns nothing.
        let done = |answer: Self| {
            let [] = message.results()?;
            Ok(answer)
        };
        match request {
            Request::Describe => {
                let Description { version, .. } = Description::decode(NUMBER, message)?;
                Ok(Self::Describe { version })
            }
            Request::Create { .. } => {
                let [program] = message.results()?;
                let program = decode_program(program)?;
                Ok(Self::Create { program })
            }
            Request::Fill { .. } => done(Self::Fill),
            Request::Allow { .. } => done(Self::Allow),
            Request::Begin { .. } => done(Self::Begin),
            Request::Exit { .. } | Request::Become { .. } => {
                // An error can come, but nothing that reports success.
                let [_, _, _, _] = message.results()?;
                Err(Failure::Malformed)
            }
            Request::Stop { .. } => done(Self::Stop),
            Request::Wait { program: wanted } => {
                let (program, ending) = decode_result(message, *wanted)?;
                Ok(Self::Wait { program, ending })
            }
            Request::Make { .. } => {
                let [] = message.results()?;
                let capability = message.capability.ok_or(Failure::Malformed)?;
                Ok(Self::Make { capability })
            }
            Request::Offer { .. } => {
                let [] = message.results()?;
                let capability = message.capability.ok_or(Failure::Malformed)?;
                Ok(Self::Offer { capability })
            }
            Request::Connect { .. } => {
                let (server, capability) = decode_connection(message)?;
                Ok(Self::Connect { server, capability })
            }
            Request::ConnectLater { .. } => {
                let (server, capability) = decode_connection(message)?;
                Ok(Self::ConnectLater { server, capability })
            }
            Request::Listen { .. } => done(Self::Listen),
            Request::Watch { .. } => done(Self::Watch),
            Request::NextGone => {
                let [program] = message.results()?;
                let program = match program {
                    0 => None,
                    _ => Some(decode_program(program)?),
                };
                Ok(Self::NextGone { program })
            }
            Request::GivePorts { .. } => done(Self::GivePorts),
            Request::Unwatch { .. } => done(Self::Unwatch),
            Request::GiveInterrupt { .. } => done(Self::GiveInterrupt),
            Request::GiveMemory { .. } => done(Self::GiveMemory),
            Request::SetName { .. } => done(Self::SetName),
            Request::AllowInspect { .. } => done(Self::AllowInspect),
            Request::Screen => {
                let screen = match message.results()? {
                    [0, 0, 0, 0] => None,
                    words => Some(Screen::from_words(words).ok_or(Failure::Malformed)?),
                };
                Ok(Self::Screen { screen })
            }
            Request::NextProgram { after } => {
                let program = match message.results()? {
                    [0, 0, 0, 0] => None,
                    words => {
                        let note = ProgramNote::from_words(words).ok_or(Failure::Malformed)?;
                        if note.program.get() <= *after {
                            return Err(Failure::Malformed);
                        }
                        Some(note)
                    }
                };
                Ok(Self::NextProgram { program })
            }
            Request::NameOf { .. } => {
                let name = match message.results()? {
                    [0, 0, 0] => None,
                    words => Some(Name::from_words(words).ok_or(Failure::Malformed)?),
                };
                Ok(Self::NameOf { name })
            }
            Request::Memory => Overview::from_words(message.results()?)
                .map(Self::Memory)
                .ok_or(Failure::Malformed),
            Request::ClockRate => {
                let [per_second, steady] = message.results()?;
                if per_second == 0 || steady > 1 {
                    return Err(Failure::Malformed);
                }
                Ok(Self::ClockRate(ClockRate {
                    per_second,
                    is_steady: steady == 1,
                }))
            }
            Request::Creator { program } => {
                let [creator] = message.results()?;
                // Only `init` has none.
                if (creator == 0) != (*program == ProgramNumber::INIT.get()) {
                    return Err(Failure::Malformed);
                }
                let creator = match creator {
                    0 => None,
                    _ => Some(ProgramNumber::new(creator).ok_or(Failure::Malformed)?),
                };
                Ok(Self::Creator { creator })
            }
            Request::PciArea => {
                let area = match message.results()? {
                    [0, 0, 0] => None,
                    words => Some(PciArea::from_words(words).ok_or(Failure::Malformed)?),
                };
                Ok(Self::PciArea { area })
            }
            Request::DeviceIsOff { .. } => {
                let [pages] = message.results()?;
                Ok(Self::DeviceIsOff { pages })
            }
            Request::GiveShare { .. } => done(Self::GiveShare),
            Request::TimeOf { .. } => {
                let time = match message.results()? {
                    [0, 0, 0] => None,
                    words => Some(TimeNote::from_words(words).ok_or(Failure::Malformed)?),
                };
                Ok(Self::TimeOf { time })
            }
            Request::GiveDevice { .. } => {
                let is_limited = decode_flag(message)?;
                Ok(Self::GiveDevice { is_limited })
            }
            Request::InterruptMessage { .. } => {
                let [address, value] = message.results()?;
                Ok(Self::InterruptMessage { address, value })
            }
            Request::MarkUntrusted { .. } => done(Self::MarkUntrusted),
            Request::IsUntrusted { .. } => {
                let is_untrusted = decode_flag(message)?;
                Ok(Self::IsUntrusted { is_untrusted })
            }
            Request::PowerOff => {
                let power_off = match message.results()? {
                    [0, 0, 0] => None,
                    [first, second, command] => Some(
                        PowerOff::from_words([first, second, command, 0])
                            .ok_or(Failure::Malformed)?,
                    ),
                };
                Ok(Self::PowerOff(power_off))
            }
            Request::KernelText { .. } => decode_text(message),
            Request::GiveMorePorts { .. } => done(Self::GiveMorePorts),
            Request::BootDisk => {
                let id = message.results()?;
                Ok(Self::BootDisk { id })
            }
            Request::MayConnect { .. } => {
                let is_allowed = decode_flag(message)?;
                Ok(Self::MayConnect { is_allowed })
            }
            Request::AllowCopies { .. } => done(Self::AllowCopies),
            Request::CreateHere { .. } => {
                let [program] = message.results()?;
                let program = decode_program(program)?;
                Ok(Self::CreateHere { program })
            }
            Request::Copy { begun } => {
                let [program, next] = message.results()?;
                if begun.is_some_and(|(copy, _)| copy.get() != program) {
                    return Err(Failure::Malformed);
                }
                Ok(Self::Copy {
                    program: decode_program(program)?,
                    next: NonZeroU64::new(next),
                })
            }
            Request::WaitNow {
                program: wanted, ..
            } => {
                let (program, ending) = decode_result(message, *wanted)?;
                Ok(Self::WaitNow { program, ending })
            }
            Request::Handle { .. } => {
                let [before] = message.results()?;
                let before = SignalSet(before);
                // Nobody can handle that one.
                if before.has(Signal::KILL) {
                    return Err(Failure::Malformed);
                }
                Ok(Self::Handle { before })
            }
            Request::SendSignal { .. } => {
                let [programs] = message.results()?;
                Ok(Self::SendSignal { programs })
            }
            Request::NextSignal { of } => {
                let [signal, others]: [u64; 2] = message.results()?;
                let signal = match signal {
                    0 => None,
                    _ => Some(Signal::new(signal).ok_or(Failure::Malformed)?),
                };
                let others = SignalSet(others);
                // It is the lowest one of the set, and is not among the others.
                let next = others.common(*of).lowest();
                let is_right = match signal {
                    Some(signal) => of.has(signal) && next.is_none_or(|next| next > signal),
                    None => next.is_none(),
                };
                if !is_right {
                    return Err(Failure::Malformed);
                }
                Ok(Self::NextSignal { signal, others })
            }
            Request::SetGroup { .. } => done(Self::SetGroup),
            Request::GroupOf { .. } => {
                let [group, first] = message.results()?;
                Ok(Self::GroupOf {
                    group: ProgramNumber::new(group).ok_or(Failure::Malformed)?,
                    first: ProgramNumber::new(first).ok_or(Failure::Malformed)?,
                })
            }
        }
    }
}
