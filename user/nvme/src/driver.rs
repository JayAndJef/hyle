//! The driver for an NVMe disk.
//!
//! It gets the disk ready as section 7.6.1 of the NVM Express Base Specification 1.4 says, reads
//! the table of the partitions, and then keeps as many commands in the queue as the server has
//! begun. All sections named here are of that version, unless something else is said.
//!
//! **One command of the server can need several,** because a disk can limit how much one
//! transfers. They run one after another. And a small queue can be full. So the driver keeps what
//! it cannot send yet, and sends it as soon as others have finished, the oldest first.

use block_server::{Driver, Ended, Facts, Memory, NotReady, Order, TAGS, Tag, Until, Wait};
use partitions::{Reason, Sectors};
use protocol::Failure;
use protocol::memory::Pages;
use protocol::pci::NO_MESSAGES;
use runtime::calls::SystemCalls;
use runtime::root::{DevicePages, Root, RootCalls};

use crate::borders::{Borders, Span};
use crate::command::{About, BLOCK, Command, Line, Pointers};
use crate::hardware::Hardware;
use crate::identify::{Capabilities, Controller, DESCRIPTION, Namespace, first_namespace};
use crate::layout::{Layout, MESSAGE_SIZE};
use crate::queue::{Place, Queue};
use crate::registers::Registers;
use crate::settings::Settings;
use crate::trouble::{Trouble, Unreadable, Verdict};

/// CAP: what the controller can do (section 3.1.1).
const CAPABILITIES: u64 = 0x00;
/// VS: the version of the specification that it follows (section 3.1.2).
const VERSION: u64 = 0x08;
/// CC: how the driver wants it (section 3.1.5).
const CONFIGURATION: u64 = 0x14;
/// CSTS: how it is (section 3.1.6).
const STATUS: u64 = 0x1c;
/// AQA: how long the first two queues are (section 3.1.8).
const ADMIN_SIZES: u64 = 0x24;
/// ASQ: where the queue for commands about the disk is (section 3.1.9).
const ADMIN_COMMANDS: u64 = 0x28;
/// ACQ: where their answers are (section 3.1.10).
const ADMIN_ANSWERS: u64 = 0x30;
/// CRTO: how long it takes to get ready (section 3.1.4.21 of version 2.1). Older disks do not
/// have it.
const READY_TIMES: u64 = 0x68;
/// The first doorbell (section 3.1.24).
const DOORBELLS: u64 = 0x1000;

/// CC.EN: the controller is switched on.
const ENABLE: u32 = 1;
/// CC.SHN: tells the disk that the power will end.
const SHUT_DOWN: u32 = 0b11 << 14;
/// The rest of CC: the commands for blocks (CSS 0), Pages of 4,096 bytes (MPS 0), the queues in
/// turn (AMS 0), 64 bytes for a command (IOSQES 6) and 16 for an answer (IOCQES 4).
const CHOICES: u32 = 6 << 16 | 4 << 20;

/// CSTS.RDY: it takes commands. After switching off: it has finished everything.
const READY: u32 = 1;
/// CSTS.CFS: a fatal error.
const FATAL: u32 = 1 << 1;
/// CSTS.SHST: the state of shutting down.
const SHUTDOWN: u32 = 0b11 << 2;
/// It has shut down. Only a reset wakes it.
const IS_SHUT_DOWN: u32 = 0b10 << 2;

/// Version 1.1, the first one that lists the active namespaces.
const HAS_LIST: u32 = 0x0001_0100;

/// In an entry of the table for messages: the address that the disk writes to.
const MESSAGE_ADDRESS: u64 = 0;
/// The value that it writes there.
const MESSAGE_VALUE: u64 = 8;
/// Bit 0 keeps it from doing so.
const MESSAGE_CONTROL: u64 = 12;

/// How many entries each of the two admin queues has. Every disk can do that: the longest have
/// 4,096.
const ADMIN_QUEUE: u16 = 32;

/// The RAM for the queues: one Page for each of the four.
const QUEUES: Pages = match Pages::new(4) {
    Some(pages) => pages,
    None => panic!("4 Pages are allowed"),
};
/// The other RAM: a Page for what the disk says before anybody knows the partition, and two for
/// the lists of addresses.
const OTHERS: Pages = match Pages::new(3) {
    Some(pages) => pages,
    None => panic!("3 Pages are allowed"),
};
/// Where the lists start there.
const LISTS: u64 = 4_096;
/// How many bytes there are for each list. It needs 120. The specification only asks for a
/// multiple of 8 as its address, but a rounder one costs nothing.
const LIST: u64 = 512;

/// The tag of the commands that the driver sends on its own.
const OWN: Tag = 0;

/// What the driver needs to know to send commands for blocks.
#[derive(Clone, Copy, Debug)]
struct Ready {
    /// The partition.
    borders: Borders,
    /// The number of its namespace.
    namespace: u32,
    /// The most blocks in one command, 1 to 16.
    most: u64,
}

/// A command of the server that has not ended.
#[derive(Clone, Copy, Debug)]
struct Work {
    /// What to do.
    order: Order,
    /// How many blocks are done.
    done: u64,
    /// How many are in the command that the disk has. `None` if it has none now.
    sent: Option<u64>,
    /// Tells which one is older. It would take centuries to reach the highest number.
    age: u64,
}

/// An NVMe disk, of which this uses one partition.
#[derive(Debug)]
pub struct Nvme<H: Hardware, C = SystemCalls> {
    /// The device.
    hardware: H,
    /// Gives RAM for the device.
    root: Root<C>,
    /// Which partition is meant, and whether this only looks for it.
    settings: Settings,
    /// Where the registers are, once the driver has found them.
    layout: Option<Layout>,
    /// Those that are mapped.
    registers: Registers<H::Page>,
    /// What the controller can do.
    capabilities: Option<Capabilities>,
    /// How long it may take to switch it on, in units of half a second.
    start_time: u64,
    /// The RAM for the queues, once the driver has got it.
    queues: Option<DevicePages>,
    /// The other RAM.
    others: Option<DevicePages>,
    /// The queues for commands about the disk, while it is switched on.
    admin: Option<Queue>,
    /// The queues for commands with blocks.
    blocks: Option<Queue>,
    /// Whether the controller was ready in this reset, so that the end of that means something.
    was_ready: bool,
    /// Whether the time for getting ready is not over. After its end, the driver looks once more
    /// at what it waits for, and begins nothing else.
    has_time: bool,
    /// Whether the disk has been judged for ever, or was only looked at. Only one more reset
    /// follows then.
    is_judged: bool,
    /// What it needs to send commands. `None` until the partition is known, and during a reset.
    ready: Option<Ready>,
    /// The namespace and the partition from the first time.
    first: Option<(u32, Borders)>,
    /// The commands of the server, by their tags.
    works: [Option<Work>; TAGS],
    /// The age for the next one.
    age: u64,
}

impl<H: Hardware, C: RootCalls> Nvme<H, C> {
    /// Does nothing with the device yet. `root` is the root program, which also knows `hardware`.
    pub const fn new(root: Root<C>, hardware: H, settings: Settings) -> Self {
        Self {
            hardware,
            root,
            settings,
            layout: None,
            registers: Registers::new(),
            capabilities: None,
            start_time: 0,
            queues: None,
            others: None,
            admin: None,
            blocks: None,
            was_ready: false,
            has_time: true,
            is_judged: false,
            ready: None,
            first: None,
            works: [None; TAGS],
            age: 0,
        }
    }

    /// Returns the address of a register of the controller. Before its layout is known, there is
    /// none, and nothing is mapped at the highest addresses.
    fn register(&self, place: u64) -> u64 {
        let layout = self.layout.as_ref();
        layout.map_or(u64::MAX - 0xfff, |layout| layout.controller + place)
    }

    /// Reads the state of the controller.
    ///
    /// # Errors
    /// [`Trouble::Gone`].
    fn status(&self) -> Result<u32, Trouble> {
        match self.registers.read(self.register(STATUS)) {
            u32::MAX => Err(Trouble::Gone),
            status => Ok(status),
        }
    }

    /// Finds the registers, unless they are known, and maps those of the controller.
    fn find_registers(&mut self) -> Result<(), Trouble> {
        if self.layout.is_some() {
            return Ok(());
        }
        let layout = Layout::find(&mut self.hardware)?;
        // Its lowest 12 bits are 0 (section 2.1.10).
        if !layout.controller.is_multiple_of(BLOCK)
            || layout.controller.checked_add(DOORBELLS).is_none()
        {
            return Err(Trouble::NoRegisters);
        }
        self.registers
            .open(&mut self.hardware, layout.controller, DOORBELLS)?;
        self.layout = Some(layout);
        Ok(())
    }

    /// Brings a reset one step further, and returns whether it is over.
    ///
    /// The steps only depend on the two registers, because an earlier driver may have crashed
    /// after any of them:
    ///
    /// | EN | RDY | Means |
    /// |---|---|---|
    /// | 1 | 0 | It is being switched on. What happens if somebody switches it off now is undefined (section 3.1.5) |
    /// | 1 | 1 | It works. EN becomes 0 now |
    /// | 0 | 1 | It is finishing. Until RDY is 0, it can write to RAM |
    /// | 0 | 0 | It is off |
    ///
    /// After a fatal error, RDY may never become 1. Then EN becomes 0 at once (section 10.5).
    ///
    /// # Errors
    /// [`Trouble::Gone`].
    fn go_on_with_reset(&mut self) -> Result<bool, Trouble> {
        let place = self.register(CONFIGURATION);
        let configuration = self.registers.read(place);
        if configuration == u32::MAX {
            return Err(Trouble::Gone);
        }
        let status = self.status()?;
        let is_ready = status & READY != 0;
        let has_failed = status & FATAL != 0;
        self.was_ready |= is_ready;
        if configuration & ENABLE != 0 {
            if is_ready || has_failed || status & SHUTDOWN == IS_SHUT_DOWN {
                let new = configuration & !(ENABLE | SHUT_DOWN);
                self.registers.write(place, new);
            }
            return Ok(false);
        }
        // If the disk has failed and was never ready here, RDY says nothing about whether it
        // still uses RAM.
        Ok(!is_ready && (!has_failed || self.was_ready))
    }

    /// Does all of `get_ready`.
    fn start(&mut self, wait: &mut impl Wait) -> Result<Facts, Trouble> {
        self.has_time = true;
        let wanted = self.settings.wanted()?;
        let (Some(layout), Some(capabilities)) = (self.layout, self.capabilities) else {
            return Err(Trouble::Stopped);
        };
        capabilities.check()?;
        let message = layout.message.ok_or(Trouble::NoMessages)?;
        self.registers
            .open(&mut self.hardware, message, MESSAGE_SIZE)?;
        self.get_ram()?;
        let [admin, blocks] = places(layout.controller, capabilities);
        for place in [admin, blocks] {
            for bell in [place.command_bell, place.answer_bell] {
                self.registers.open(&mut self.hardware, bell, 4)?;
            }
        }
        self.set_message(message);
        self.hardware.switch_on().map_err(|failure| match failure {
            Failure::Error(NO_MESSAGES) => Trouble::NoMessages,
            failure => Trouble::NotSwitchedOn(failure),
        })?;
        self.enable(wait, admin)?;
        let (controller, namespace) = self.identify(wait)?;
        self.make_queues(wait, blocks)?;

        let is_writable = !namespace.is_protected && !self.settings.look;
        let mut table = Table {
            driver: self,
            wait,
            namespace,
            trouble: None,
        };
        let borders = Borders::find(&mut table, wanted, is_writable);
        let trouble = table.trouble;
        let borders = borders.map_err(|reason| match (reason, trouble) {
            // The real reason.
            (Reason::Read(Unreadable), Some(trouble)) => trouble,
            (reason, _) => Trouble::NoPartition(reason),
        })?;
        let (number, first) = self.first.get_or_insert((namespace.number, borders));
        if *number != namespace.number || !borders.is_same(first) {
            return Err(Trouble::Changed);
        }
        self.is_judged = self.settings.look;
        self.ready = Some(Ready {
            borders,
            namespace: namespace.number,
            most: controller.most_blocks,
        });
        Ok(Facts {
            blocks: borders.blocks(),
            is_writable: borders.is_writable(),
            has_cache: controller.has_cache,
        })
    }

    /// Gets the RAM that is missing. What the driver has got once, it keeps.
    fn get_ram(&mut self) -> Result<(), Trouble> {
        for (ram, pages) in [(&mut self.queues, QUEUES), (&mut self.others, OTHERS)] {
            if ram.is_none() {
                *ram = Some(self.root.device_pages(pages).map_err(Trouble::NoMemory)?);
            }
        }
        Ok(())
    }

    /// Fills in the first message, which every answer sends (MSI-X, section 7.5.2). It is
    /// masked meanwhile, so that no half of it goes out.
    fn set_message(&mut self, entry: u64) {
        let (address, value) = self.hardware.message();
        let control = self.registers.read(entry + MESSAGE_CONTROL);
        self.registers.write(entry + MESSAGE_CONTROL, control | 1);
        self.registers.write_long(entry + MESSAGE_ADDRESS, address);
        self.registers.write(entry + MESSAGE_VALUE, value);
        self.registers.write(entry + MESSAGE_CONTROL, control & !1);
    }

    /// Switches the controller on, with its first pair of queues (section 7.6.1, steps 1 to 5).
    fn enable(&mut self, wait: &mut impl Wait, admin: Place) -> Result<(), Trouble> {
        let queues = self.queues.as_ref().ok_or(Trouble::Stopped)?;
        self.admin = Some(Queue::new(queues, admin).map_err(|_| Trouble::Stopped)?);
        let start = queues.device().get();
        // Both sizes are one less than what they mean.
        let more = u32::from(ADMIN_QUEUE - 1);
        let registers = &self.registers;
        registers.write(self.register(ADMIN_SIZES), more << 16 | more);
        registers.write_long(self.register(ADMIN_COMMANDS), start + admin.commands);
        registers.write_long(self.register(ADMIN_ANSWERS), start + admin.answers);
        // The choices come first, because they may only change while EN is 0. A disk that has shut
        // down wants SHN to become 0 together with EN becoming 1 (section 3.6.1 of version 2.1).
        let place = self.register(CONFIGURATION);
        let before = registers.read(place) & SHUT_DOWN;
        registers.write(place, before | CHOICES);
        registers.write(place, CHOICES | ENABLE);

        loop {
            let status = self.status()?;
            if status & FATAL != 0 {
                return Err(Trouble::Stopped);
            }
            if status & READY != 0 {
                return Ok(());
            }
            if !self.has_time {
                return Err(Trouble::TimeOut);
            }
            self.has_time = wait.wait(Until::Change);
        }
    }

    /// Finds out what the disk is like, and which namespace has the lowest number (section
    /// 7.6.1, steps 6 and 7).
    fn identify(&mut self, wait: &mut impl Wait) -> Result<(Controller, Namespace), Trouble> {
        let version = self.registers.read(self.register(VERSION));
        let controller = Controller::read(&self.describe(wait, About::Controller)?)?;
        let number = if version < HAS_LIST {
            1
        } else {
            match self.describe(wait, About::Namespaces) {
                Ok(list) => {
                    let number = first_namespace(&list, controller.namespaces)?;
                    number.ok_or(Trouble::NoNamespace)?
                }
                // The disk refuses the question. There is no lower number than 1, so if this
                // namespace is active, it is the right one.
                Err(refused @ Trouble::Error { .. }) => {
                    let description = self.describe(wait, About::Namespace(1))?;
                    return match Namespace::read(1, &description) {
                        // Another one may be active.
                        Err(Trouble::NoNamespace) => Err(refused),
                        namespace => Ok((controller, namespace?)),
                    };
                }
                Err(trouble) => return Err(trouble),
            }
        };
        let description = self.describe(wait, About::Namespace(number))?;
        Ok((controller, Namespace::read(number, &description)?))
    }

    /// Asks for a description, and returns it.
    fn describe(
        &mut self,
        wait: &mut impl Wait,
        about: About,
    ) -> Result<[u8; DESCRIPTION], Trouble> {
        let mut bytes = [0; DESCRIPTION];
        let page = self.clear_page()?;
        self.ask(wait, &Command::identify(about, page))?;
        self.copy_page(&mut bytes)?;
        Ok(bytes)
    }

    /// Makes the queues for blocks (section 7.6.1, steps 8 to 10). The answers come first,
    /// because the other one names them.
    fn make_queues(&mut self, wait: &mut impl Wait, blocks: Place) -> Result<(), Trouble> {
        self.ask(wait, &Command::want_one_queue())?;
        let queues = self.queues.as_ref().ok_or(Trouble::Stopped)?;
        let queue = Queue::new(queues, blocks).map_err(|_| Trouble::Stopped)?;
        let start = queues.device().get();
        let (answers, commands) = (start + blocks.answers, start + blocks.commands);
        self.ask(
            wait,
            &Command::create_completion_queue(answers, blocks.size),
        )?;
        self.ask(
            wait,
            &Command::create_submission_queue(commands, blocks.size),
        )?;
        self.blocks = Some(queue);
        Ok(())
    }

    /// Fills the Page for descriptions with zeros, so that nothing old looks like an answer.
    /// Returns its address for the disk.
    fn clear_page(&self) -> Result<u64, Trouble> {
        let page = self.others.as_ref().ok_or(Trouble::Stopped)?;
        page.write(0, &[0; DESCRIPTION])
            .map_err(|_| Trouble::Stopped)?;
        Ok(page.device().get())
    }

    /// Copies the start of this Page.
    fn copy_page(&self, bytes: &mut [u8]) -> Result<(), Trouble> {
        let page = self.others.as_ref().ok_or(Trouble::Stopped)?;
        page.read(0, bytes).map_err(|_| Trouble::Stopped)
    }

    /// Sends a command, and waits until it has ended. No other one is in progress.
    fn ask(&mut self, wait: &mut impl Wait, command: &Command) -> Result<(), Trouble> {
        if !self.has_time {
            return Err(Trouble::TimeOut);
        }
        self.send(OWN, command)?;
        loop {
            self.check()?;
            if let Some(answer) = self.next_answer(command.line())? {
                return answer.result;
            }
            if !self.has_time {
                return Err(Trouble::TimeOut);
            }
            self.has_time = wait.wait(Until::Interrupt);
        }
    }

    /// Gives a command to the disk, through the queue that it belongs to.
    fn send(&mut self, tag: Tag, command: &Command) -> Result<(), Trouble> {
        let queue = match command.line() {
            Line::Admin => &mut self.admin,
            Line::Blocks => &mut self.blocks,
        };
        let (Some(queue), Some(ram)) = (queue, &self.queues) else {
            return Err(Trouble::Stopped);
        };
        queue.send(ram, &self.registers, tag, command)
    }

    /// Reads the next answer in one of the queues.
    fn next_answer(&mut self, line: Line) -> Result<Option<crate::queue::Answer>, Trouble> {
        let queue = match line {
            Line::Admin => &mut self.admin,
            Line::Blocks => &mut self.blocks,
        };
        let (Some(queue), Some(ram)) = (queue, &self.queues) else {
            return Err(Trouble::Stopped);
        };
        queue.next(ram, &self.registers)
    }

    /// Sends what waits, the oldest first, while there is room.
    fn send_waiting(&mut self) -> Result<(), Trouble> {
        while self.blocks.as_ref().is_some_and(Queue::has_room) {
            let works = self.works.iter().enumerate();
            let works = works.filter_map(|(tag, work)| Some((tag, (*work)?)));
            let waiting = works.filter(|(_, work)| work.sent.is_none());
            let Some((tag, work)) = waiting.min_by_key(|(_, work)| work.age) else {
                break;
            };
            let (command, count) = self.build(tag, &work)?;
            self.send(tag, &command)?;
            if let Some(Some(work)) = self.works.get_mut(tag) {
                work.sent = Some(count);
            }
        }
        Ok(())
    }

    /// Builds the next command for this work, and returns how many blocks it has.
    fn build(&self, tag: Tag, work: &Work) -> Result<(Command, u64), Trouble> {
        let ready = self.ready.as_ref().ok_or(Trouble::Stopped)?;
        let (first, count, memory) = match &work.order {
            Order::Flush => return Ok((Command::flush(&ready.borders, ready.namespace), 0)),
            Order::Read {
                first,
                count,
                memory,
            }
            | Order::Write {
                first,
                count,
                memory,
            } => (*first, *count, memory),
        };
        let count = count.saturating_sub(work.done).min(ready.most);
        let first = first.checked_add(work.done).ok_or(Trouble::Crossed)?;
        let span = ready.borders.span(first, count).ok_or(Trouble::Crossed)?;
        let pointers = self.pointers(tag, memory, work.done, count);
        let pointers = pointers.ok_or(Trouble::Crossed)?;
        let build = match work.order {
            Order::Write { .. } => Command::write,
            Order::Read { .. } | Order::Flush => Command::read,
        };
        let command = build(&ready.borders, ready.namespace, span, pointers);
        Ok((command.ok_or(Trouble::Crossed)?, count))
    }

    /// Tells the disk where `count` blocks of the memory are, from this one on. Each block is a
    /// Page (section 4.3). Returns `None` if one does not exist.
    fn pointers(&self, tag: Tag, memory: &Memory, first: u64, count: u64) -> Option<Pointers> {
        let start = memory.block(first)?;
        let second = match count {
            0 | 1 => 0,
            2 => memory.block(first + 1)?,
            _ => {
                let others = self.others.as_ref()?;
                let list = LISTS + LIST * u64::try_from(tag).ok()?;
                for number in 1..count {
                    let address = memory.block(first + number)?;
                    let place = list + 8 * (number - 1);
                    others.write_word(place, address).ok()?;
                }
                others.device().get() + list
            }
        };
        Some(Pointers {
            first: start,
            second,
        })
    }
}

/// Returns where both pairs of queues are. `controller` is the address of the first register.
fn places(controller: u64, capabilities: Capabilities) -> [Place; 2] {
    // Section 3.1.24: for each pair the one for commands, and then the one for answers. The
    // address of the controller is so far below the end that nothing overflows, or `open` refuses
    // the address.
    let bell = |number: u64| controller.saturating_add(DOORBELLS + number * capabilities.stride());
    let admin = Place {
        line: Line::Admin,
        size: ADMIN_QUEUE,
        commands: 0,
        answers: 4_096,
        command_bell: bell(0),
        answer_bell: bell(1),
    };
    let blocks = Place {
        line: Line::Blocks,
        size: capabilities.queue_size(),
        commands: 2 * 4_096,
        answers: 3 * 4_096,
        command_bell: bell(2),
        answer_bell: bell(3),
    };
    [admin, blocks]
}

/// Reads the table of the partitions, while the disk gets ready.
struct Table<'a, H: Hardware, C, W> {
    /// The driver, whose queues work already.
    driver: &'a mut Nvme<H, C>,
    /// Waits for the disk.
    wait: &'a mut W,
    /// The disk.
    namespace: Namespace,
    /// Why the last sector could not be read.
    trouble: Option<Trouble>,
}

impl<H: Hardware, C: RootCalls, W: Wait> Table<'_, H, C, W> {
    /// Reads sectors that fit in one Page.
    fn try_read(&mut self, first: u64, bytes: &mut [u8]) -> Result<(), Trouble> {
        let length = u64::try_from(bytes.len()).map_err(|_| Trouble::Crossed)?;
        let size = u64::from(self.namespace.sector_size);
        if length > BLOCK || !length.is_multiple_of(size) {
            return Err(Trouble::Crossed);
        }
        let span = Span {
            first,
            count: length / size,
        };
        let page = self.driver.clear_page()?;
        let Namespace {
            number, sectors, ..
        } = self.namespace;
        let command = Command::read_table(number, sectors, span, page);
        let command = command.ok_or(Trouble::Crossed)?;
        self.driver.ask(self.wait, &command)?;
        self.driver.copy_page(bytes)
    }
}

impl<H: Hardware, C: RootCalls, W: Wait> Sectors for Table<'_, H, C, W> {
    type Error = Unreadable;

    fn sector_size(&self) -> u32 {
        self.namespace.sector_size
    }

    fn count(&self) -> u64 {
        self.namespace.sectors
    }

    fn read(&mut self, first: u64, bytes: &mut [u8]) -> Result<(), Unreadable> {
        self.try_read(first, bytes).map_err(|trouble| {
            self.trouble = Some(trouble);
            Unreadable
        })
    }
}

impl<H: Hardware, C: RootCalls> Driver for Nvme<H, C> {
    type Trouble = Trouble;

    /// Forgets all commands, and switches the controller off, or notes that this has to wait. It
    /// touches no RAM.
    fn begin_reset(&mut self) -> Result<(), Trouble> {
        self.admin = None;
        self.blocks = None;
        self.ready = None;
        self.works = [None; TAGS];
        self.was_ready = false;
        self.find_registers()?;
        let capabilities = self.registers.read_long(self.register(CAPABILITIES));
        if capabilities == u64::MAX {
            return Err(Trouble::Gone);
        }
        let capabilities = Capabilities(capabilities);
        self.start_time = capabilities.time();
        if capabilities.has_ready_times() {
            // CRWMT, the time for a disk that is ready for everything (CC.CRIME is 0).
            let times = self.registers.read(self.register(READY_TIMES));
            self.start_time = self.start_time.max(u64::from(times & 0xffff));
        }
        self.capabilities = Some(capabilities);
        self.go_on_with_reset().map(drop)
    }

    fn is_reset(&mut self) -> bool {
        self.go_on_with_reset().unwrap_or(false)
    }

    /// The controller says how long it takes to be switched off, and to be switched on (CAP.TO,
    /// section 3.1.1). Both can come now. After the last reset, nothing else comes.
    fn time_to_get_ready(&self) -> u32 {
        if self.is_judged {
            return 0;
        }
        let end = self.capabilities.map_or(0, Capabilities::time);
        u32::try_from((end + self.start_time) * 500).unwrap_or(u32::MAX)
    }

    fn get_ready(&mut self, wait: &mut impl Wait) -> Result<Facts, NotReady<Trouble>> {
        self.start(wait).map_err(|trouble| {
            if trouble.verdict() == Verdict::Unusable {
                self.is_judged = true;
                NotReady::Forever(trouble)
            } else {
                NotReady::ThisTime(trouble)
            }
        })
    }

    fn begin(&mut self, tag: Tag, order: Order) -> Result<(), Trouble> {
        let work = self.works.get_mut(tag).ok_or(Trouble::Crossed)?;
        *work = Some(Work {
            order,
            done: 0,
            sent: None,
            age: self.age,
        });
        self.age += 1;
        self.send_waiting()
    }

    fn next_ended(&mut self) -> Result<Option<Ended<Trouble>>, Trouble> {
        while let Some(answer) = self.next_answer(Line::Blocks)? {
            let tag = answer.tag;
            let slot = self.works.get_mut(tag).ok_or(Trouble::Nonsense)?;
            let work = slot.as_mut().ok_or(Trouble::Nonsense)?;
            work.done += work.sent.take().ok_or(Trouble::Nonsense)?;
            let count = match work.order {
                Order::Read { count, .. } | Order::Write { count, .. } => count,
                Order::Flush => 0,
            };
            let has_ended = answer.result.is_err() || work.done >= count;
            if has_ended {
                *slot = None;
            }
            self.send_waiting()?;
            if has_ended {
                return Ok(Some((tag, answer.result)));
            }
        }
        Ok(None)
    }

    /// Looks at CSTS: whether the controller still works (section 10.5).
    fn check(&mut self) -> Result<(), Trouble> {
        let status = self.status()?;
        if status & FATAL != 0 || status & READY == 0 {
            return Err(Trouble::Stopped);
        }
        Ok(())
    }

    fn report(&mut self, trouble: Trouble) {
        self.hardware.report(trouble);
    }
}
