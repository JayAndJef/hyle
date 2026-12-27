//! A tiny root program that follows `docs/spec` word by word, without any care for speed.
//!
//! It shows two things about the tests. All of them pass with it, so they do not ask for
//! more than the pages say. And if it makes a [`Mistake`], the random sequences notice
//! that. It is not the model: the [model](super::model) only watches, and accepts everything
//! that the pages allow. This one has to decide.

use std::boxed::Box;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::string::{String, ToString};
use std::vec::Vec;

use protocol::memory::Request as MemoryRequest;
use protocol::memory::{ARCHIVE_START, Access, CHOICE_START, MAP_END, PAGE_SIZE, STACK_START};
use protocol::memory::{DeviceAccess, MAX_DEVICE_PAGES_RANGES, MAX_PIECES, PIECE_PAGES, Place};
use protocol::programs::{Crash, DEVICE_COST, Ending, ObjectKind, Permission, Request};
use protocol::{Argument, Badge, Error, Message, Name, TypedRequest};

use super::subject::{Arrived, Computer, Event, Given, RamUse, Seen, Subject, Thread, message_for};

/// Something that the tiny root program does wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mistake {
    /// The limits of its programs do not count for a creator.
    GivesTooMuch,
    /// `create` allows one Page less than is left.
    GivesTooLittle,
    /// The limit of a program comes back as soon as it is stopped.
    LimitComesBackEarly,
    /// A result counts as nothing.
    ResultIsFree,
    /// A result goes on counting as the whole limit.
    ResultIsExpensive,
    /// There is one place more than the RAM allows.
    OnePlaceTooMany,
    /// Results do not take up a place.
    ResultsTakeNoPlace,
    /// `wait` answers when the program is gone, and not its family.
    WaitIsEarly,
    /// `wait` with 0 returns the newest result.
    WaitIsBackwards,
    /// `wait` does not answer at the end.
    WaitForgets,
    /// A later end replaces the result.
    LastEndingCounts,
    /// The lowest program is stopped first.
    StopsFromBelow,
    /// Each program is cleaned up as soon as it is stopped.
    CleansBeforeAllAreStopped,
    /// Programs that were created during the ending are missed.
    MissesNewPrograms,
    /// The children of an ended program go to `init`.
    HandsOver,
    /// Memory goes before the Endpoint.
    WrongOrder,
    /// Somebody hears of the end before the memory is free.
    TellsEarly,
    /// Only watchers of the first program of a family hear of its end.
    TellsOnlyOfTheFirst,
    /// `next_gone` returns the newest first.
    NewsAreBackwards,
    /// The Notification is not signalled.
    DoesNotSignal,
    /// The creator is not signalled when one of its programs is Ended.
    DoesNotSignalCreator,
    /// The creator is signalled as soon as its program is stopped.
    SignalsCreatorEarly,
    /// The creator of the creator is signalled too.
    SignalsAllAbove,
    /// `unwatch` leaves what has ended already.
    UnwatchLeavesNews,
    /// `unwatch` leaves what has not ended yet.
    UnwatchLeavesWatch,
    /// One Page of each program is lost.
    LosesRam,
    /// One Page of each program is given back twice.
    FreesTwice,
    /// One step frees everything.
    StepIsLarge,
    /// One step stops two programs.
    StepStopsTwo,
    /// `step` says that nothing is left while there is.
    StepGivesUp,
    /// The ports stay.
    KeepsPorts,
    /// Everybody can hand out ports.
    EverybodyGivesPorts,
    /// A second range of ports replaces the first.
    PortsTwice,
    /// The ports from `give_more_ports` stay.
    KeepsMorePorts,
    /// Everybody can hand out more ports.
    EverybodyGivesMorePorts,
    /// A program can get more than 3 further ranges of ports.
    FourthMorePorts,
    /// A program without ports in slot 2 can get further ones.
    MorePortsWithoutPorts,
    /// The newest range is in slot 7.
    MorePortsAreBackwards,
    /// The same range cannot be given twice.
    MorePortsOnce,
    /// Everybody can ask how to switch the computer off.
    PowerOffForEverybody,
    /// `power_off` says that nobody knows it.
    PowerOffIsMissing,
    /// Everybody can ask from which disk Hyle has started.
    BootDiskForEverybody,
    /// The two halves of the disk's number are in the wrong order.
    BootDiskIsTurned,
    /// Everybody can read the text of the kernel.
    TextForEverybody,
    /// `kernel_text` returns at most 23 bytes.
    TextIsShort,
    /// `kernel_text` leaves out a last part with fewer than 24 bytes.
    TextHasNoEnd,
    /// After its end, the text begins again.
    TextStartsAgain,
    /// The interrupts stay.
    KeepsInterrupts,
    /// Everybody can hand out interrupts.
    EverybodyGivesInterrupts,
    /// A program can get an interrupt that it has already.
    InterruptTwice,
    /// A program can get more than 4 interrupts.
    FifthInterrupt,
    /// The newest interrupt is in slot 3.
    InterruptsAreBackwards,
    /// The kept request of an ended program gets no answer.
    LeavesSomebodyWaiting,
    /// A service stays after the end of its server.
    KeepsService,
    /// A program can ask after its Thread was destroyed.
    AnswersTheDead,
    /// The connections of an ended client stay.
    KeepsConnections,
    /// The third word of `usage` holds only what runs.
    UsageForgetsResults,
    /// The Thread of the first program of a family is destroyed only with the next step.
    FirstStopsLate,
    /// A kept request gets its answer only when the Endpoint is destroyed.
    GoneComesLate,
    /// The programs of a client can only be watched after their `begin`.
    NewIsNotWatched,
    /// The programs of a client cannot be watched.
    ClientsAreAlone,
    /// The caller can watch its own programs that are new.
    WatchesOwnNew,
    /// Nobody can watch a program any more as soon as one above it has ended.
    EndingIsSeen,
    /// The services of a program end with its Thread.
    ServicesEndEarly,
    /// The place of a program is free as soon as it is stopped.
    PlaceIsFreeEarly,
    /// `next_gone` returns first what was stopped first.
    NewsByTheStop,
    /// `wait` with 0 returns first what was stopped first.
    WaitByTheStop,
    /// The kept request of a program gets no answer when `init` ends.
    InitLeavesOthers,
    /// The Pages of devices stay mapped when the memory is freed.
    KeepsDevices,
    /// The Pages of devices count towards the limit.
    DevicesCount,
    /// `unmap` takes only the Pages that it names out of a device range.
    UnmapSplitsDevices,
    /// `map_device` asks for no permission.
    DevicesForEverybody,
    /// A device range can lie in two ranges of `give_memory`.
    DevicesFromTwoRanges,
    /// A program can map a Page of a device twice.
    DevicesTwice,
    /// The kind of device memory is ignored.
    OnlyRegisters,
    /// Device memory can be shared.
    SharesDevices,
    /// There are 64 pieces of device memory.
    OnePieceTooMany,
    /// Device memory can be given away again as soon as a program is stopped.
    GrantEndsEarly,
    /// Device memory can never be given away again.
    GrantStays,
    /// Everybody can hand out device memory.
    EverybodyGivesMemory,
    /// Two programs can get the same device memory.
    MemoryForTwo,
    /// `give_memory` accepts Pages that belong to no device.
    GivesOrdinaryMemory,
    /// A program can get more than 8 ranges of device memory.
    NinthRange,
    /// Everybody can ask for the screen.
    ScreenForEverybody,
    /// Nobody needs the permission `inspect`.
    EverybodyInspects,
    /// `allow_inspect` changes nothing.
    InspectIsLost,
    /// A program can pass on `inspect` without having it.
    InspectFromEverybody,
    /// A second name does not replace the first.
    FirstNameCounts,
    /// `init` has no name.
    InitHasNoName,
    /// `next_program` leaves out new programs.
    ListSkipsNew,
    /// `next_program` leaves out programs that have ended.
    ListSkipsEnded,
    /// `next_program` says Ending as soon as somebody above the program has ended.
    ListShowsEndings,
    /// `next_program` does not count what a program has given to others.
    ListForgetsGiven,
    /// `next_program` says that a program that has ended counts as nothing.
    ListForgetsResults,
    /// `next_program` says that `init` has created everybody.
    ListKnowsOnlyInit,
    /// `memory` counts only programs that run.
    CountsOnlyRunning,
    /// `creator` answers for programs that are no clients.
    CreatorForStrangers,
    /// `creator` answers with the program of `init` at the top of the family.
    CreatorIsFirst,
    /// `may_connect` answers for programs that are no clients.
    NamesOfStrangers,
    /// `may_connect` answers for names that the caller may not offer.
    NamesOfOthers,
    /// `may_connect` looks for the client before it looks at the name.
    NameCountsLast,
    /// `may_connect` also says yes if the client may only offer the name.
    OfferIsConnect,
    /// `may_connect` says no as long as nobody offers the name.
    NameNeedsServer,
    /// `may_connect` answers with what the caller may do itself.
    NamesOfTheCaller,
    /// RAM for a device does not count for its program.
    LentIsFree,
    /// RAM for a device goes on counting after `unmap`.
    LentCountsForEver,
    /// RAM for a device can be used again after `unmap`.
    LentComesBack,
    /// RAM for a device can be used again after the end of its program.
    LentComesBackAtTheEnd,
    /// RAM for a device stays mapped after the end of its program.
    LentStaysMapped,
    /// RAM for a device can never be used again.
    LentIsLost,
    /// The second Page for a device does not lie behind the first.
    LentIsScattered,
    /// Nobody needs a device for RAM for a device.
    LentForEverybody,
    /// `unmap` takes only the Pages that it names out of RAM for a device.
    UnmapSplitsLent,
    /// RAM for a device can be shared.
    SharesLent,
    /// RAM for a device can be copied with `fill`.
    FillsFromLent,
    /// Ranges for a device that have been given back do not count towards the 63.
    LentRangesComeBack,
    /// Everybody can hand out devices.
    EverybodyGivesDevices,
    /// A device does not count for its driver.
    DeviceIsFree,
    /// A program can get a second device.
    SecondDevice,
    /// Two programs can have the same device.
    OneDeviceForTwo,
    /// A device can have a new driver only after `device_is_off`.
    DeviceStaysInUse,
    /// `interrupt_message` needs no device.
    MessageForEverybody,
    /// `interrupt_message` answers for interrupts of others.
    MessageOfOthers,
    /// A device that cannot be limited is given all the same.
    RefusedIsGiven,
    /// That a device cannot be limited counts before all limits.
    RefusedComesFirst,
    /// `give_device` never says that a device is limited.
    LimitedIsSecret,
    /// `give_device` says that a device is limited, although nothing does that.
    LimitedIsClaimed,
    /// RAM for a limited device is free only after `device_is_off`.
    LimitedIsKept,
    /// `device_is_off` counts Pages that are free already.
    LimitedCountsForOff,
    /// Ranges for a limited device that are gone count towards the 63.
    LimitedRangesCount,
    /// A limited device reaches a range after `unmap`.
    DeviceKeepsRange,
    /// A limited device still reaches RAM after the end of its driver.
    DeviceStaysConnected,
    /// A limited device reaches nothing.
    DeviceReachesNothing,
    /// A limited device reaches only the first Page of a range.
    DeviceReachesFirst,
    /// All ranges have the same address for a limited device.
    RangesOnTop,
    /// `device_pages` answers the physical address, although the device is limited.
    PhysicalForLimited,
    /// What limits a device takes no RAM.
    DeviceNeedsNoRam,
    /// 33 programs can have a device.
    OneDriverTooMany,
    /// A program that has ended does not count towards the 32.
    DriversAreForgotten,
    /// Everybody can say that a device is off.
    OffForEverybody,
    /// A device can be off while its program is still there.
    OffIsEarly,
    /// A device can be off while programs below the driver are still there.
    OffForgetsTheFamily,
    /// `device_is_off` succeeds a second time.
    OffTwice,
    /// Everybody can ask for the settings of the PCI devices.
    PciForEverybody,
    /// `pci_area` says that there is none.
    PciIsMissing,
    /// Everybody can hand out shares of the processor's time.
    EverybodyGivesTime,
    /// A second share replaces the first.
    TimeTwice,
    /// Programs can have more than 920 thousandths together.
    TooMuchTime,
    /// The amount of a program can be given again as soon as it is stopped.
    TimeComesBackEarly,
    /// The amount of a program can never be given again.
    TimeIsLost,
    /// The amount of the kernel's share stays after the end of its program.
    KeepsAmount,
    /// Two programs get the same share.
    OneShareForTwo,
    /// A program without a share uses that of `init`.
    TimeOfInit,
    /// A program uses the share of its creator, although it has got one.
    TimeOfTheCreator,
    /// A program uses the share that the root program itself has.
    TimeOfTheRoot,
    /// Everybody can ask for the time of others.
    TimeForEverybody,
    /// `time_of` always names the program that was asked for.
    TimeNamesNobody,
    /// `time_of` says only what the program itself has used.
    TimeOfOneProgram,
    /// `time_of` still names a share after the end of a program.
    TimeOfTheDead,
    /// `mark_untrusted` changes nothing.
    MarkIsLost,
    /// `mark_untrusted` only makes a note, and the kernel does not hear of it.
    MarkMissesTheKernel,
    /// The programs of an untrusted one are trusted.
    MarkIsNotInherited,
    /// The programs of an untrusted one get their mark only when they begin.
    MarkIsInheritedLate,
    /// `mark_untrusted` succeeds although the processor offers no protection.
    MarkWithoutProtection,
    /// Missing protection counts before the errors about the program.
    ProtectionCountsFirst,
    /// `mark_untrusted` accepts a program that runs.
    MarksRunning,
    /// Everybody can mark every new program.
    MarksForeign,
    /// A second mark is an error.
    MarkTwiceFails,
    /// Everybody can ask for the marks of others.
    MarksForEverybody,
    /// A program that has ended counts as trusted.
    MarkEndsWithTheThread,
    /// `next_program` shows the mark together with the state.
    MarkShowsInTheState,
}

impl Mistake {
    pub(super) const ALL: [Self; 171] = [
        Self::GivesTooMuch,
        Self::GivesTooLittle,
        Self::LimitComesBackEarly,
        Self::ResultIsFree,
        Self::ResultIsExpensive,
        Self::OnePlaceTooMany,
        Self::ResultsTakeNoPlace,
        Self::WaitIsEarly,
        Self::WaitIsBackwards,
        Self::WaitForgets,
        Self::LastEndingCounts,
        Self::StopsFromBelow,
        Self::CleansBeforeAllAreStopped,
        Self::MissesNewPrograms,
        Self::HandsOver,
        Self::WrongOrder,
        Self::TellsEarly,
        Self::TellsOnlyOfTheFirst,
        Self::NewsAreBackwards,
        Self::DoesNotSignal,
        Self::DoesNotSignalCreator,
        Self::SignalsCreatorEarly,
        Self::SignalsAllAbove,
        Self::NewIsNotWatched,
        Self::ClientsAreAlone,
        Self::WatchesOwnNew,
        Self::UnwatchLeavesNews,
        Self::UnwatchLeavesWatch,
        Self::LosesRam,
        Self::FreesTwice,
        Self::StepIsLarge,
        Self::StepStopsTwo,
        Self::StepGivesUp,
        Self::KeepsPorts,
        Self::EverybodyGivesPorts,
        Self::PortsTwice,
        Self::KeepsMorePorts,
        Self::EverybodyGivesMorePorts,
        Self::FourthMorePorts,
        Self::MorePortsWithoutPorts,
        Self::MorePortsAreBackwards,
        Self::MorePortsOnce,
        Self::PowerOffForEverybody,
        Self::PowerOffIsMissing,
        Self::BootDiskForEverybody,
        Self::BootDiskIsTurned,
        Self::TextForEverybody,
        Self::TextIsShort,
        Self::TextHasNoEnd,
        Self::TextStartsAgain,
        Self::KeepsInterrupts,
        Self::EverybodyGivesInterrupts,
        Self::InterruptTwice,
        Self::FifthInterrupt,
        Self::InterruptsAreBackwards,
        Self::LeavesSomebodyWaiting,
        Self::KeepsService,
        Self::AnswersTheDead,
        Self::KeepsConnections,
        Self::UsageForgetsResults,
        Self::FirstStopsLate,
        Self::GoneComesLate,
        Self::EndingIsSeen,
        Self::ServicesEndEarly,
        Self::PlaceIsFreeEarly,
        Self::NewsByTheStop,
        Self::WaitByTheStop,
        Self::InitLeavesOthers,
        Self::KeepsDevices,
        Self::DevicesCount,
        Self::UnmapSplitsDevices,
        Self::DevicesForEverybody,
        Self::DevicesFromTwoRanges,
        Self::DevicesTwice,
        Self::OnlyRegisters,
        Self::SharesDevices,
        Self::OnePieceTooMany,
        Self::GrantEndsEarly,
        Self::GrantStays,
        Self::EverybodyGivesMemory,
        Self::MemoryForTwo,
        Self::GivesOrdinaryMemory,
        Self::NinthRange,
        Self::ScreenForEverybody,
        Self::EverybodyInspects,
        Self::InspectIsLost,
        Self::InspectFromEverybody,
        Self::FirstNameCounts,
        Self::InitHasNoName,
        Self::ListSkipsNew,
        Self::ListSkipsEnded,
        Self::ListShowsEndings,
        Self::ListForgetsGiven,
        Self::ListForgetsResults,
        Self::ListKnowsOnlyInit,
        Self::CountsOnlyRunning,
        Self::CreatorForStrangers,
        Self::CreatorIsFirst,
        Self::NamesOfStrangers,
        Self::NamesOfOthers,
        Self::NameCountsLast,
        Self::OfferIsConnect,
        Self::NameNeedsServer,
        Self::NamesOfTheCaller,
        Self::LentIsFree,
        Self::LentCountsForEver,
        Self::LentComesBack,
        Self::LentComesBackAtTheEnd,
        Self::LentStaysMapped,
        Self::LentIsLost,
        Self::LentIsScattered,
        Self::LentForEverybody,
        Self::UnmapSplitsLent,
        Self::SharesLent,
        Self::FillsFromLent,
        Self::LentRangesComeBack,
        Self::EverybodyGivesDevices,
        Self::DeviceIsFree,
        Self::SecondDevice,
        Self::OneDeviceForTwo,
        Self::DeviceStaysInUse,
        Self::MessageForEverybody,
        Self::MessageOfOthers,
        Self::RefusedIsGiven,
        Self::RefusedComesFirst,
        Self::LimitedIsSecret,
        Self::LimitedIsClaimed,
        Self::LimitedIsKept,
        Self::LimitedCountsForOff,
        Self::LimitedRangesCount,
        Self::DeviceKeepsRange,
        Self::DeviceStaysConnected,
        Self::DeviceReachesNothing,
        Self::DeviceReachesFirst,
        Self::RangesOnTop,
        Self::PhysicalForLimited,
        Self::DeviceNeedsNoRam,
        Self::OneDriverTooMany,
        Self::DriversAreForgotten,
        Self::OffForEverybody,
        Self::OffIsEarly,
        Self::OffForgetsTheFamily,
        Self::OffTwice,
        Self::PciForEverybody,
        Self::PciIsMissing,
        Self::EverybodyGivesTime,
        Self::TimeTwice,
        Self::TooMuchTime,
        Self::TimeComesBackEarly,
        Self::TimeIsLost,
        Self::KeepsAmount,
        Self::OneShareForTwo,
        Self::TimeOfInit,
        Self::TimeOfTheCreator,
        Self::TimeOfTheRoot,
        Self::TimeForEverybody,
        Self::TimeNamesNobody,
        Self::TimeOfOneProgram,
        Self::TimeOfTheDead,
        Self::MarkIsLost,
        Self::MarkMissesTheKernel,
        Self::MarkIsNotInherited,
        Self::MarkIsInheritedLate,
        Self::MarkWithoutProtection,
        Self::ProtectionCountsFirst,
        Self::MarksRunning,
        Self::MarksForeign,
        Self::MarkTwiceFails,
        Self::MarksForEverybody,
        Self::MarkEndsWithTheThread,
        Self::MarkShowsInTheState,
    ];
}

/// An answer without its form: words and capability.
type Reply = Result<Words, Error>;

/// The words of an answer, and what comes along.
type Words = ([u64; 4], Option<Given>);

fn length(length: usize) -> u64 {
    u64::try_from(length).unwrap()
}

const NOTHING: Reply = Ok(([0; 4], None));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    New,
    Running,
    /// How much has been taken back: from 0 on, as in [`Tiny::clean`].
    Ending(u8),
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Waits {
    End(u64),
    Service(String),
}

/// A range that another program shares.
#[derive(Clone, Debug)]
struct Loan {
    first: u64,
    count: u64,
    access: Access,
    /// `None` after its end.
    share: Option<u64>,
    replaced: BTreeSet<u64>,
}

#[derive(Clone, Debug)]
struct Share {
    owner: u64,
    borrower: u64,
    first: u64,
    count: u64,
    access: Access,
}

/// A range of device memory. All numbers are those of Pages.
#[derive(Clone, Copy, Debug)]
struct Device {
    first: u64,
    count: u64,
    physical: u64,
    kind: DeviceAccess,
}

/// RAM that a device can use too. All numbers are those of Pages.
#[derive(Clone, Copy, Debug)]
struct Lent {
    first: u64,
    count: u64,
    physical: u64,
    /// Where the device finds it.
    there: u64,
}

/// What a program with a device has got, until the device is off.
#[derive(Clone, Debug, Default)]
struct Driver {
    /// Where its device is.
    device: u16,
    /// All that nobody else can have: the first physical Page, and how many.
    ranges: Vec<(u64, u64)>,
    /// How many ranges there have been.
    count: u64,
    /// How many Pages it has asked for that only `device_is_off` can free.
    pages: u64,
    /// Whether the device reaches the ranges of its driver, because it is limited.
    is_connected: bool,
    /// The ranges that it still reaches after `unmap`, by mistake.
    kept: Vec<Lent>,
}

/// Whether two ranges of Pages have one in common.
fn overlap((a, a_count): (u64, u64), (b, b_count): (u64, u64)) -> bool {
    a < b + b_count && b < a + a_count
}

/// A share of the processor's time that a program has got.
#[derive(Clone, Copy, Debug)]
struct Time {
    amount: u64,
    /// The number of the kernel's share.
    number: u64,
}

#[derive(Clone, Debug)]
struct Program {
    creator: u64,
    limit: u64,
    state: State,
    thread: Option<Thread>,
    has_root: bool,
    has_endpoint: bool,
    has_memory: bool,
    names: BTreeMap<String, (bool, bool)>,
    services: BTreeSet<String>,
    servers: BTreeSet<u64>,
    objects: Vec<ObjectKind>,
    ports: Option<(u64, u64)>,
    more_ports: Vec<(u64, u64)>,
    time: Option<Time>,
    /// How long its Thread has run.
    has_run: u64,
    interrupts: Vec<u64>,
    notification: Option<u64>,
    watched: BTreeSet<u64>,
    news: VecDeque<u64>,
    waits: Option<Waits>,
    /// How it has ended by itself. `None` for those that end with somebody above them.
    ending: Option<Ending>,
    /// Its Pages by number, without stack and archive.
    pages: BTreeMap<u64, Access>,
    loans: Vec<Loan>,
    archive: u64,
    /// The Pages that it has used.
    touched: BTreeSet<u64>,
    /// How many Pages have been freed during its end.
    freed: u64,
    name: Option<Name>,
    inspects: bool,
    is_untrusted: bool,
    /// The device memory that it may use: the first Page, and how many.
    grants: Vec<(u64, u64)>,
    devices: Vec<Device>,
    /// Whether its device Pages count, by mistake.
    counts_devices: bool,
    /// How many Pages count for its device.
    device_cost: u64,
    lent: Vec<Lent>,
    /// Whether RAM for a device does not count, by mistake.
    lent_is_free: bool,
    /// How many Pages count that it has given back, by mistake.
    old_lent: u64,
}

impl Program {
    fn new(creator: u64, limit: u64, thread: Thread) -> Self {
        Self {
            creator,
            limit,
            state: State::New,
            thread: Some(thread),
            has_root: true,
            has_endpoint: true,
            has_memory: true,
            names: BTreeMap::new(),
            services: BTreeSet::new(),
            servers: BTreeSet::new(),
            objects: Vec::new(),
            ports: None,
            more_ports: Vec::new(),
            time: None,
            has_run: 0,
            interrupts: Vec::new(),
            notification: None,
            watched: BTreeSet::new(),
            news: VecDeque::new(),
            waits: None,
            ending: None,
            pages: BTreeMap::new(),
            loans: Vec::new(),
            archive: 0,
            touched: BTreeSet::new(),
            freed: 0,
            name: None,
            inspects: false,
            is_untrusted: false,
            grants: Vec::new(),
            devices: Vec::new(),
            counts_devices: false,
            device_cost: 0,
            lent: Vec::new(),
            lent_is_free: false,
            old_lent: 0,
        }
    }

    fn loan(&self, page: u64) -> Option<&Loan> {
        let mut loans = self.loans.iter();
        loans.find(|loan| (loan.first..loan.first + loan.count).contains(&page))
    }

    /// What it may do with this Page of its own ranges, its stack or the archive.
    fn own_access(&self, page: u64) -> Option<Access> {
        let (stack, archive) = (STACK_START / PAGE_SIZE, ARCHIVE_START / PAGE_SIZE);
        if (stack..stack + 64).contains(&page) {
            Some(Access::ReadWrite)
        } else if (archive..archive + self.archive).contains(&page) {
            Some(Access::Read)
        } else {
            self.pages.get(&page).copied()
        }
    }

    fn device(&self, page: u64) -> Option<&Device> {
        let mut devices = self.devices.iter();
        devices.find(|device| overlap((device.first, device.count), (page, 1)))
    }

    fn lent(&self, page: u64) -> Option<&Lent> {
        let mut lent = self.lent.iter();
        lent.find(|lent| overlap((lent.first, lent.count), (page, 1)))
    }

    /// How many Pages it has that a device can use too.
    fn lent_pages(&self) -> u64 {
        self.lent.iter().map(|lent| lent.count).sum()
    }

    fn is_free(&self, first: u64, count: u64) -> bool {
        let mut pages = first..first + count;
        pages.all(|page| {
            let is_own = self.own_access(page).is_some() || self.device(page).is_some();
            !is_own && self.loan(page).is_none() && self.lent(page).is_none()
        })
    }

    /// The lowest address that the server chooses for this many Pages.
    fn choose(&self, count: u64) -> u64 {
        let first = CHOICE_START / PAGE_SIZE;
        (first..).find(|first| self.is_free(*first, count)).unwrap()
    }

    /// How many Pages count, without those that it has given away.
    fn own(&self) -> u64 {
        let loans = self.loans.iter();
        let archive = ARCHIVE_START / PAGE_SIZE;
        let pages = self.pages.keys().copied();
        let pages = pages.chain(archive..archive + self.archive);
        let pages = pages.chain(
            loans
                .clone()
                .flat_map(|loan| loan.first..loan.first + loan.count),
        );
        let devices = self.devices.iter();
        let devices = devices.flat_map(|device| device.first..device.first + device.count);
        let pages = pages.chain(devices.clone());
        let lent = self.lent.iter();
        let pages = pages.chain(lent.flat_map(|lent| lent.first..lent.first + lent.count));
        let tables = pages.flat_map(|page| (1..=3).map(move |level| (level, page >> (9 * level))));
        let tables: BTreeSet<(u32, u64)> = tables.collect();
        let loans = loans.map(|loan| 2 * loan.count.div_ceil(127) + length(loan.replaced.len()));
        let own = length(self.pages.len() + 2 * tables.len());
        let devices = if self.counts_devices {
            length(devices.count())
        } else {
            0
        };
        let lent = if self.lent_is_free {
            0
        } else {
            self.lent_pages()
        };
        let devices = devices + self.device_cost;
        80 + self.archive + own + loans.sum::<u64>() + devices + lent + self.old_lent
    }
}

/// The tiny root program.
#[derive(Debug)]
pub(super) struct Tiny {
    computer: Computer,
    mistake: Option<Mistake>,
    programs: BTreeMap<u64, Program>,
    next: u64,
    /// The programs that still have to be stopped.
    stopping: VecDeque<u64>,
    /// The programs that still have to be cleaned up.
    cleaning: VecDeque<u64>,
    /// The programs with a result, in the order in which they ended.
    ended: Vec<u64>,
    /// The services for which more programs may wait than there was time to answer.
    late: VecDeque<String>,
    shares: BTreeMap<u64, Share>,
    next_share: u64,
    owners: BTreeMap<u64, u64>,
    revoked: BTreeSet<u64>,
    /// What is at the start of a Page, by owner and number of the Page. All others hold 0.
    values: BTreeMap<(u64, u64), u64>,
    /// How many Pages were lost, by mistake.
    lost: u64,
    events: Vec<Event>,
    init_ending: Option<Ending>,
    /// All programs that were stopped, in this order.
    stopped: Vec<u64>,
    /// How long the Threads with each share of the time have run.
    used_time: BTreeMap<u64, u64>,
    /// The shares of programs that are gone, by mistake.
    lost_time: Vec<Time>,
    /// The amounts of such shares by their numbers, by another mistake.
    old_amounts: BTreeMap<u64, u64>,
    /// The device memory of programs that are gone, by mistake.
    old_grants: Vec<(u64, u64)>,
    /// The programs with a device, until that is off.
    drivers: BTreeMap<u64, Driver>,
    /// The programs whose device is off.
    off: BTreeSet<u64>,
}

impl Tiny {
    pub(super) fn start(computer: Computer, mistake: Option<Mistake>) -> Box<dyn Subject> {
        Box::new(Self {
            computer,
            mistake,
            programs: BTreeMap::new(),
            next: 1,
            stopping: VecDeque::new(),
            cleaning: VecDeque::new(),
            ended: Vec::new(),
            late: VecDeque::new(),
            shares: BTreeMap::new(),
            next_share: 1,
            owners: BTreeMap::new(),
            revoked: BTreeSet::new(),
            values: BTreeMap::new(),
            lost: 0,
            events: Vec::new(),
            init_ending: None,
            stopped: Vec::new(),
            used_time: BTreeMap::new(),
            lost_time: Vec::new(),
            old_amounts: BTreeMap::new(),
            old_grants: Vec::new(),
            drivers: BTreeMap::new(),
            off: BTreeSet::new(),
        })
    }

    fn does(&self, mistake: Mistake) -> bool {
        self.mistake == Some(mistake)
    }

    fn has_iommu(&self) -> bool {
        self.computer.iommu.is_some()
    }

    fn at(&mut self, number: u64) -> &mut Program {
        self.programs.get_mut(&number).unwrap()
    }

    fn free(&self) -> u64 {
        let programs = self.programs.values().filter(|program| program.has_memory);
        // What a device can use is not free, whoever had it.
        let used = programs.map(|program| {
            let lent = if program.lent_is_free {
                0
            } else {
                program.lent_pages()
            };
            // If nothing limits the device, it counts although it needs no RAM.
            let needs_ram = self.has_iommu() && !self.does(Mistake::DeviceNeedsNoRam);
            let device = if needs_ram { 0 } else { program.device_cost };
            let without = lent + program.old_lent + device;
            program.own() - program.freed - without
        });
        let used: u64 = used.sum();
        let lent = self.drivers.values().flat_map(|driver| &driver.ranges);
        let lent: u64 = lent.map(|(_, count)| count).sum();
        self.computer.pages.saturating_sub(used + lent + self.lost)
    }

    fn children(&self, creator: u64) -> Vec<u64> {
        let programs = self.programs.iter();
        let children = programs.filter(|(_, program)| program.creator == creator);
        children.map(|(number, _)| *number).collect()
    }

    /// How many Pages count for the programs that `who` has created.
    fn given(&self, who: u64) -> u64 {
        let count = |child: u64| match self.programs[&child].state {
            State::Ended if self.does(Mistake::ResultIsFree) => 0,
            State::Ended if !self.does(Mistake::ResultIsExpensive) => 80,
            State::Ending(_) if self.does(Mistake::LimitComesBackEarly) => 80,
            _ => self.programs[&child].limit,
        };
        self.children(who).into_iter().map(count).sum()
    }

    /// Whether so many more Pages are within the limit of `who`.
    fn may_have(&self, who: u64, more: u64) -> bool {
        let program = &self.programs[&who];
        more.saturating_add(program.own() + self.given(who)) <= program.limit
    }

    fn answer(&mut self, who: u64, reply: Reply) {
        let (message, given) = match reply {
            Ok((words, given)) => (Message::success(words), given),
            Err(error) => (error.encode(), None),
        };
        self.events.push(Event::Answer(who, message, given));
    }

    fn may_connect(&self, who: u64, name: &str) -> bool {
        let names = &self.programs[&who].names;
        who == 1 || names.get(name).is_some_and(|name| name.0)
    }

    fn may_offer(&self, who: u64, name: &str) -> bool {
        let names = &self.programs[&who].names;
        let is_own = name.starts_with(&(who.to_string() + "/"));
        who == 1 || is_own || names.get(name).is_some_and(|name| name.1)
    }

    fn server(&self, name: &str) -> Option<u64> {
        let mut programs = self.programs.iter();
        let server = programs.find(|(_, program)| program.services.contains(name));
        server.map(|(number, _)| *number)
    }

    /// Whether `who` may watch `other`.
    fn may_watch(&self, who: u64, other: u64) -> bool {
        let Some(program) = self.programs.get(&other) else {
            return false;
        };
        let is_new = program.state == State::New;
        let of_client = self
            .programs
            .get(&program.creator)
            .is_some_and(|creator| creator.servers.contains(&who));
        let is_there =
            program.state == State::Running || (is_new && !self.does(Mistake::NewIsNotWatched));
        let is_own_new = is_new && program.creator == who && self.does(Mistake::WatchesOwnNew);
        self.knows(who, other)
            || (of_client && is_there && !self.does(Mistake::ClientsAreAlone))
            || is_own_new
    }

    /// Whether `who` may share memory with `other`.
    fn knows(&self, who: u64, other: u64) -> bool {
        let is_hidden = self.does(Mistake::EndingIsSeen) && self.has_ended_above(other);
        self.programs.get(&other).is_some_and(|program| {
            program.state == State::Running
                && !is_hidden
                && (program.creator == who
                    || program.servers.contains(&who)
                    || self.programs[&who].servers.contains(&other))
        })
    }

    /// Whether a program above this one has ended.
    fn has_ended_above(&self, number: u64) -> bool {
        let mut next = self.programs.get(&number);
        while let Some(program) = next {
            if program.thread.is_none() {
                return true;
            }
            next = self.programs.get(&program.creator);
        }
        false
    }

    fn new_child(&self, who: u64, number: u64) -> Result<(), Error> {
        match self.programs.get(&number) {
            Some(child) if child.creator != who => Err(Error::NotFound),
            Some(child) if child.state == State::New => Ok(()),
            Some(_) => Err(Error::NotAllowed),
            None => Err(Error::NotFound),
        }
    }

    fn connect(&mut self, who: u64, name: &str) -> Reply {
        if !self.may_connect(who, name) || self.programs[&who].services.contains(name) {
            return Err(Error::NotAllowed);
        }
        let server = self.server(name).ok_or(Error::NotFound)?;
        let servers = &self.programs[&who].servers;
        if servers.len() == 32 && !servers.contains(&server) {
            return Err(Error::LimitReached);
        }
        if !self.at(who).servers.insert(server) {
            self.events.push(Event::Disconnect(who));
        }
        let badge = who;
        Ok(([server, 0, 0, 0], Some(Given::Connection { server, badge })))
    }

    fn signal(&mut self, program: u64) {
        let Some(notification) = self.programs[&program].notification else {
            return;
        };
        if self.revoked.contains(&notification) {
            self.at(program).notification = None;
        } else {
            let event = Event::Signal {
                program,
                notification,
            };
            self.events.push(event);
        }
    }

    /// Lets a program end that has done or got something.
    fn end(&mut self, number: u64, ending: Ending) {
        let is_late = self.does(Mistake::LastEndingCounts);
        let program = self.at(number);
        if matches!(program.state, State::Ending(_) | State::Ended) {
            if is_late && program.ending.is_some() {
                program.ending = Some(ending);
            }
            return;
        }
        program.ending = Some(ending);
        if number == 1 {
            self.init_ending = Some(ending);
        }
        let creator = self.programs[&number].creator;
        if self.does(Mistake::SignalsCreatorEarly) && self.programs.contains_key(&creator) {
            self.signal(creator);
        }
        if self.does(Mistake::FirstStopsLate) {
            self.stopping.push_front(number);
        } else {
            self.stop(number);
        }
        // Everybody further down.
        let mut family = self.children(number);
        let mut index = 0;
        while let Some(member) = family.get(index) {
            family.extend(self.children(*member));
            index += 1;
        }
        if self.does(Mistake::StopsFromBelow) {
            family.reverse();
            self.stopping.extend(family);
        } else if self.does(Mistake::MissesNewPrograms) {
            self.stopping.extend(family);
        }
    }

    /// Stops the next program.
    fn stop_one(&mut self) {
        let number = self.stopping.pop_front().unwrap();
        // It is in the list twice if it has ended by itself after somebody above it.
        let has_thread = |program: &Program| program.thread.is_some();
        if self.programs.get(&number).is_some_and(has_thread) {
            self.stop(number);
        }
    }

    /// Destroys the Thread of a program. Those that it has created come next.
    fn stop(&mut self, number: u64) {
        self.events.push(Event::StopThread(number));
        let children = self.children(number);
        self.stopped.push(number);
        let program = self.at(number);
        program.thread = None;
        program.state = State::Ending(0);
        if self.does(Mistake::GrantEndsEarly) {
            self.at(number).grants.clear();
        }
        if self.does(Mistake::ServicesEndEarly) {
            self.at(number).services.clear();
        }
        // The page leaves the order open. Here, whoever was stopped last comes first, unless
        // another one is being cleaned up already.
        let is_busy = |last: &u64| self.programs[last].state != State::Ending(0);
        let mut place =
            self.cleaning.len() - usize::from(self.cleaning.back().is_some_and(is_busy));
        if self.does(Mistake::OffForgetsTheFamily) {
            // The page allows this order too. With the other one, the driver is always the last.
            place = 0;
        }
        self.cleaning.insert(place, number);
        if !self.does(Mistake::GoneComesLate) {
            self.refuse_kept(number);
        }
        if self.does(Mistake::MissesNewPrograms) || self.does(Mistake::StopsFromBelow) {
            return;
        }
        for child in children {
            if self.does(Mistake::HandsOver) {
                self.at(child).creator = 1;
            } else if matches!(self.programs[&child].state, State::New | State::Running) {
                self.stopping.push_back(child);
            }
        }
    }

    /// Answers the kept request of a program that has ended.
    fn refuse_kept(&mut self, number: u64) {
        let forgets = self.does(Mistake::LeavesSomebodyWaiting)
            || (self.does(Mistake::InitLeavesOthers) && self.init_ending.is_some());
        if self.at(number).waits.take().is_some() && !forgets {
            self.answer(number, Err(Error::Gone));
        }
    }

    /// Takes back the next part of what a program has. Returns whether it has more.
    fn clean(&mut self, number: u64) -> bool {
        let State::Ending(stage) = self.programs[&number].state else {
            self.at(number).state = State::Ending(0);
            return true;
        };
        let swap = self.does(Mistake::WrongOrder);
        match stage {
            0 => self.take_capabilities(number),
            1 if !swap => self.take_endpoint(number),
            2 if swap => self.take_endpoint(number),
            1 | 2 => {
                if self.does(Mistake::TellsEarly) {
                    self.tell(number);
                }
                if !self.free_some(number) {
                    return true;
                }
            }
            _ => return self.tell(number),
        }
        self.at(number).state = State::Ending(stage + 1);
        true
    }

    fn take_capabilities(&mut self, number: u64) {
        let keeps_ports = self.does(Mistake::KeepsPorts);
        let keeps_more = self.does(Mistake::KeepsMorePorts);
        let keeps_interrupts = self.does(Mistake::KeepsInterrupts);
        let keeps_connections = self.does(Mistake::KeepsConnections);
        let program = self.at(number);
        program.has_root = false;
        let mut events = Vec::from([Event::TakeRoot(number)]);
        if !keeps_ports && program.ports.take().is_some() {
            events.push(Event::TakePorts(number));
        }
        if !keeps_more {
            let more = core::mem::take(&mut program.more_ports);
            events.extend(more.iter().map(|_| Event::TakeMorePorts(number)));
        }
        if !keeps_interrupts {
            let interrupts = core::mem::take(&mut program.interrupts);
            events.extend(interrupts.iter().map(|_| Event::TakeInterrupt(number)));
        }
        if !keeps_connections {
            let servers = core::mem::take(&mut program.servers);
            events.extend(servers.iter().map(|_| Event::Disconnect(number)));
        }
        if program.notification.take().is_some() {
            events.push(Event::DropNotification(number));
        }
        self.events.extend(events);
    }

    fn take_endpoint(&mut self, number: u64) {
        let keeps_service = self.does(Mistake::KeepsService);
        let program = self.at(number);
        program.has_endpoint = false;
        program.objects.clear();
        if !keeps_service {
            program.services.clear();
        }
        for other in self.programs.values_mut() {
            other.servers.remove(&number);
        }
        let owned = self.owners.iter().filter(|(_, owner)| **owner == number);
        self.revoked.extend(owned.map(|(number, _)| *number));
        self.events.push(Event::DestroyObjects(number));
        self.refuse_kept(number);
    }

    /// Ends the shares of a program, and frees some of its memory. Returns whether that was
    /// the last part.
    fn free_some(&mut self, number: u64) -> bool {
        self.end_shares(|share| share.owner == number || share.borrower == number);
        if !self.does(Mistake::KeepsDevices) && self.lose_devices(number) {
            return false;
        }
        let stays = self.does(Mistake::DeviceStaysConnected);
        if let Some(driver) = self.drivers.get_mut(&number)
            && driver.is_connected
            && !stays
        {
            driver.is_connected = false;
            driver.ranges.clear();
            self.at(number).lent.clear();
            self.at(number).device_cost = 0;
            return false;
        }
        if self.does(Mistake::LentComesBackAtTheEnd)
            && let Some(driver) = self.drivers.get_mut(&number)
        {
            driver.ranges.clear();
        }
        if !self.does(Mistake::LentStaysMapped) {
            // These Pages belong to nobody then, but they are not free.
            self.at(number).lent.clear();
        }
        self.at(number).old_lent = 0;
        self.at(number).device_cost = 0;
        let part = if self.does(Mistake::StepIsLarge) {
            u64::MAX
        } else {
            256
        };
        let program = self.at(number);
        let rest = program.own() - program.freed;
        program.freed += rest.min(part);
        if rest > part {
            return false;
        }
        program.has_memory = false;
        let grants = core::mem::take(&mut program.grants);
        if self.does(Mistake::GrantStays) {
            self.old_grants.extend(grants);
        }
        if self.does(Mistake::LosesRam) {
            self.lost += 1;
        }
        if self.does(Mistake::FreesTwice) {
            self.computer.pages += 1;
        }
        let time = self.at(number).time;
        if self.does(Mistake::TimeIsLost) {
            self.lost_time.extend(time);
        }
        if self.does(Mistake::KeepsAmount) {
            self.old_amounts
                .extend(time.map(|time| (time.number, time.amount)));
        }
        self.events.push(Event::FreeMemory(number));
        true
    }

    /// Takes back some Pages of devices. Returns whether there were any. The PageTables that
    /// nobody needs then are free too, so there are fewer than 256.
    fn lose_devices(&mut self, number: u64) -> bool {
        let program = self.at(number);
        let Some(mut device) = program.devices.pop() else {
            return false;
        };
        if device.count > 240 {
            device.count -= 240;
            program.devices.push(device);
        }
        true
    }

    /// Tells up to 64 programs of an end. Returns whether there are more.
    fn tell(&mut self, number: u64) -> bool {
        let watchers = self.programs.iter();
        let watchers = watchers.filter(|(_, program)| program.watched.contains(&number));
        let watchers: Vec<u64> = watchers.map(|(number, _)| *number).collect();
        for watcher in watchers.iter().take(64) {
            self.at(*watcher).watched.remove(&number);
            let is_first = self.programs[&number].ending.is_some();
            if is_first || !self.does(Mistake::TellsOnlyOfTheFirst) {
                self.at(*watcher).news.push_back(number);
                if self.does(Mistake::NewsByTheStop) {
                    let order = |gone: &u64| self.stopped.iter().position(|other| other == gone);
                    let mut news = self.programs[watcher].news.clone();
                    news.make_contiguous().sort_by_key(order);
                    self.at(*watcher).news = news;
                }
                if !self.does(Mistake::DoesNotSignal) {
                    self.signal(*watcher);
                }
            }
        }
        watchers.len() > 64
    }

    /// Notes that everything of a program is gone, and what follows for those above it.
    fn finish(&mut self, mut number: u64) {
        loop {
            let program = &self.programs[&number];
            let creator = program.creator;
            let is_clean = matches!(program.state, State::Ending(3)) && !program.has_memory;
            let is_clean = is_clean && !self.cleaning.contains(&number);
            let children = self.children(number);
            let is_empty = |child: &u64| self.programs[child].state == State::Ended;
            if !is_clean {
                return;
            }
            let is_first = program.ending.is_some();
            let is_early = self.does(Mistake::WaitIsEarly) && is_first;
            if !children.iter().all(is_empty) && !is_early {
                return;
            }
            // Nobody can ask for these results any more.
            if !is_early {
                for child in children {
                    self.programs.remove(&child);
                    self.ended.retain(|ended| *ended != child);
                }
            }
            let above = self.programs.get(&creator);
            if above.is_some_and(|above| above.thread.is_some()) && is_first {
                self.at(number).state = State::Ended;
                self.ended.push(number);
                let is_early = self.does(Mistake::SignalsCreatorEarly);
                if !self.does(Mistake::DoesNotSignalCreator) && !is_early {
                    self.signal(creator);
                }
                let above = self.programs[&creator].creator;
                if self.does(Mistake::SignalsAllAbove) && self.programs.contains_key(&above) {
                    self.signal(above);
                }
                if self.does(Mistake::WaitByTheStop) {
                    let order = |ended: &u64| self.stopped.iter().position(|other| other == ended);
                    let mut ended = self.ended.clone();
                    ended.sort_by_key(order);
                    self.ended = ended;
                }
                self.answer_wait(creator);
                return;
            }
            self.programs.remove(&number);
            if !self.programs.contains_key(&creator) {
                return;
            }
            number = creator;
        }
    }

    fn answer_wait(&mut self, creator: u64) {
        if self.does(Mistake::WaitForgets) {
            return;
        }
        if let Some(Waits::End(wanted)) = self.programs[&creator].waits
            && let Some(reply) = self.result(creator, wanted)
        {
            self.at(creator).waits = None;
            self.answer(creator, reply);
        }
    }

    /// Takes out the first result for `creator`, of this program or for 0 of any.
    fn result(&mut self, creator: u64, wanted: u64) -> Option<Reply> {
        let is_right = |number: &u64| {
            self.programs[number].creator == creator && (wanted == 0 || wanted == *number)
        };
        let index = if self.does(Mistake::WaitIsBackwards) {
            self.ended.iter().rposition(is_right)
        } else {
            self.ended.iter().position(is_right)
        };
        let number = self.ended.remove(index?);
        let ending = self.programs.remove(&number).unwrap().ending.unwrap();
        let [how, third, fourth] = ending.words();
        Some(Ok(([number, how, third, fourth], None)))
    }

    fn request(&mut self, who: u64, message: &Message, arrived: Option<Arrived>) -> Option<Reply> {
        // Nobody waits for the older request any more.
        if let Some(program) = self.programs.get_mut(&who) {
            program.waits = None;
        }
        let may_ask = match self.programs.get(&who).map(|program| program.state) {
            Some(State::Running) => true,
            Some(State::Ending(_)) => self.does(Mistake::AnswersTheDead),
            _ => false,
        };
        if !may_ask {
            return Some(Err(Error::Gone));
        }
        if message.label >> 16 == 1 {
            return Some(self.memory(who, message));
        }
        let request = match Request::decode(message) {
            Ok(request) => request,
            Err(error) => return Some(Err(error)),
        };
        self.carry_out(who, request, arrived).transpose()
    }

    /// Returns `None` if the answer comes later.
    fn carry_out(
        &mut self,
        who: u64,
        request: Request,
        arrived: Option<Arrived>,
    ) -> Result<Option<Words>, Error> {
        let nothing = Ok(Some(([0; 4], None)));
        match request {
            Request::Describe => Ok(Some(([2, 10, 0, 0], None))),
            Request::Create {
                limit,
                priority,
                avx512,
            } => {
                let own = self.programs[&who].thread.map_or(0, |own| own.priority);
                if priority.get() > own {
                    return Err(Error::NotAllowed);
                }
                if avx512 && !self.computer.avx512 {
                    return Err(Error::NotFound);
                }
                let mut places = self.computer.places;
                let mut used = length(self.programs.len());
                if self.does(Mistake::OnePlaceTooMany) {
                    places += 1;
                }
                if self.does(Mistake::ResultsTakeNoPlace) {
                    used -= length(self.ended.len());
                }
                if self.does(Mistake::PlaceIsFreeEarly) {
                    let programs = self.programs.values();
                    let ending = programs.filter(|own| matches!(own.state, State::Ending(_)));
                    used -= length(ending.count());
                }
                if used >= places {
                    return Err(Error::LimitReached);
                }
                let limit = limit.get();
                let more = limit + u64::from(self.does(Mistake::GivesTooLittle));
                if !self.may_have(who, more) && !self.does(Mistake::GivesTooMuch) {
                    return Err(Error::LimitReached);
                }
                if self.free() < 80 {
                    return Err(Error::OutOfMemory);
                }
                let thread = Thread {
                    priority: priority.get(),
                    avx512,
                    started: None,
                    share: None,
                    is_untrusted: false,
                };
                Ok(Some(([self.add(who, limit, thread)?, 0, 0, 0], None)))
            }
            Request::Fill {
                program,
                target,
                source,
                access,
            } => {
                self.new_child(who, program)?;
                let range = target.get();
                let (first, count) = (range.address().get() / PAGE_SIZE, range.pages().get());
                let source = source.get() / PAGE_SIZE;
                let own = &self.programs[&who];
                let copies_lent = self.does(Mistake::FillsFromLent);
                let is_there = |page: u64| {
                    let is_lent = copies_lent && own.lent(page).is_some();
                    is_lent || own.own_access(page).is_some()
                };
                if !(source..source + count).all(is_there) {
                    return Err(Error::NotFound);
                }
                self.map(program, first, count, access)?;
                for page in 0..count {
                    let value = self.values.get(&(who, source + page)).copied();
                    let target = (program, first + page);
                    self.values.extend(value.map(|value| (target, value)));
                    self.at(program).touched.insert(first + page);
                }
                nothing
            }
            Request::Allow {
                program,
                permission,
                name,
            } => {
                let program = program.map_or(0, |program| program.get());
                self.new_child(who, program)?;
                let connect = permission != Permission::Offer;
                let offer = permission != Permission::Connect;
                let name = name.as_str();
                let may_offer = self.may_offer(who, name);
                let may_connect = may_offer || self.may_connect(who, name);
                if (offer && !may_offer) || (connect && !may_connect) {
                    return Err(Error::NotAllowed);
                }
                let names = &mut self.at(program).names;
                if names.len() == 16 && !names.contains_key(name) {
                    return Err(Error::LimitReached);
                }
                let entry = names.entry(name.to_string()).or_default();
                *entry = (entry.0 || connect, entry.1 || offer);
                nothing
            }
            Request::GivePorts { program, ports } => {
                self.new_child(who, program)?;
                if who != 1 && !self.does(Mistake::EverybodyGivesPorts) {
                    return Err(Error::NotAllowed);
                }
                let is_replaced = self.does(Mistake::PortsTwice);
                let entry = &mut self.at(program).ports;
                if entry.is_some() && !is_replaced {
                    return Err(Error::AlreadyExists);
                }
                *entry = Some((ports.first(), ports.count()));
                nothing
            }
            Request::GiveMorePorts { program, ports } => {
                self.new_child(who, program)?;
                if who != 1 && !self.does(Mistake::EverybodyGivesMorePorts) {
                    return Err(Error::NotAllowed);
                }
                let needs_none = self.does(Mistake::MorePortsWithoutPorts);
                let is_too_many = self.does(Mistake::FourthMorePorts);
                let is_backwards = self.does(Mistake::MorePortsAreBackwards);
                let is_once = self.does(Mistake::MorePortsOnce);
                let program = self.at(program);
                if program.ports.is_none() && !needs_none {
                    return Err(Error::NotFound);
                }
                let more = &mut program.more_ports;
                if more.len() == 3 && !is_too_many {
                    return Err(Error::LimitReached);
                }
                let ports = (ports.first(), ports.count());
                if more.contains(&ports) && is_once {
                    return Err(Error::AlreadyExists);
                }
                let index = if is_backwards { 0 } else { more.len() };
                more.insert(index, ports);
                nothing
            }
            Request::GiveInterrupt { program, interrupt } => {
                self.new_child(who, program)?;
                if who != 1 && !self.does(Mistake::EverybodyGivesInterrupts) {
                    return Err(Error::NotAllowed);
                }
                let is_twice = self.does(Mistake::InterruptTwice);
                let is_too_many = self.does(Mistake::FifthInterrupt);
                let is_backwards = self.does(Mistake::InterruptsAreBackwards);
                let interrupts = &mut self.at(program).interrupts;
                if interrupts.contains(&interrupt.get()) && !is_twice {
                    return Err(Error::AlreadyExists);
                }
                if interrupts.len() == 4 && !is_too_many {
                    return Err(Error::LimitReached);
                }
                let index = if is_backwards { 0 } else { interrupts.len() };
                interrupts.insert(index, interrupt.get());
                nothing
            }
            Request::Begin {
                program,
                start,
                argument,
            } => {
                self.new_child(who, program)?;
                if self.does(Mistake::MarkIsInheritedLate) && self.programs[&who].is_untrusted {
                    self.mark(program);
                }
                let owner = match self.time_owner(program) {
                    _ if self.does(Mistake::TimeOfInit) && self.at(program).time.is_none() => 1,
                    _ if self.does(Mistake::TimeOfTheCreator) => self.time_owner(who).unwrap(),
                    owner => owner.unwrap(),
                };
                let share = match self.at(owner).time.unwrap().number {
                    _ if self.does(Mistake::TimeOfTheRoot) => 0,
                    number => number,
                };
                let program = self.at(program);
                program.state = State::Running;
                let started = (start.get(), protocol::memory::STACK_END, argument);
                let thread = program.thread.as_mut().unwrap();
                (thread.started, thread.share) = (Some(started), Some(share));
                nothing
            }
            Request::Exit { code } => {
                self.end(who, Ending::Exited { code });
                Err(Error::Gone)
            }
            Request::Stop { program } => match self.new_child(who, program) {
                Err(Error::NotFound) => Err(Error::NotFound),
                _ => {
                    self.end(program, Ending::Stopped);
                    nothing
                }
            },
            Request::Wait { program } => {
                let wanted = program.map_or(0, core::num::NonZero::get);
                if wanted == 0 {
                    let children = self.children(who);
                    let is_new = |child: &u64| self.programs[child].state == State::New;
                    if children.iter().all(is_new) {
                        return Err(Error::NotFound);
                    }
                } else if self.new_child(who, wanted) != Err(Error::NotAllowed) {
                    self.new_child(who, wanted)?;
                    return Err(Error::NotAllowed);
                }
                let result = self.result(who, wanted);
                if result.is_none() {
                    self.at(who).waits = Some(Waits::End(wanted));
                }
                result.transpose()
            }
            Request::Make { kind } => {
                let objects = &mut self.at(who).objects;
                let (of, index) = (who, objects.len());
                if index == 32 {
                    return Err(Error::LimitReached);
                }
                objects.push(kind);
                let kind = kind.number();
                Ok(Some(([0; 4], Some(Given::Object { of, index, kind }))))
            }
            Request::Offer { name } => {
                let name = name.as_str();
                if !self.may_offer(who, name) {
                    return Err(Error::NotAllowed);
                }
                if self.server(name).is_some() {
                    return Err(Error::AlreadyExists);
                }
                if self.programs[&who].services.len() == 4 {
                    return Err(Error::LimitReached);
                }
                self.at(who).services.insert(name.to_string());
                self.answer_clients(name);
                Ok(Some(([0; 4], Some(Given::Endpoint { of: who }))))
            }
            Request::Connect { name } => self.connect(who, name.as_str()).map(Some),
            Request::ConnectLater { name } => match self.connect(who, name.as_str()) {
                Err(Error::NotFound) => {
                    let service = name.as_str().to_string();
                    self.at(who).waits = Some(Waits::Service(service));
                    Ok(None)
                }
                answer => answer.map(Some),
            },
            Request::Listen { .. } => match arrived {
                Some(Arrived::Notification(number)) if !self.revoked.contains(&number) => {
                    self.at(who).notification = Some(number);
                    self.signal(who);
                    nothing
                }
                _ => Err(Error::InvalidArgument(Argument::Capability)),
            },
            Request::Watch { program } => {
                if !self.may_watch(who, program) {
                    return Err(Error::NotFound);
                }
                let own = self.at(who);
                if !own.watched.contains(&program) && own.watched.len() + own.news.len() == 256 {
                    return Err(Error::LimitReached);
                }
                own.watched.insert(program);
                nothing
            }
            Request::Unwatch { program } => {
                let leaves_news = self.does(Mistake::UnwatchLeavesNews);
                let leaves_watch = self.does(Mistake::UnwatchLeavesWatch);
                let own = self.at(who);
                if !leaves_watch {
                    own.watched.remove(&program);
                }
                if !leaves_news {
                    own.news.retain(|news| *news != program);
                }
                nothing
            }
            Request::NextGone => {
                let is_backwards = self.does(Mistake::NewsAreBackwards);
                let news = &mut self.at(who).news;
                let next = if is_backwards {
                    news.pop_back()
                } else {
                    news.pop_front()
                };
                Ok(Some(([next.unwrap_or(0), 0, 0, 0], None)))
            }
            Request::Screen => {
                if who != 1 && !self.does(Mistake::ScreenForEverybody) {
                    return Err(Error::NotAllowed);
                }
                let screen = self.computer.screen;
                Ok(Some((screen.map_or([0; 4], |screen| screen.words()), None)))
            }
            Request::GiveMemory { program, range } => {
                self.new_child(who, program)?;
                let first = range.address().get() / PAGE_SIZE;
                self.give_memory(who, program, (first, range.pages()))?;
                nothing
            }
            Request::SetName { program, name } => {
                self.new_child(who, program)?;
                let is_kept = self.does(Mistake::FirstNameCounts);
                let entry = &mut self.at(program).name;
                if entry.is_none() || !is_kept {
                    *entry = Some(name);
                }
                nothing
            }
            Request::AllowInspect { program } => {
                self.new_child(who, program)?;
                if !self.may_inspect(who) && !self.does(Mistake::InspectFromEverybody) {
                    return Err(Error::NotAllowed);
                }
                self.at(program).inspects = !self.does(Mistake::InspectIsLost);
                nothing
            }
            Request::MarkUntrusted { program } => {
                self.mark_untrusted(who, program)?;
                nothing
            }
            Request::IsUntrusted { program } => {
                if !self.may_inspect(who) && !self.does(Mistake::MarksForEverybody) {
                    return Err(Error::NotAllowed);
                }
                let program = self.programs.get(&program).ok_or(Error::NotFound)?;
                let is_over = program.thread.is_none() && self.does(Mistake::MarkEndsWithTheThread);
                let is_untrusted = program.is_untrusted && !is_over;
                Ok(Some(([is_untrusted.into(), 0, 0, 0], None)))
            }
            Request::NextProgram { after } => {
                if !self.may_inspect(who) {
                    return Err(Error::NotAllowed);
                }
                Ok(Some((self.next_program(after), None)))
            }
            Request::NameOf { program } => {
                if !self.may_inspect(who) {
                    return Err(Error::NotAllowed);
                }
                let program = self.programs.get(&program).ok_or(Error::NotFound)?;
                let [first, second, third] = program.name.map_or([0; 3], |name| name.words());
                Ok(Some(([first, second, third, 0], None)))
            }
            Request::Memory => {
                if !self.may_inspect(who) {
                    return Err(Error::NotAllowed);
                }
                let counts = |program: &&Program| {
                    program.state == State::Running || !self.does(Mistake::CountsOnlyRunning)
                };
                let count = length(self.programs.values().filter(counts).count());
                let (given, places) = (self.computer.given, self.computer.places);
                Ok(Some(([given, self.free(), count, places], None)))
            }
            Request::AllowCopies { .. }
            | Request::CreateHere { .. }
            | Request::Copy { .. }
            | Request::Become { .. }
            | Request::WaitNow { .. }
            | Request::Handle { .. }
            | Request::SendSignal { .. }
            | Request::NextSignal { .. }
            | Request::SetGroup { .. }
            | Request::GroupOf { .. } => panic!("no test here sends {request:?}"),
            Request::ClockRate => {
                let clock = self.computer.clock;
                let words = [clock.per_second, clock.is_steady.into(), 0, 0];
                Ok(Some((words, None)))
            }
            Request::Creator { program: client } => {
                let program = self.programs.get(&client).ok_or(Error::NotFound)?;
                let is_client =
                    program.servers.contains(&who) || self.does(Mistake::CreatorForStrangers);
                if program.state != State::Running || !is_client {
                    return Err(Error::NotFound);
                }
                let mut creator = program.creator;
                while self.does(Mistake::CreatorIsFirst) && creator > 1 {
                    creator = self.programs[&creator].creator;
                }
                Ok(Some(([creator, 0, 0, 0], None)))
            }
            Request::MayConnect {
                program: client,
                name,
            } => {
                let name = name.as_str();
                let may_ask = self.may_offer(who, name) || self.does(Mistake::NamesOfOthers);
                let program = self.programs.get(&client);
                let is_client = program.is_some_and(|program| {
                    program.state == State::Running
                        && (program.servers.contains(&who) || self.does(Mistake::NamesOfStrangers))
                });
                if !is_client && (may_ask || self.does(Mistake::NameCountsLast)) {
                    return Err(Error::NotFound);
                }
                if !may_ask {
                    return Err(Error::NotAllowed);
                }
                let asked = if self.does(Mistake::NamesOfTheCaller) {
                    who
                } else {
                    client
                };
                let offers = self.does(Mistake::OfferIsConnect) && self.may_offer(client, name);
                let is_hidden = self.does(Mistake::NameNeedsServer) && self.server(name).is_none();
                let is_allowed = (self.may_connect(asked, name) || offers) && !is_hidden;
                Ok(Some(([is_allowed.into(), 0, 0, 0], None)))
            }
            Request::PciArea => {
                if who != 1 && !self.does(Mistake::PciForEverybody) {
                    return Err(Error::NotAllowed);
                }
                let area = self.computer.pci;
                let area = area.filter(|_| !self.does(Mistake::PciIsMissing));
                Ok(Some((area.map_or([0; 4], |area| area.words()), None)))
            }
            Request::PowerOff => {
                if who != 1 && !self.does(Mistake::PowerOffForEverybody) {
                    return Err(Error::NotAllowed);
                }
                let own = self.computer.power_off;
                let own = own.filter(|_| !self.does(Mistake::PowerOffIsMissing));
                Ok(Some((own.map_or([0; 4], |own| own.words()), None)))
            }
            Request::BootDisk => {
                if who != 1 && !self.does(Mistake::BootDiskForEverybody) {
                    return Err(Error::NotAllowed);
                }
                let mut own = self.computer.boot_disk;
                if self.does(Mistake::BootDiskIsTurned) {
                    own.reverse();
                }
                Ok(Some(([own[0], own[1], 0, 0], None)))
            }
            Request::KernelText { place } => {
                if who != 1 && !self.does(Mistake::TextForEverybody) {
                    return Err(Error::NotAllowed);
                }
                let text = self.computer.kernel_text;
                let mut place = usize::try_from(place).unwrap();
                if self.does(Mistake::TextStartsAgain) && place >= text.len() {
                    place -= text.len();
                }
                let rest = text.get(place..).unwrap_or_default();
                let most = if self.does(Mistake::TextIsShort) {
                    23
                } else {
                    24
                };
                let mut length = rest.len().min(most);
                if self.does(Mistake::TextHasNoEnd) && length < 24 {
                    length = 0;
                }
                let mut bytes = [0; 24];
                bytes[..length].copy_from_slice(&rest[..length]);
                let word = |index: usize| {
                    let word = bytes[8 * index..].first_chunk().unwrap();
                    u64::from_le_bytes(*word)
                };
                let words = [length as u64, word(0), word(1), word(2)];
                Ok(Some((words, None)))
            }
            Request::GiveDevice { program, place } => {
                self.new_child(who, program)?;
                if who != 1 && !self.does(Mistake::EverybodyGivesDevices) {
                    return Err(Error::NotAllowed);
                }
                let refused = self.computer.iommu.unwrap_or_default();
                let is_refused = refused.contains(&place.0) && !self.does(Mistake::RefusedIsGiven);
                if is_refused && self.does(Mistake::RefusedComesFirst) {
                    return Err(Error::NotAllowed);
                }
                let has_one = self.drivers.contains_key(&program);
                if has_one && self.does(Mistake::SecondDevice) {
                    self.drivers.get_mut(&program).unwrap().device = place.0;
                    return nothing;
                }
                let is_in_use = self.drivers.iter().any(|(number, driver)| {
                    let own = self.programs.get(number);
                    let is_there = own.is_some_and(|own| own.state != State::Ended);
                    driver.device == place.0
                        && (is_there || self.does(Mistake::DeviceStaysInUse))
                        && !self.does(Mistake::OneDeviceForTwo)
                });
                if has_one || is_in_use {
                    return Err(Error::AlreadyExists);
                }
                let forgets = self.does(Mistake::DriversAreForgotten);
                let numbers = self.drivers.keys();
                let counts = |number: &&u64| !forgets || self.programs.contains_key(number);
                let most = 32 + usize::from(self.does(Mistake::OneDriverTooMany));
                if numbers.filter(counts).count() >= most {
                    return Err(Error::LimitReached);
                }
                if !self.does(Mistake::DeviceIsFree) {
                    let own = &self.programs[&program];
                    if own.own() + DEVICE_COST > own.limit {
                        return Err(Error::LimitReached);
                    }
                    if is_refused {
                        return Err(Error::NotAllowed);
                    }
                    if self.has_iommu() && self.free() < DEVICE_COST {
                        return Err(Error::OutOfMemory);
                    }
                    self.at(program).device_cost = DEVICE_COST;
                }
                let device = place.0;
                let driver = Driver {
                    device,
                    is_connected: self.has_iommu(),
                    ..Driver::default()
                };
                self.drivers.insert(program, driver);
                let is_limited = (self.has_iommu() || self.does(Mistake::LimitedIsClaimed))
                    && !self.does(Mistake::LimitedIsSecret);
                Ok(Some(([u64::from(is_limited), 0, 0, 0], None)))
            }
            Request::InterruptMessage { interrupt } => {
                let interrupt = interrupt.get().get();
                let mut device = self.drivers.get(&who).map(|driver| driver.device);
                if self.does(Mistake::MessageForEverybody) {
                    device = device.or(Some(0));
                }
                let has_it = self.programs[&who].interrupts.contains(&interrupt);
                let device = device.ok_or(Error::NotAllowed)?;
                if !has_it && !self.does(Mistake::MessageOfOthers) {
                    return Err(Error::NotAllowed);
                }
                let (address, value) = message_for(interrupt, device);
                Ok(Some(([address, value, 0, 0], None)))
            }
            Request::DeviceIsOff { program } => {
                if who != 1 && !self.does(Mistake::OffForEverybody) {
                    return Err(Error::NotAllowed);
                }
                if self.does(Mistake::OffTwice) && self.off.contains(&program) {
                    return nothing;
                }
                let driver = self.drivers.get(&program).ok_or(Error::NotFound)?;
                let is_there = self.programs.get(&program).is_some_and(|own| {
                    let is_gone = self.does(Mistake::OffForgetsTheFamily) && !own.has_memory;
                    own.state != State::Ended && !is_gone
                });
                if is_there && !self.does(Mistake::OffIsEarly) {
                    return Err(Error::NotAllowed);
                }
                let pages = driver.pages;
                if self.does(Mistake::LentIsLost) {
                    self.lost += pages;
                }
                self.drivers.remove(&program);
                self.off.insert(program);
                Ok(Some(([pages, 0, 0, 0], None)))
            }
            Request::GiveShare { program, amount } => {
                self.new_child(who, program)?;
                if who != 1 && !self.does(Mistake::EverybodyGivesTime) {
                    return Err(Error::NotAllowed);
                }
                self.give_time(program, amount.get())?;
                nothing
            }
            Request::TimeOf { program } => {
                if !self.may_inspect(who) && !self.does(Mistake::TimeForEverybody) {
                    return Err(Error::NotAllowed);
                }
                Ok(Some((self.time_of(program)?, None)))
            }
        }
    }

    /// The programs whose share of the time counts towards the 920.
    fn with_time(&self) -> impl Iterator<Item = Time> {
        let is_early = self.does(Mistake::TimeComesBackEarly);
        let programs = self.programs.iter().filter(|(number, _)| **number != 1);
        let living = programs.filter(move |(_, own)| match is_early {
            true => own.thread.is_some(),
            false => own.has_memory,
        });
        let lost = self.lost_time.iter().copied();
        living.filter_map(|(_, own)| own.time).chain(lost)
    }

    /// Gives a new program a share of the processor's time.
    fn give_time(&mut self, program: u64, amount: u64) -> Result<(), Error> {
        if self.at(program).time.is_some() && !self.does(Mistake::TimeTwice) {
            return Err(Error::AlreadyExists);
        }
        let given: Vec<Time> = self.with_time().collect();
        let sum = amount + given.iter().map(|time| time.amount).sum::<u64>();
        if (sum > 920 && !self.does(Mistake::TooMuchTime)) || given.len() == 62 {
            return Err(Error::LimitReached);
        }
        // The one that was free for the longest time.
        let is_new = |number: &u64| given.iter().all(|time| time.number != *number);
        let number = match given.first() {
            Some(first) if self.does(Mistake::OneShareForTwo) => first.number,
            _ => (2..64).find(is_new).unwrap(),
        };
        self.used_time.insert(number, 0);
        self.at(program).time = Some(Time { amount, number });
        Ok(())
    }

    /// Whose share of the time a program uses, unless one of the two is cleaned up.
    fn time_owner(&self, program: u64) -> Option<u64> {
        let mut owner = program;
        while self.programs[&owner].time.is_none() {
            owner = self.programs[&owner].creator;
        }
        let is_there = |number: u64| self.programs[&number].has_memory;
        let is_there = is_there(program) && is_there(owner);
        (is_there || self.does(Mistake::TimeOfTheDead)).then_some(owner)
    }

    /// The words of the answer to `time_of`.
    fn time_of(&self, program: u64) -> Result<[u64; 4], Error> {
        let own = self.programs.get(&program).ok_or(Error::NotFound)?;
        let Some(owner) = self.time_owner(program) else {
            return Ok([0; 4]);
        };
        let Time { amount, number } = self.programs[&owner].time.unwrap();
        let used = if self.does(Mistake::TimeOfOneProgram) {
            own.has_run
        } else {
            self.used_time.get(&number).copied().unwrap_or(0)
        };
        let owner = if self.does(Mistake::TimeNamesNobody) {
            program
        } else {
            owner
        };
        Ok([owner, amount, used, 0])
    }

    /// Makes a range of RAM for a device.
    fn device_pages(&mut self, who: u64, place: Place) -> Reply {
        if self.does(Mistake::LentForEverybody) {
            self.drivers.entry(who).or_default();
        }
        let driver = self.drivers.get(&who).ok_or(Error::NotAllowed)?;
        let program = &self.programs[&who];
        let (first, count) = match place {
            Place::Any(pages) => (program.choose(pages.get()), pages.get()),
            Place::At(range) => (range.address().get() / PAGE_SIZE, range.pages().get()),
        };
        if !program.is_free(first, count) {
            return Err(Error::AlreadyExists);
        }
        let is_limited = self.has_iommu() && !self.does(Mistake::LimitedRangesCount);
        let ranges = if is_limited || self.does(Mistake::LentRangesComeBack) {
            length(program.lent.len())
        } else {
            driver.count
        };
        if ranges == MAX_DEVICE_PAGES_RANGES {
            return Err(Error::LimitReached);
        }
        // The lowest Pages that no device can use. All others have no addresses here.
        let ranges = self.drivers.values().flat_map(|driver| &driver.ranges);
        let ranges: Vec<_> = ranges.copied().collect();
        let is_free = |first: &u64| !ranges.iter().any(|range| overlap(*range, (*first, count)));
        let physical = (0x100..).find(is_free).unwrap();
        // A limited device has addresses of its own, and they need not be the same as in the real
        // root program.
        let is_unused = |there: &u64| {
            let mut lent = program.lent.iter();
            lent.all(|old| !overlap((old.there, old.count), (*there, count)))
        };
        let there = if !self.has_iommu() {
            physical
        } else if self.does(Mistake::RangesOnTop) {
            0x500
        } else {
            (0x500..).find(is_unused).unwrap()
        };
        self.change(who, |program| {
            program.lent.push(Lent {
                first,
                count,
                physical,
                there,
            });
        })?;
        self.at(who).touched.extend(first..first + count);
        let is_pending = !self.has_iommu() || self.does(Mistake::LimitedCountsForOff);
        let driver = self.drivers.get_mut(&who).unwrap();
        driver.ranges.push((physical, count));
        driver.count += 1;
        driver.pages += if is_pending { count } else { 0 };
        let answer = if self.does(Mistake::PhysicalForLimited) {
            physical
        } else {
            there
        };
        Ok(([first * PAGE_SIZE, answer * PAGE_SIZE, 0, 0], None))
    }

    /// Ends all ranges of RAM for a device with one of these Pages.
    fn unmap_lent(&mut self, who: u64, first: u64, end: u64) {
        let is_outside = |lent: &Lent| lent.first >= end || lent.first + lent.count <= first;
        for old in core::mem::take(&mut self.at(who).lent) {
            if is_outside(&old) {
                self.at(who).lent.push(old);
                continue;
            }
            if self.does(Mistake::DeviceKeepsRange) {
                self.drivers.get_mut(&who).unwrap().kept.push(old);
            }
            let is_free = self.has_iommu() && !self.does(Mistake::LimitedIsKept);
            if is_free || self.does(Mistake::LentComesBack) {
                let driver = self.drivers.get_mut(&who).unwrap();
                driver.ranges.retain(|range| range.0 != old.physical);
            }
            if self.does(Mistake::LentCountsForEver) {
                self.at(who).old_lent += old.count;
            }
            if self.does(Mistake::UnmapSplitsLent) {
                let pages = (0..old.count).map(|page| Lent {
                    first: old.first + page,
                    count: 1,
                    physical: old.physical + page,
                    there: old.there + page,
                });
                self.at(who).lent.extend(pages.filter(is_outside));
            }
            // What it held is lost.
            let pages = old.first..old.first + old.count;
            self.values
                .retain(|home, _| home.0 != who || !pages.contains(&home.1));
        }
    }

    fn mark(&mut self, program: u64) {
        let reaches_kernel = !self.does(Mistake::MarkMissesTheKernel);
        let program = self.at(program);
        program.is_untrusted = true;
        if let Some(thread) = &mut program.thread {
            thread.is_untrusted |= reaches_kernel;
        }
    }

    fn mark_untrusted(&mut self, who: u64, program: u64) -> Result<(), Error> {
        let is_missing = !self.computer.protects && !self.does(Mistake::MarkWithoutProtection);
        if is_missing && self.does(Mistake::ProtectionCountsFirst) {
            return Err(Error::NotFound);
        }
        let target = self.programs.get(&program);
        let is_accepted = target.is_some_and(|own| match own.state {
            State::New => self.does(Mistake::MarksForeign),
            State::Running => own.creator == who && self.does(Mistake::MarksRunning),
            _ => false,
        });
        if !is_accepted {
            self.new_child(who, program)?;
        }
        if is_missing {
            return Err(Error::NotFound);
        }
        if self.at(program).is_untrusted && self.does(Mistake::MarkTwiceFails) {
            return Err(Error::AlreadyExists);
        }
        if !self.does(Mistake::MarkIsLost) {
            self.mark(program);
        }
        Ok(())
    }

    fn may_inspect(&self, who: u64) -> bool {
        who == 1 || self.programs[&who].inspects || self.does(Mistake::EverybodyInspects)
    }

    /// The words of the answer to `next_program`.
    fn next_program(&self, after: u64) -> [u64; 4] {
        let is_left_out = |program: &Program| match program.state {
            State::New => self.does(Mistake::ListSkipsNew),
            State::Ended => self.does(Mistake::ListSkipsEnded),
            _ => false,
        };
        let mut programs = self.programs.iter();
        let next = programs.find(|(number, own)| **number > after && !is_left_out(own));
        let Some((number, program)) = next else {
            return [0; 4];
        };
        let given = if self.does(Mistake::ListForgetsGiven) {
            0
        } else {
            self.given(*number)
        };
        let used = if program.has_memory {
            program.own() - program.freed + given
        } else {
            0
        };
        let is_ending = self.does(Mistake::ListShowsEndings) && self.has_ended_above(*number);
        let (state, pages) = match program.state {
            State::New | State::Running if is_ending => (3, used),
            State::New => (1, used),
            State::Running => (2, used),
            State::Ending(_) => (3, used),
            State::Ended if self.does(Mistake::ListForgetsResults) => (4, 0),
            State::Ended => (4, 80),
        };
        let creator = if self.does(Mistake::ListKnowsOnlyInit) {
            u64::from(*number != 1)
        } else {
            program.creator
        };
        let mark = program.is_untrusted && self.does(Mistake::MarkShowsInTheState);
        [*number, state | u64::from(mark) << 8, pages, creator]
    }

    /// Whether all of these Pages are device memory that the kernel has handed out.
    fn is_device(&self, (first, count): (u64, u64)) -> bool {
        let mut page = first;
        for (start, size) in self.computer.devices {
            let start = start / PAGE_SIZE;
            let end = start + (1 << (size - 12));
            if (start..end).contains(&page) {
                page = end;
            }
        }
        page >= first + count
    }

    fn give_memory(&mut self, who: u64, program: u64, pages: (u64, u64)) -> Result<(), Error> {
        if who != 1 && !self.does(Mistake::EverybodyGivesMemory) {
            return Err(Error::NotAllowed);
        }
        if !self.is_device(pages) && !self.does(Mistake::GivesOrdinaryMemory) {
            return Err(Error::NotFound);
        }
        let grants = self.programs.values().flat_map(|own| &own.grants);
        let mut grants = grants.chain(&self.old_grants);
        if grants.any(|grant| overlap(*grant, pages)) && !self.does(Mistake::MemoryForTwo) {
            return Err(Error::AlreadyExists);
        }
        if self.programs[&program].grants.len() >= 8 && !self.does(Mistake::NinthRange) {
            return Err(Error::LimitReached);
        }
        self.at(program).grants.push(pages);
        Ok(())
    }

    /// Whether a program may map these Pages of a device.
    fn may_use(&self, who: u64, (first, count): (u64, u64)) -> bool {
        let grants = &self.programs[&who].grants;
        let is_in = |grant: &(u64, u64), page: u64| (grant.0..grant.0 + grant.1).contains(&page);
        if self.does(Mistake::DevicesForEverybody) {
            self.is_device((first, count))
        } else if self.does(Mistake::DevicesFromTwoRanges) {
            (first..first + count).all(|page| grants.iter().any(|grant| is_in(grant, page)))
        } else {
            let last = first + count - 1;
            let mut grants = grants.iter();
            grants.any(|grant| is_in(grant, first) && is_in(grant, last))
        }
    }

    fn map_device(&mut self, who: u64, first: Option<u64>, mut new: Device) -> Reply {
        let pages = (new.physical, new.count);
        if !self.may_use(who, pages) {
            return Err(Error::NotAllowed);
        }
        let program = &self.programs[&who];
        new.first = first.unwrap_or_else(|| program.choose(new.count));
        let mut devices = program.devices.iter();
        let is_mapped = devices.any(|old| overlap((old.physical, old.count), pages));
        let is_mapped = is_mapped && !self.does(Mistake::DevicesTwice);
        if is_mapped || !program.is_free(new.first, new.count) {
            return Err(Error::AlreadyExists);
        }
        if program.devices.len() == 64 {
            return Err(Error::LimitReached);
        }
        if self.does(Mistake::OnlyRegisters) {
            new.kind = DeviceAccess::Registers;
        }
        let before = self.programs[&who].clone();
        let more = self.change(who, |program| program.devices.push(new));
        let most = MAX_PIECES + u64::from(self.does(Mistake::OnePieceTooMany));
        if more != Err(Error::LimitReached) && self.pieces(Some(new)) > most {
            self.programs.insert(who, before);
            return Err(Error::LimitReached);
        }
        more?;
        Ok(([new.first * PAGE_SIZE, 0, 0, 0], None))
    }

    /// How many pieces of device memory all programs use, with this range too.
    fn pieces(&self, more: Option<Device>) -> u64 {
        let devices = self.programs.values().flat_map(|own| own.devices.clone());
        let pages = |own: Device| own.physical..own.physical + own.count;
        let pieces = devices.chain(more).flat_map(pages);
        let pieces: BTreeSet<u64> = pieces.map(|page| page / PIECE_PAGES).collect();
        length(pieces.len())
    }

    /// Answers those that wait for a service.
    ///
    /// These are 64 at a time. The others get their answers one step later, if the service is
    /// still there.
    fn answer_clients(&mut self, name: &str) {
        let clients: Vec<u64> = self.programs.keys().copied().collect();
        let mut count = 0;
        for client in clients {
            if count == 64 {
                self.late.push_back(name.to_string());
                return;
            }
            let waits = Some(Waits::Service(name.to_string()));
            if self.programs[&client].waits == waits {
                count += 1;
                self.at(client).waits = None;
                let reply = self.connect(client, name);
                self.answer(client, reply);
            }
        }
    }

    fn add(&mut self, creator: u64, limit: u64, thread: Thread) -> Result<u64, Error> {
        let number = protocol::ProgramNumber::new(self.next).ok_or(Error::LimitReached)?;
        // That one belongs to the root program.
        if number.get() == protocol::ProgramNumber::MAX {
            return Err(Error::LimitReached);
        }
        self.next += 1;
        let mut program = Program::new(creator, limit, thread);
        program.counts_devices = self.does(Mistake::DevicesCount);
        program.lent_is_free = self.does(Mistake::LentIsFree);
        if creator == 0 && !self.does(Mistake::InitHasNoName) {
            program.name = Name::new("init");
        }
        let above = self.programs.get(&creator);
        let is_untrusted = above.is_some_and(|above| above.is_untrusted);
        self.programs.insert(number.get(), program);
        let is_late =
            self.does(Mistake::MarkIsNotInherited) || self.does(Mistake::MarkIsInheritedLate);
        if is_untrusted && !is_late {
            self.mark(number.get());
        }
        Ok(number.get())
    }

    /// Ends some shares. Their ranges stay, without Pages.
    fn end_shares(&mut self, ends: impl Fn(&Share) -> bool) {
        let ended: BTreeSet<u64> = self
            .shares
            .iter()
            .filter(|(_, share)| ends(share))
            .map(|(number, _)| *number)
            .collect();
        self.shares.retain(|number, _| !ended.contains(number));
        for program in self.programs.values_mut() {
            for loan in &mut program.loans {
                if loan.share.is_some_and(|number| ended.contains(&number)) {
                    loan.share = None;
                    let pages = loan.first..loan.first + loan.count;
                    program.touched.retain(|page| !pages.contains(page));
                }
            }
        }
    }

    /// Makes a range of a program's own.
    fn map(&mut self, who: u64, first: u64, count: u64, access: Access) -> Result<(), Error> {
        if !self.programs[&who].is_free(first, count) {
            return Err(Error::AlreadyExists);
        }
        let pages = (first..first + count).map(|page| (page, access));
        self.change(who, |program| program.pages.extend(pages))
    }

    /// Changes the memory of a program, if its limit and the RAM allow that.
    fn change(&mut self, who: u64, change: impl FnOnce(&mut Program)) -> Result<(), Error> {
        let before = self.programs[&who].clone();
        let (own, free) = (before.own(), self.free());
        change(self.at(who));
        let more = self.programs[&who].own() - own;
        let result = if !self.may_have(who, 0) {
            Err(Error::LimitReached)
        } else if more > free {
            Err(Error::OutOfMemory)
        } else {
            Ok(())
        };
        if result.is_err() {
            self.programs.insert(who, before);
        }
        result
    }

    fn memory(&mut self, who: u64, message: &Message) -> Reply {
        match MemoryRequest::decode(message)? {
            MemoryRequest::Describe => Ok(([1, 3, 0, 0], None)),
            MemoryRequest::Usage => {
                let given = self.given(who);
                let used = self.programs[&who].own() + given;
                let mut third = given;
                if self.does(Mistake::UsageForgetsResults) {
                    let ended = self.ended.iter();
                    let own = ended.filter(|number| self.programs[number].creator == who);
                    third -= 80 * length(own.count());
                }
                Ok(([used, self.programs[&who].limit, third, 0], None))
            }
            MemoryRequest::Map { place, access } => {
                let (first, count) = match place {
                    Place::Any(pages) => (self.programs[&who].choose(pages.get()), pages.get()),
                    Place::At(range) => (range.address().get() / PAGE_SIZE, range.pages().get()),
                };
                self.map(who, first, count, access)?;
                Ok(([first * PAGE_SIZE, 0, 0, 0], None))
            }
            MemoryRequest::Unmap { range } => {
                let first = range.address().get() / PAGE_SIZE;
                let end = first + range.pages().get();
                self.end_shares(|share| {
                    share.owner == who && share.first < end && first < share.first + share.count
                });
                let program = self.at(who);
                program.pages.retain(|page, _| !(first..end).contains(page));
                program
                    .loans
                    .retain(|loan| loan.first >= end || loan.first + loan.count <= first);
                self.unmap_devices(who, first, end);
                self.unmap_lent(who, first, end);
                let is_gone = |home: &(u64, u64)| home.0 == who && (first..end).contains(&home.1);
                self.values.retain(|home, _| !is_gone(home));
                let program = self.at(who);
                let mut touched = core::mem::take(&mut program.touched);
                touched.retain(|page| !program.is_free(*page, 1));
                program.touched = touched;
                NOTHING
            }
            MemoryRequest::Share {
                range,
                access,
                program: borrower,
            } => {
                let (first, count) = (range.address().get() / PAGE_SIZE, range.pages().get());
                let own = &self.programs[&who];
                let access = Access::from(access);
                let is_mistaken = self.does(Mistake::SharesDevices);
                let pages = (first..first + count).map(|page| {
                    let is_device = is_mistaken && own.device(page).is_some();
                    let is_lent = self.does(Mistake::SharesLent) && own.lent(page).is_some();
                    let device = (is_device || is_lent).then_some(&Access::ReadWrite);
                    own.pages.get(&page).or(device)
                });
                let pages: Option<Vec<&Access>> = pages.collect();
                let mut pages = pages.ok_or(Error::NotFound)?.into_iter();
                if access == Access::ReadWrite && !pages.all(|page| *page == access) {
                    return Err(Error::NotAllowed);
                }
                if !self.knows(who, borrower) {
                    return Err(Error::NotFound);
                }
                if self.shares.values().filter(|s| s.owner == who).count() == 128 {
                    return Err(Error::LimitReached);
                }
                let number = self.next_share;
                self.next_share += 1;
                let share = Share {
                    owner: who,
                    borrower,
                    first,
                    count,
                    access,
                };
                self.shares.insert(number, share);
                Ok(([number, 0, 0, 0], None))
            }
            MemoryRequest::MapShared { share, address } => self.map_shared(who, share, address),
            MemoryRequest::DevicePages { place } => self.device_pages(who, place),
            MemoryRequest::MapDevice {
                device,
                access,
                place,
            } => {
                let (first, count) = match place {
                    Place::Any(pages) => (None, pages.get()),
                    Place::At(range) => {
                        let first = range.address().get() / PAGE_SIZE;
                        (Some(first), range.pages().get())
                    }
                };
                let new = Device {
                    first: 0,
                    count,
                    physical: device.get() / PAGE_SIZE,
                    kind: access,
                };
                self.map_device(who, first, new)
            }
        }
    }

    /// Ends all device ranges with one of these Pages.
    fn unmap_devices(&mut self, who: u64, first: u64, end: u64) {
        let splits = self.does(Mistake::UnmapSplitsDevices);
        let devices = &mut self.at(who).devices;
        for old in core::mem::take(devices) {
            let old_end = old.first + old.count;
            if old_end <= first || end <= old.first {
                devices.push(old);
            } else if splits {
                for (start, stop) in [(old.first, first), (end, old_end)] {
                    if start < stop {
                        devices.push(Device {
                            first: start,
                            count: stop - start,
                            physical: old.physical + start - old.first,
                            kind: old.kind,
                        });
                    }
                }
            }
        }
    }

    fn map_shared(
        &mut self,
        who: u64,
        number: u64,
        address: Option<protocol::memory::Address>,
    ) -> Reply {
        let share = self.shares.get(&number);
        let share = share.filter(|share| share.borrower == who).cloned();
        let share = share.ok_or(Error::NotFound)?;
        let program = &self.programs[&who];
        let first = match address {
            Some(address) => address.get() / PAGE_SIZE,
            None => program.choose(share.count),
        };
        if first + share.count > MAP_END / PAGE_SIZE {
            return Err(Error::InvalidArgument(Argument::Word2));
        }
        let mut loans = program.loans.iter();
        if loans.any(|loan| loan.share == Some(number)) || !program.is_free(first, share.count) {
            return Err(Error::AlreadyExists);
        }
        if program.loans.len() == 32 {
            return Err(Error::LimitReached);
        }
        let loan = Loan {
            first,
            count: share.count,
            access: share.access,
            share: Some(number),
            replaced: BTreeSet::new(),
        };
        self.change(who, |program| program.loans.push(loan))?;
        let words = [first * PAGE_SIZE, share.count, share.access.bits(), 0];
        Ok((words, None))
    }

    /// Whose Page a program finds at a number, and the number there.
    fn home(&self, who: u64, page: u64) -> (u64, u64) {
        let loan = self.programs.get(&who).and_then(|own| own.loan(page));
        match loan {
            Some(loan) if !loan.replaced.contains(&page) => {
                let share = loan.share.and_then(|share| self.shares.get(&share));
                share.map_or((who, page), |share| {
                    (share.owner, share.first + page - loan.first)
                })
            }
            _ => (who, page),
        }
    }

    /// Whether a program goes on after it has tried to use an address.
    fn supply(&mut self, who: u64, page: u64, wanted: Access) -> bool {
        let program = &self.programs[&who];
        let allows = |access: Access| wanted.bits() & !access.bits() == 0;
        let is_allowed = if let Some(access) = program.own_access(page) {
            allows(access)
        } else if let Some(loan) = program.loan(page) {
            let first = loan.first;
            let is_there = loan.share.is_some() || loan.replaced.contains(&page);
            if !allows(loan.access) {
                false
            } else if is_there {
                true
            } else {
                let replace = |program: &mut Program| {
                    let mut loans = program.loans.iter_mut();
                    let loan = loans.find(|loan| loan.first == first).unwrap();
                    loan.replaced.insert(page);
                };
                wanted == Access::ReadWrite && self.change(who, replace).is_ok()
            }
        } else {
            false
        };
        if is_allowed {
            self.at(who).touched.insert(page);
        }
        is_allowed
    }
}

impl Subject for Tiny {
    fn create_init(&mut self, limit: u64, archive: u64) -> Result<(), Error> {
        if self.next != 1 {
            return Err(Error::AlreadyExists);
        }
        if self.free() < 80 {
            return Err(Error::OutOfMemory);
        }
        let pages = archive.div_ceil(PAGE_SIZE);
        if pages > limit {
            return Err(Error::LimitReached);
        }
        let thread = Thread {
            priority: 62,
            avx512: false,
            started: None,
            share: None,
            is_untrusted: false,
        };
        self.add(0, limit, thread)?;
        self.at(1).time = Some(Time {
            amount: 20,
            number: 1,
        });
        self.change(1, |init| init.archive = pages)
    }

    fn begin_init(&mut self, start: u64, archive: u64) -> Result<(), Error> {
        let started = (start, protocol::memory::STACK_END, archive);
        match self.programs.get_mut(&1) {
            Some(init) if init.state == State::New => {
                init.state = State::Running;
                let thread = init.thread.as_mut().unwrap();
                (thread.started, thread.share) = (Some(started), Some(1));
                Ok(())
            }
            _ => Err(Error::NotAllowed),
        }
    }

    fn handle(&mut self, badge: Badge, message: &Message, arrived: Option<Arrived>) {
        match badge {
            Badge::Request(who) => {
                let reply = self.request(who.get(), message, arrived);
                if let Some(reply) = reply {
                    self.answer(who.get(), reply);
                }
            }
            Badge::Fault { program, .. } => {
                let who = program.get();
                let has_run =
                    |program: &Program| program.thread.is_some_and(|own| own.started.is_some());
                if !self.programs.get(&who).is_some_and(has_run) {
                    return;
                }
                let [fault, address, code, instruction] = message.words;
                let wanted = match code & 0b1_0010 {
                    0 => Access::Read,
                    0b10 => Access::ReadWrite,
                    _ => Access::ReadExecute,
                };
                if fault == 14 && self.supply(who, address / PAGE_SIZE, wanted) {
                    self.events.push(Event::Resume(who));
                    return;
                }
                let address = if fault == 14 { address } else { 0 };
                let fault = u8::try_from(fault).unwrap();
                let crash = Crash::new(fault, address, instruction).unwrap();
                self.end(who, Ending::Crashed(crash));
            }
        }
    }

    fn step(&mut self) -> bool {
        if self.does(Mistake::StepGivesUp) && self.stopping.is_empty() && !self.cleaning.is_empty()
        {
            // It has done nothing, and says that it is done.
            return false;
        }
        let is_early = self.does(Mistake::CleansBeforeAllAreStopped);
        if let Some(name) = self.late.pop_front() {
            if self
                .programs
                .values()
                .any(|own| own.services.contains(&name))
            {
                self.answer_clients(&name);
            }
        } else if !self.stopping.is_empty() && (!is_early || self.cleaning.is_empty()) {
            self.stop_one();
            if self.does(Mistake::StepStopsTwo) && !self.stopping.is_empty() {
                self.stop_one();
            }
        } else if let Some(number) = self.cleaning.back().copied()
            && !self.clean(number)
        {
            self.cleaning.pop_back();
            self.finish(number);
        }
        !self.stopping.is_empty() || !self.cleaning.is_empty() || !self.late.is_empty()
    }

    fn end_all(&mut self) -> Option<Ending> {
        while self.init_ending.is_some() && self.step() {}
        self.init_ending
    }

    fn work_priority(&self) -> Option<u64> {
        None
    }

    fn init_ending(&self) -> Option<Ending> {
        self.init_ending
    }

    fn events(&mut self) -> Vec<Event> {
        core::mem::take(&mut self.events)
    }

    fn seen(&self) -> Seen {
        let mut seen = Seen {
            free: self.free(),
            // It hands out no pieces, so its Pages are never scattered.
            free_pieces: self.free() / 4,
            ..Seen::default()
        };
        for (number, program) in &self.programs {
            let number = *number;
            seen.threads
                .extend(program.thread.map(|thread| (number, thread)));
            seen.roots.extend(program.has_root.then_some(number));
            seen.endpoints
                .extend(program.has_endpoint.then_some(number));
            seen.memory.extend(program.has_memory.then_some(number));
            if !program.objects.is_empty() {
                seen.objects.insert(number, program.objects.clone());
            }
            let servers = program.servers.iter();
            seen.connections
                .extend(servers.map(|server| (number, *server)));
            seen.kept
                .extend(program.notification.map(|kept| (number, kept)));
            seen.ports
                .extend(program.ports.map(|ports| (number, ports)));
            if !program.more_ports.is_empty() {
                seen.more_ports.insert(number, program.more_ports.clone());
            }
            if !program.interrupts.is_empty() {
                seen.interrupts.insert(number, program.interrupts.clone());
            }
            let pages = program.devices.iter().flat_map(|own| {
                let page = |n| ((own.first + n) * PAGE_SIZE, (own.physical + n) * PAGE_SIZE);
                (0..own.count)
                    .map(page)
                    .map(|(address, physical)| (address, physical, own.kind))
            });
            let mut pages: Vec<_> = pages.collect();
            pages.sort_by_key(|(address, ..)| *address);
            if !pages.is_empty() {
                seen.devices.insert(number, pages);
            }
        }
        let programs = self.programs.values().filter(|own| own.has_memory);
        let times = programs.filter_map(|own| own.time);
        let amounts = times.map(|time| (time.number, time.amount));
        seen.amounts = self.old_amounts.clone();
        seen.amounts.extend(amounts);
        seen.device_pieces = self.pieces(None);
        for (number, driver) in &self.drivers {
            if driver.is_connected && !self.does(Mistake::DeviceReachesNothing) {
                let lent = self.programs.get(number).map(|program| &program.lent);
                let lent = lent.into_iter().flatten().chain(&driver.kept);
                let pages = lent.flat_map(|lent| {
                    let count = if self.does(Mistake::DeviceReachesFirst) {
                        1
                    } else {
                        lent.count
                    };
                    let page = |n| {
                        (
                            (lent.there + n) * PAGE_SIZE,
                            (lent.physical + n) * PAGE_SIZE,
                        )
                    };
                    (0..count).map(page)
                });
                seen.reached.insert(driver.device, pages.collect());
            }
        }
        seen
    }

    fn notes(&self) -> String {
        std::format!("{:?} {:?}", self.programs, self.shares)
    }

    fn check(&self, _: bool) {}

    fn own(&mut self, notification: u64, owner: u64) {
        self.owners.insert(notification, owner);
    }

    fn take_back(&mut self, notification: u64) {
        self.revoked.insert(notification);
    }

    fn can_reach(&self, program: u64, address: u64, access: Access) -> bool {
        let page = address / PAGE_SIZE;
        let Some(program) = self.programs.get(&program) else {
            return false;
        };
        if program.device(page).is_some() {
            return access != Access::ReadExecute;
        }
        let allowed = program.own_access(page);
        let allowed = allowed.or_else(|| program.loan(page).map(|loan| loan.access));
        let allowed = allowed.or_else(|| program.lent(page).map(|_| Access::ReadWrite));
        let allows = |allowed: Access| access.bits() & !allowed.bits() == 0;
        program.touched.contains(&page) && allowed.is_some_and(allows)
    }

    fn write(&mut self, program: u64, address: u64, value: u64) -> bool {
        let can_write = self.can_reach(program, address, Access::ReadWrite)
            && self.programs[&program]
                .device(address / PAGE_SIZE)
                .is_none();
        if can_write {
            let home = self.home(program, address / PAGE_SIZE);
            self.values.insert(home, value);
        }
        can_write
    }

    fn read(&self, program: u64, address: u64) -> Option<u64> {
        let home = self.home(program, address / PAGE_SIZE);
        let can_read = self.can_reach(program, address, Access::Read)
            && self.programs[&program]
                .device(address / PAGE_SIZE)
                .is_none();
        can_read.then(|| self.values.get(&home).copied().unwrap_or(0))
    }

    fn ram_at(&self, physical: u64) -> RamUse {
        let page = physical / PAGE_SIZE;
        let users = self.programs.iter().flat_map(|(number, program)| {
            let lent = program.lent.iter();
            let here = lent.filter(move |lent| {
                let is_second = self.does(Mistake::LentIsScattered) && page != lent.physical;
                overlap((lent.physical, lent.count), (page, 1)) && !is_second
            });
            here.map(|lent| (*number, (lent.first + page - lent.physical) * PAGE_SIZE))
        });
        let users: Vec<_> = users.collect();
        if users.is_empty() {
            RamUse::Unmapped
        } else {
            RamUse::Mapped(users)
        }
    }

    fn run(&mut self, program: u64, nanoseconds: u64) {
        let program = self.at(program);
        program.has_run += nanoseconds;
        let share = program.thread.and_then(|thread| thread.share);
        if let Some(share) = share {
            *self.used_time.entry(share).or_default() += nanoseconds;
        }
    }

    fn set_next_number(&mut self, number: u64) {
        self.next = number;
    }
}
