//! The driver as a whole: getting the controller ready, events, commands, time, and the list of
//! devices. How a device gets ready is in `prepare.rs`, and what a hub does in `hub.rs`. All
//! sections named here are of xHCI 1.2.
//!
//! **Nothing here waits for a device.** Each call of [`Usb::handle`] notes what has happened, and
//! then does everything that can be done now. What is still missing then comes with another event,
//! or with the alarm.

use alloc::vec::Vec;
use core::fmt;
use core::marker::PhantomData;

use protocol::Failure;
use protocol::pci::NO_MESSAGES;
use runtime::calls::SystemCalls;
use runtime::root::{Root, RootCalls};

use crate::controller::{Controller, Look, Tables};
use crate::descriptors::{MOST, Names};
use crate::device::{Device, Doubt, Preparing, State};
use crate::hardware::{Hardware, Service, Signals};
use crate::keys::{Keys, REPORT, modifier_bit};
use crate::layout::Layout;
use crate::links::Links;
use crate::log::Log;
use crate::looked::Looking;
use crate::outcome::End;
use crate::path::{LAST_PORT, Path};
use crate::pipe::{Clearing, Flow, Halt, check, code};
use crate::place::{Input, Order, Place, Side, Use, Work};
use crate::ram::{Frame, PAGE, PIECE, Ram};
use crate::request::Request;
use crate::ring::{Event, Events, Ring, entry};
use crate::settings::Settings;
use crate::speed::Speed;
use crate::sticks::{DATA_PAGES, Sticks};
use crate::timer::Timer;
use crate::trouble::{Fault, Trouble};
use crate::typing::Typing;

/// How many keyboards, hubs and sticks there can be together.
pub(crate) const MOST_IN_USE: usize = 16;
/// One more place, for the device that is being made ready.
const PLACES: u8 = 17;

/// The Page that starts with the addresses of the devices, 8 bytes each (section 6.1).
const LISTS: Frame = Frame::new(0);
/// Behind that, the addresses of the Pages for the controller itself (section 6.6).
const OWN_LIST: u16 = 2_048;
/// Behind that, the table with the one piece of the ring for events (section 6.5).
const PIECE_TABLE: u16 = 3_072;
/// Behind that, the ring for commands.
const COMMAND_RING: u16 = 3_584;
/// How many entries it has, without the last one.
const COMMANDS: u16 = 31;
/// The Page with what a command says about a device.
const INPUT: Frame = Frame::new(1);
/// The Page with the ring for events.
const EVENTS: Frame = Frame::new(2);
/// The first Page for a device.
const FIRST_PLACE: u16 = 3;
/// The first of 4 Pages for one configuration of a device. Only one device at a time is made ready, so
/// all share them.
pub(crate) const CONFIGURATIONS: Frame = Frame::new(FIRST_CONFIGURATION);
/// Its number. The Pages must lie in one piece.
const FIRST_CONFIGURATION: u16 = FIRST_PLACE + PLACES as u16;
const _: () = assert!(FIRST_CONFIGURATION.is_multiple_of(PIECE) && MOST == PIECE * PAGE);
/// The first Page for the data of `usb-devices`.
const FIRST_DATA: u16 = FIRST_CONFIGURATION + PIECE;
/// Behind that, the first one for the data of `usb-disks`. Without the setting `disks`, nobody pays
/// for these Pages.
const FIRST_DISK_DATA: u16 = FIRST_DATA + DATA_PAGES;
/// Returns the first Page for the data of a server.
pub(crate) const fn data_of(service: Service) -> Frame {
    match service {
        Service::Disks => Frame::new(FIRST_DISK_DATA),
        Service::Devices => Frame::new(FIRST_DATA),
    }
}

/// How many Pages the controller may want for itself.
const MOST_OWN: u32 = 128;

/// The types of commands, in bits 10 to 15 (table 6-91).
const TAKE_SLOT: u32 = 9 << 10;
/// "Disable Slot".
const LEAVE_SLOT: u32 = 10 << 10;
/// "Address Device".
const SET_ADDRESS: u32 = 11 << 10;
/// "Configure Endpoint".
const ADD_ENDPOINT: u32 = 12 << 10;
/// "Evaluate Context".
const CHANGE_DEVICE: u32 = 13 << 10;
/// "Reset Endpoint".
const RESET_ENDPOINT: u32 = 14 << 10;
/// "Stop Endpoint".
const STOP_ENDPOINT: u32 = 15 << 10;
/// "Set TR Dequeue Pointer".
const MOVE_ENDPOINT: u32 = 16 << 10;

/// The type of an event about a job of an endpoint.
const JOB: u32 = 32;
/// The type of an event about a command.
const COMMAND: u32 = 33;
/// The type of an event about a port.
const PORT: u32 = 34;
/// The type of an event about the controller.
const CONTROLLER: u32 = 37;
/// ED: the event has a number that software has chosen, and no address (section 6.4.2.1).
const HAS_NO_ADDRESS: u32 = 1 << 2;

/// How long a new device must stay, in thousandths of a second.
const STAY_TIME: u32 = 100;
/// How long the controller may take for a command.
const COMMAND_TIME: u32 = 1_000;
/// How long a port of the controller may take to go off.
const PORT_TIME: u32 = 1_000;
/// How long it may take to give a command up.
const ABORT_TIME: u32 = 5_000;
/// How often the command to forget a device may be given up.
const MOST_ATTEMPTS: u8 = 3;
/// How many reports in a row may fail.
pub(crate) const MOST_ERRORS: u8 = 3;
/// How long an attempt with a new device may take, in thousandths of a second.
const ATTEMPT_TIME: u32 = 5_000;
/// How many attempts a new device has.
const MOST_FAILURES: u8 = 3;
/// How long an alarm is at most while a time is running, in thousandths of a second. New times begin
/// when it comes, so none of them is longer than it should be by more than this.
const STEP: u32 = 10;
/// How long it is while the driver only watches the controller. The page allows 2 seconds.
const WATCH_TIME: u32 = 1_500;
/// How often one call of [`Usb::handle`] looks for new events. So even a keyboard that types
/// without end does not keep the program from hearing its other signals.
const ROUNDS: usize = 64;

/// The command that the controller has. It never gets a second one before the first is over.
#[derive(Clone, Copy, Debug)]
struct Command {
    /// The number of the place to which it belongs.
    place: usize,
    /// What it does.
    order: Order,
    /// The address of its entry.
    entry: u64,
    /// Until when it must be over, or given up.
    timer: Timer,
    /// Whether the controller must give it up.
    is_aborted: bool,
    /// Whether it is over, and only the ring has not stopped yet.
    is_over: bool,
}

/// The alarm that is set.
#[derive(Clone, Copy, Debug)]
struct Alarm {
    /// When it comes.
    end: u64,
    /// Whether a time is running that it measures. Otherwise the driver only looks at the
    /// controller then, and any other alarm can replace it.
    is_needed: bool,
}

/// The driver of one controller, and of all devices behind it.
///
/// [`start`] makes one. After that, the program sleeps until something signals, and calls
/// [`handle`](Self::handle) each time.
#[derive(Debug)]
pub struct Usb<H: Hardware, C = SystemCalls> {
    /// Everything from outside, apart from the RAM.
    pub(crate) hardware: H,
    /// The controller.
    pub(crate) controller: Controller<H::Page>,
    /// The RAM that it can use too.
    pub(crate) ram: Ram,
    /// The log.
    pub(crate) log: Log,
    /// The ring for commands.
    commands: Ring,
    /// The command that is in progress.
    command: Option<Command>,
    /// The ring for events.
    events: Events,
    /// The places for devices. There are always 17.
    pub(crate) places: Vec<Place>,
    /// Whose turn it is to have a command.
    turn: usize,
    /// The place that the next device gets, if it is free.
    pub(crate) next_place: usize,
    /// The devices that are connected, in no particular order.
    pub(crate) devices: Vec<Device>,
    /// Makes the order of the devices.
    count: u64,
    /// The ports of USB 3.
    pub(crate) links: Links,
    /// The connections to the servers for sticks.
    pub(crate) sticks: Sticks,
    /// How far the driver has looked at everything that was there at the start. `None` if nobody
    /// has to hear of that, or not any more.
    pub(crate) looking: Option<Looking>,
    /// When the log says what keeps the driver from that, if anything still does.
    pub(crate) patience: Option<Timer>,
    /// The connection to the keyboard server.
    typing: Typing,
    /// Whether there is a clock, as far as the driver knows. Without one, no time is ever over.
    has_clock: bool,
    /// The alarm that is set, if there is one.
    alarm: Option<Alarm>,
    /// Which kernel has the root program that has given the RAM.
    calls: PhantomData<fn() -> C>,
}

/// What [`get_ready`] has made.
#[derive(Debug)]
struct Ready<P> {
    /// The controller, which runs.
    controller: Controller<P>,
    /// Its RAM.
    ram: Ram,
    /// The ring for commands.
    commands: Ring,
    /// The ring for events.
    events: Events,
}

/// How the controller sends its interrupt.
#[derive(Clone, Copy, Debug)]
enum Message {
    /// With the table among its registers, whose first entry is here (MSI-X).
    Table(u64),
    /// With its settings (MSI). The address and the value.
    Settings(u64, u16),
}

/// Gets the controller ready, as "Getting the controller ready" in `docs/spec/usb.md` says. Only
/// this may wait, for up to 7 seconds. With `reset=yes`, it only takes the controller from the
/// firmware, stops it and resets it.
///
/// It also looks at each port, and sets the alarm for the devices that are there already. After
/// that, the program must call [`Usb::handle`] after each signal.
///
/// # Errors
/// How the program must end: [`End::Done`] after `reset=yes`, and all others. The log has the
/// reason already.
pub fn start<H: Hardware, C: RootCalls>(
    root: Root<C>,
    mut hardware: H,
    settings: &Settings,
) -> Result<Usb<H, C>, End> {
    let log = Log::new(settings.number);
    let ready = get_ready(&root, &mut hardware, settings).map_err(|trouble| {
        if trouble.end() == End::Unusable && settings.disks && !settings.reset {
            // Nobody knows what is connected here. `stick-disk` hears of this connection and its end,
            // and so does not wait for this driver.
            let _ = hardware.connect_devices(Service::Disks);
        }
        log.error(&mut hardware, trouble);
        trouble.end()
    })?;
    let Ready {
        controller,
        ram,
        commands,
        events,
    } = ready.ok_or(End::Done)?;
    let frames = FIRST_PLACE..FIRST_CONFIGURATION;
    let places = frames.map(|frame| Place::new(&ram, Frame::new(frame)));
    let ports = controller.all_ports().into_iter();
    let ports = ports.filter(|port| controller.is_usb3(*port));
    let links = Links::new(ports.map(|port| (port, controller.other_half(port))));
    let mut usb = Usb {
        hardware,
        controller,
        places: places.collect(),
        ram,
        log,
        commands,
        command: None,
        events,
        turn: 0,
        next_place: 0,
        devices: Vec::new(),
        count: 0,
        links,
        sticks: Sticks::new(settings.disks),
        looking: None,
        patience: None,
        typing: Typing::new(),
        has_clock: true,
        alarm: None,
        calls: PhantomData,
    };
    if settings.disks {
        usb.begin_looking();
    }
    let result = usb.look_at_all_ports();
    usb.end(result)?;
    // Events can have come already, and their interrupts too.
    usb.handle(Signals::default())?;
    Ok(usb)
}

/// Does everything up to the point where the controller runs. Returns `None` after `reset=yes`.
fn get_ready<H: Hardware>(
    root: &Root<impl RootCalls>,
    hardware: &mut H,
    settings: &Settings,
) -> Result<Option<Ready<H::Page>>, Trouble> {
    let interrupt = settings.interrupt.ok_or(Trouble::NoNumber)?;
    let layout = Layout::find(hardware)?;
    let mut controller = Controller::find(hardware, layout.registers)?;
    if settings.reset {
        controller.take_from_firmware(hardware);
        controller.reset(hardware)?;
        return Ok(None);
    }

    // Step 1: can the driver use it? Until here, it has changed nothing.
    if !controller.has_right_pages()? {
        return Err(Trouble::OtherPages);
    }
    let own = controller.own_pages;
    let own = u16::try_from(own).ok().filter(|_| own <= MOST_OWN);
    let own = own.ok_or(Trouble::ManyPages(controller.own_pages))?;
    let (address, value) = hardware.message(interrupt).map_err(Trouble::NoMessage)?;
    let message = choose_message(hardware, &mut controller, layout, address, value)?;
    let first_own = if settings.disks {
        FIRST_DISK_DATA + DATA_PAGES
    } else {
        FIRST_DISK_DATA
    };
    let ram = Ram::new(root, first_own + own).map_err(Trouble::NoMemory)?;
    let has_long_addresses = controller.has_long_addresses() && !layout.is_short_sighted;
    if !has_long_addresses && !ram.is_low() {
        return Err(Trouble::HighMemory);
    }

    // Steps 2 to 5.
    controller.take_from_firmware(hardware);
    controller.reset(hardware)?;
    let (word, half) = match message {
        Message::Table(entry) => {
            let value = u32::try_from(value).map_err(|_| Trouble::NoMessages)?;
            controller.set_message(entry, address, value);
            (0, 0)
        }
        Message::Settings(address, value) => (address, value),
    };
    hardware
        .switch_on(word, half)
        .map_err(|failure| match failure {
            Failure::Error(NO_MESSAGES) => Trouble::NoMessages,
            failure => Trouble::NotSwitchedOn(failure),
        })?;
    hardware
        .connect_interrupt(interrupt)
        .map_err(Trouble::NoInterrupt)?;
    let commands = Ring::new(&ram, LISTS, COMMAND_RING, COMMANDS);
    let events = Events::new(EVENTS);
    // Table 6-60: the address of the piece, and how many entries it has.
    ram.write_long(LISTS, PIECE_TABLE, ram.address(EVENTS, 0));
    ram.write(LISTS, PIECE_TABLE + 8, Events::SIZE.into());
    if own != 0 {
        for number in 0..own {
            let address = ram.address(Frame::new(first_own + number), 0);
            ram.write_long(LISTS, OWN_LIST + 8 * number, address);
        }
        // The entry 0 of the list of devices leads there (section 4.20).
        ram.write_long(LISTS, 0, ram.address(LISTS, OWN_LIST));
    }
    ram.keep_order();
    let tables = Tables {
        slots: controller.slots.min(PLACES),
        devices: LISTS,
        commands: &commands,
        pieces: (LISTS, PIECE_TABLE),
        events: &events,
    };
    controller.run(hardware, &ram, tables)?;

    // Step 6.
    controller.power_ports(hardware);
    Ok(Some(Ready {
        controller,
        ram,
        commands,
        events,
    }))
}

/// Chooses how the controller sends its interrupt. The table is the better way, because the
/// controller then writes exactly what the kernel wants.
fn choose_message<H: Hardware>(
    hardware: &mut H,
    controller: &mut Controller<H::Page>,
    layout: Layout,
    address: u64,
    value: u64,
) -> Result<Message, Trouble> {
    if let Some(entry) = layout.table {
        match controller.open_message(hardware, entry) {
            Ok(()) => return Ok(Message::Table(entry)),
            Err(trouble) if !layout.has_message => return Err(trouble),
            Err(_) => {}
        }
    }
    let value = u16::try_from(value).ok();
    let value = value.filter(|_| layout.has_message && address != 0);
    value
        .map(|value| Message::Settings(address, value))
        .ok_or(Trouble::NoMessages)
}

impl<H: Hardware, C> Usb<H, C> {
    /// Does everything that can be done now, sets the alarm for the rest, and returns without
    /// waiting for any device. `signals` says why the program was woken. A call without a reason
    /// does no harm.
    ///
    /// # Errors
    /// [`End::Broken`], and the log has the reason already. After that, the program must end.
    pub fn handle(&mut self, signals: Signals) -> Result<(), End> {
        let result = self.go_on(signals);
        self.end(result)
    }

    /// Returns whether something has to happen later, but there is no clock. Then the program must
    /// call [`handle`](Self::handle) again after a while, also without a signal. Each call looks
    /// for a clock.
    #[must_use]
    pub const fn misses_clock(&self) -> bool {
        !self.has_clock
    }

    /// Returns what the driver uses from outside.
    pub const fn hardware(&mut self) -> &mut H {
        &mut self.hardware
    }

    /// Writes the reason for the end to the log, if there is one.
    fn end(&mut self, result: Result<(), Trouble>) -> Result<(), End> {
        result.map_err(|trouble| {
            self.log.error(&mut self.hardware, trouble);
            trouble.end()
        })
    }

    /// Does the same as [`handle`](Self::handle).
    fn go_on(&mut self, signals: Signals) -> Result<(), Trouble> {
        self.controller.check()?;
        if signals.alarm || signals.clock_ended {
            self.alarm = None;
        }
        if signals.clock_ended || !self.has_clock {
            self.look_for_clock();
        }
        self.hear_servers(signals);
        let mut has_found = false;
        let mut is_done = false;
        for _ in 0..ROUNDS {
            if self.read_events()? {
                has_found = true;
            } else if signals.interrupt && !has_found && self.controller.thinks_of_reading() {
                // The driver had read this event before the controller sent the interrupt for it.
                // Now the controller waits for a sign that the driver has finished.
                self.controller.has_read(self.events.address(&self.ram));
                // Another one can have come before that.
                has_found = true;
            } else {
                is_done = true;
            }
            self.advance()?;
            if is_done {
                break;
            }
        }
        let now = self.hardware.now();
        if self.has_clock {
            let held = self.held();
            let next = self.beginning();
            self.typing.repeat(&mut self.hardware, now, next, held);
        }
        self.set_alarm(is_done && !self.has_put_off());
        Ok(())
    }

    /// Reads all events that have come, and returns whether there were any.
    fn read_events(&mut self) -> Result<bool, Trouble> {
        let mut has_found = false;
        // As many as fit at once.
        for _ in 0..Events::SIZE {
            let Some(event) = self.events.next(&self.ram) else {
                break;
            };
            has_found = true;
            self.read_event(event)?;
        }
        if has_found {
            self.controller.has_read(self.events.address(&self.ram));
        }
        Ok(has_found)
    }

    /// Notes what an event says.
    ///
    /// Each address and number in it is compared with what the driver remembers. One that belongs
    /// to nothing is ignored: it can be a late one for a device that is gone.
    fn read_event(&mut self, event: Event) -> Result<(), Trouble> {
        // Tables 6-38, 6-43 and 6-45.
        let [_, _, endpoint, slot] = event.control.to_le_bytes();
        match event.control >> 10 & 0x3f {
            JOB if event.control & HAS_NO_ADDRESS == 0 => {
                self.read_job_event(event, slot, endpoint & 0x1f);
                Ok(())
            }
            COMMAND => self.read_command_event(event, slot),
            PORT => {
                let [_, _, _, port, ..] = event.pointer.to_le_bytes();
                self.look_at_links_later();
                self.look_at_port(port)
            }
            // After the ring was full, nobody knows what is missing.
            CONTROLLER => self.look_at_all_ports(),
            _ => Ok(()),
        }
    }

    /// Reads an event for an endpoint of a device.
    fn read_job_event(&mut self, event: Event, slot: u8, endpoint: u8) {
        let mut places = self.places.iter_mut().enumerate();
        let Some((number, place)) = places.find(|(_, place)| place.slot == slot && slot != 0)
        else {
            return;
        };
        let Some(side) = place.side(endpoint) else {
            return;
        };
        let Some(result) = place.pipe_mut(side).finish(event) else {
            return;
        };
        match side {
            Side::Control => end_request(place, result),
            Side::Reports => self.read_report(number, result),
            Side::Receive | Side::Send => {
                if let Err(fault) = result {
                    self.fail_order(number, fault);
                }
            }
        }
    }

    /// Reads a report, or the error that came instead.
    fn read_report(&mut self, number: usize, result: Result<u32, Fault>) {
        let Some(place) = self.places.get(number) else {
            return;
        };
        let mut devices = self.devices.iter_mut();
        let Some(device) = devices.find(|device| device.place == Some(number)) else {
            return;
        };
        let path = device.path;
        let errors = match &mut device.state {
            State::Keyboard(keyboard) => &mut keyboard.errors,
            State::Hub(hub) => &mut hub.errors,
            _ => return,
        };
        let Ok(length) = result else {
            *errors += 1;
            if *errors >= MOST_ERRORS {
                self.begin_anew(path);
            }
            return;
        };
        *errors = 0;
        match &mut device.state {
            State::Keyboard(keyboard) if length as usize >= REPORT => {
                let mut report = [0; REPORT];
                place.report(&self.ram, &mut report);
                let keys = keyboard.keys.after(report);
                #[cfg(feature = "testing")]
                crash_if_asked(report);
                self.set_keys(path, keys);
            }
            State::Hub(hub) => {
                // Section 11.12.4 of USB 2.0: one bit for each port, and bit 0 for the hub.
                let mut bits = [0; 2];
                let length = (length as usize).min(bits.len());
                place.report(&self.ram, bits.split_at_mut(length).0);
                hub.unseen |= u16::from_le_bytes(bits) & (hub.ports | 1);
            }
            _ => {}
        }
    }

    /// Reads an event about a command.
    fn read_command_event(&mut self, event: Event, slot: u8) -> Result<(), Trouble> {
        let Some(command) = &mut self.command else {
            return Ok(());
        };
        let result = if event.code == code::RING_STOPPED {
            if !command.is_aborted {
                return Ok(());
            }
            // If the controller has not begun with it, it would do that later, with other contents
            // of the RAM that the command names.
            self.commands.cancel_last(&self.ram);
            let command = *command;
            self.command = None;
            if command.is_over {
                return Ok(());
            }
            return self.end_command(command, Err(Fault::Late), 0);
        } else if event.pointer == command.entry && !command.is_over {
            check(event.code)
        } else {
            return Ok(());
        };
        let result = if command.is_aborted {
            // The ring stops behind it, and tells that.
            command.is_over = true;
            result.map_err(|_| Fault::Late)
        } else {
            result
        };
        let command = *command;
        if !command.is_aborted {
            self.command = None;
        }
        self.end_command(command, result, slot)
    }

    /// Notes how a command has ended.
    fn end_command(
        &mut self,
        command: Command,
        result: Result<(), Fault>,
        slot: u8,
    ) -> Result<(), Trouble> {
        let order = command.order;
        let is_wrong = slot == 0
            || slot > self.controller.slots.min(PLACES)
            || self.places.iter().any(|place| place.slot == slot);
        let Some(place) = self.places.get_mut(command.place) else {
            return Ok(());
        };
        match order {
            Order::TakeSlot if result.is_ok() => {
                if is_wrong {
                    return Err(Trouble::WrongSlot(slot));
                }
                place.slot = slot;
            }
            Order::LeaveSlot => {
                match (result, place.usage) {
                    (Ok(()) | Err(Fault::Code(code::NO_SLOT)), _) => {
                        // Section 4.6.4 wants this only now.
                        self.ram.write_long(LISTS, 8 * u16::from(place.slot), 0);
                        place.slot = 0;
                    }
                    // It was given up, so the controller has not refused yet.
                    (Err(Fault::Late), Use::Leaving(attempts)) if attempts + 1 < MOST_ATTEMPTS => {
                        place.usage = Use::Leaving(attempts + 1);
                    }
                    _ => return Err(Trouble::NotForgotten),
                }
                return Ok(());
            }
            Order::SetAddress => {
                if result.is_ok() {
                    place.control.flow = Flow::Idle;
                } else if place.translator.is_some() {
                    // Section 4.6.5 wants the hub to forget this command too.
                    place.control.stand_still(Halt::Stopped);
                }
            }
            Order::AddEndpoints if result.is_ok() => {
                for side in [Side::Reports, Side::Receive, Side::Send] {
                    let pipe = place.pipe_mut(side);
                    if pipe.index != 0 {
                        pipe.flow = Flow::Idle;
                    }
                }
            }
            Order::TakeSlot | Order::SetPacketSize | Order::AddEndpoints => {}
            // If the endpoint does not stop, nobody knows which RAM it still uses. So the
            // controller forgets the whole device next.
            Order::Reset(side) | Order::Stop(side) => {
                if !place.pipe_mut(side).has_stopped(result) {
                    place.give_up_pipe(side);
                }
                return Ok(());
            }
            Order::Renew(side) | Order::Move(side) => {
                place.pipe_mut(side).has_moved();
                place.is_broken |= result.is_err();
                return Ok(());
            }
        }
        // If the device is gone, nobody waits for this any more.
        if place.work == Work::Order(order) {
            place.work = Work::Done(result.map(|()| 0));
        }
        Ok(())
    }

    /// Does everything that can be done now.
    fn advance(&mut self) -> Result<(), Trouble> {
        // Each step is one that only an event or the time makes possible again. So this ends.
        while self.advance_once()? {}
        Ok(())
    }

    /// Looks once at everything, and returns whether something has changed.
    fn advance_once(&mut self) -> Result<bool, Trouble> {
        let now = self.hardware.now();
        let mut has_changed = self.watch_command(now)?;
        has_changed |= self.tend_links(now)?;
        for number in 0..self.places.len() {
            has_changed |= self.tend_place(number, now);
        }
        // Devices can go meanwhile. Then another one is skipped until the next look.
        let mut number = 0;
        while let Some(device) = self.devices.get(number).copied() {
            has_changed |= self.tend_device(device, now)?;
            number += 1;
        }
        for service in Service::ALL {
            has_changed |= self.tend_server(service, now);
        }
        has_changed |= self.tend_looking(now)?;
        has_changed |= self.choose_next();
        has_changed |= self.send_command();
        Ok(has_changed)
    }

    /// Returns whether there is a clock, as far as the driver knows.
    pub(crate) const fn has_clock(&self) -> bool {
        self.has_clock
    }

    /// Returns how many keyboards, hubs and sticks work.
    pub(crate) fn count_in_use(&self) -> usize {
        let devices = self.devices.iter();
        let is_in_use = |device: &&Device| {
            matches!(
                device.state,
                State::Keyboard(_) | State::Hub(_) | State::Stick(_)
            )
        };
        devices.filter(is_in_use).count()
    }

    /// Returns when a time begins that is measured from now on.
    ///
    /// On some computers, [`now`](Hardware::now) stands still while the processor sleeps, and
    /// catches up when the alarm comes. Until then, nobody knows how much of the alarm is over.
    /// So the time begins only with the end of the alarm. Otherwise it could be too short.
    fn beginning(&mut self) -> u64 {
        let now = self.hardware.now();
        let is_running = self.next_time().is_some();
        match &mut self.alarm {
            Some(alarm) if alarm.is_needed && is_running => alarm.end.max(now),
            Some(alarm) => {
                // Nobody would miss it, so the new time gets an alarm of its own.
                alarm.is_needed = false;
                now
            }
            None => now,
        }
    }

    /// Begins a time of so many thousandths of a second.
    pub(crate) fn begin(&mut self, milliseconds: u32) -> Timer {
        Timer::new(self.beginning(), milliseconds)
    }

    /// Returns whether a time is over. Without a clock, none is.
    pub(crate) const fn is_over(&self, timer: Timer, now: u64) -> bool {
        self.has_clock && timer.is_over(now)
    }

    /// Gives up a command that takes too long.
    fn watch_command(&mut self, now: u64) -> Result<bool, Trouble> {
        let Some(command) = self.command else {
            return Ok(false);
        };
        if !self.is_over(command.timer, now) {
            return Ok(false);
        }
        if command.is_aborted {
            return Err(Trouble::Hangs);
        }
        self.controller.abort(self.commands.address(&self.ram));
        let timer = self.begin(ABORT_TIME);
        self.command = Some(Command {
            timer,
            is_aborted: true,
            ..command
        });
        Ok(true)
    }

    /// Does what the endpoints of a device need, apart from commands.
    fn tend_place(&mut self, number: usize, now: u64) -> bool {
        let has_clock = self.has_clock;
        let has_command = self
            .command
            .is_some_and(|command| command.place == number && !command.is_over);
        let Some(place) = self.places.get(number) else {
            return false;
        };
        let has_hub = place.translator.is_some_and(|translator| {
            let hub = self.device(translator.hub);
            hub.is_some_and(|hub| matches!(hub.state, State::Hub(_)))
        });
        let Some(place) = self.places.get_mut(number) else {
            return false;
        };
        if let Flow::Busy(job) = place.control.flow
            && let Some(timer) = job.timer
            && has_clock
            && timer.is_over(now)
        {
            place.control.give_up();
            end_request(place, Err(Fault::Late));
            return true;
        }
        for side in Side::ALL {
            let next = place.next_flow(side);
            let pipe = place.pipe_mut(side);
            if let Some(flow) = next {
                pipe.flow = flow;
                return true;
            }
            if matches!(pipe.flow, Flow::Forget) && !has_hub {
                pipe.has_forgotten();
                return true;
            }
        }
        let is_waiting_for_hub = matches!(place.control.flow, Flow::Forget);
        if place.is_leaving() && place.slot == 0 && !has_command && !is_waiting_for_hub {
            place.usage = Use::Free;
            return true;
        }
        let mut sides = Side::ALL.into_iter();
        let to_resume = sides.find(|side| matches!(place.pipe(*side).flow, Flow::Resume));
        let place = self.places.get_mut(number);
        if let (Some(side), Some(place)) = (to_resume, place)
            && place.usage == Use::Taken
            && place.can_ask()
        {
            // Bit 7 is the direction (section 9.3.4 of USB 2.0). The number for the controller has
            // it in bit 0.
            let index = place.pipe(side).index;
            place.resuming = Some(side);
            let request = Request::clear_halt(index.rotate_right(1));
            if side.is_bulk() {
                self.send_request_of_order(number, request);
            } else {
                self.send_request(number, request);
            }
            return true;
        }
        false
    }

    /// Does what a device needs. Returns whether something has changed.
    fn tend_device(&mut self, device: Device, now: u64) -> Result<bool, Trouble> {
        let path = device.path;
        let is_broken = self.place_of(&device).is_some_and(|place| place.is_broken);
        let is_stuck = self.place_of(&device).is_some_and(|place| place.is_stuck);
        match device.state {
            State::New(timer) if self.is_over(timer, now) => {
                self.change(path, |device| device.state = State::Waiting);
                return Ok(true);
            }
            State::New(_) | State::Waiting | State::Ignored(_) => {
                if device.is_on && path.hub().is_none() {
                    return Ok(self.switch_root_port_off(device, now));
                }
            }
            // It hangs because of a further configuration. The next attempt does not ask for it.
            State::Preparing(preparing) if is_broken && preparing.is_forgiven => {
                self.fail(path, Fault::Stuck);
                return Ok(true);
            }
            State::Preparing(_) | State::Keyboard(_) | State::Hub(_) | State::Stick(_)
                if is_stuck =>
            {
                self.ignore(path, Fault::Stuck);
                return Ok(true);
            }
            State::Preparing(_) if is_broken => {
                self.fail(path, Fault::Stuck);
                return Ok(true);
            }
            State::Preparing(preparing) => return self.prepare(device, preparing, now),
            State::Keyboard(_) | State::Hub(_) | State::Stick(_) if is_broken => {
                self.begin_anew(path);
                return Ok(true);
            }
            State::Keyboard(keyboard) => {
                return Ok(self.wait_for_report(&device, keyboard.endpoint.report_size()));
            }
            State::Stick(_) => {}
            State::Hub(hub) => return Ok(self.tend_hub(device, hub, now)),
        }
        Ok(false)
    }

    /// Switches off the port of the controller where an unused device is. Returns whether something
    /// has changed.
    fn switch_root_port_off(&mut self, device: Device, now: u64) -> bool {
        let (path, port) = (device.path, device.path.root());
        if device.switching.is_none() {
            self.controller.disable_port(port);
        }
        // If the port never goes off, waiting for ever would keep all others from their turn.
        let is_late = |timer| self.is_over(timer, now);
        if !self.controller.is_on(port) || device.switching.is_some_and(is_late) {
            self.note_port_off(path);
            return true;
        }
        if device.switching.is_some() {
            return false;
        }
        // While this time is running, the driver looks every 10 ms.
        let timer = self.begin(PORT_TIME);
        self.change(path, |device| device.switching = Some(timer));
        true
    }

    /// Notes that a port is off, so nobody there answers any more. The controller can forget the
    /// device now.
    pub(crate) fn note_port_off(&mut self, path: Path) {
        self.change(path, |device| {
            device.is_on = false;
            device.switching = None;
        });
        self.move_open_ports(|port| port == path, None);
    }

    /// Lets the places that wait for one of these ports wait for another one, or for none.
    fn move_open_ports(&mut self, is_meant: impl Fn(Path) -> bool, new: Option<Path>) {
        for place in &mut self.places {
            if place.open_port.is_some_and(&is_meant) {
                place.open_port = new;
            }
        }
    }

    /// Asks a device for its next report, if its endpoint has nothing to do.
    pub(crate) fn wait_for_report(&mut self, device: &Device, length: u16) -> bool {
        let place = device.place.and_then(|number| self.places.get_mut(number));
        let Some(place) = place.filter(|place| place.reports.is_idle()) else {
            return false;
        };
        let buffer = place.report_buffer(&self.ram);
        place.reports.wait_for_report(&self.ram, buffer, length);
        self.controller.ring(place.slot, place.reports.index);
        true
    }

    /// Sends a request to the device with this place. Its endpoint 0 is idle.
    pub(crate) fn send_request(&mut self, number: usize, request: Request) {
        let timer = self.begin(COMMAND_TIME);
        self.send_request_until(number, request, timer);
    }

    /// The same, with this time for the answer.
    pub(crate) fn send_request_until(&mut self, number: usize, request: Request, timer: Timer) {
        if let Some(place) = self.places.get(number) {
            let buffer = place.answers(&self.ram);
            self.send_request_to(number, request, buffer, timer);
        }
    }

    /// Returns how many of these bytes of a configuration can come at once. If the Pages for it lie so
    /// that one entry cannot name all of them, those are fewer.
    pub(crate) fn room_for(&self, size: u16) -> u16 {
        let (_, room) = self.ram.run(CONFIGURATIONS, 0, size.into());
        u16::try_from(room).unwrap_or(size)
    }

    /// Asks the device with this place for a configuration. No other device uses the RAM for that.
    pub(crate) fn ask_for_configuration(&mut self, number: usize, request: Request) {
        let buffer = self.ram.address(CONFIGURATIONS, 0);
        let timer = self.begin(COMMAND_TIME);
        self.send_request_to(number, request, buffer, timer);
        if let Some(place) = self.places.get_mut(number) {
            place.has_shared_answer = true;
        }
    }

    /// Sends a request whose answer goes to this address.
    fn send_request_to(&mut self, number: usize, request: Request, buffer: u64, timer: Timer) {
        let Some(place) = self.places.get_mut(number) else {
            return;
        };
        place.has_shared_answer = false;
        place.control.ask(&self.ram, request, buffer, timer);
        if place.resuming.is_none() {
            place.work = Work::Request;
        }
        self.controller.ring(place.slot, place.control.index);
    }

    /// Sends a request that belongs to the order in progress for this place. It has as much time as
    /// every other one, but not more than the order.
    pub(crate) fn send_request_of_order(&mut self, number: usize, request: Request) {
        let timer = self.begin(COMMAND_TIME);
        let order = self.sticks.order_timer(number);
        let order = order.filter(|order| order.end() < timer.end());
        self.send_request_until(number, request, order.unwrap_or(timer));
    }

    /// Gives the controller the next command, if it has none. All places take turns.
    fn send_command(&mut self) -> bool {
        if self.command.is_some() {
            return false;
        }
        let count = self.places.len();
        let numbers = (self.turn..count).chain(0..self.turn);
        let orders = numbers.filter_map(|number| {
            let order = self.places.get(number)?.next_order()?;
            Some((number, order))
        });
        let Some((number, order)) = { orders }.next() else {
            return false;
        };
        self.turn = (number + 1) % count;
        let Some(entry) = self.command_entry(number, order) else {
            return false;
        };
        let timer = self.begin(COMMAND_TIME);
        let [entry] = self.commands.push(&self.ram, [entry]);
        self.controller.ring(0, 0);
        if order == Order::SetAddress
            && let Some(place) = self.places.get_mut(number)
        {
            place.may_have_address = true;
        }
        self.command = Some(Command {
            place: number,
            order,
            entry,
            timer,
            is_aborted: false,
            is_over: false,
        });
        true
    }

    /// Writes down what a command needs, and returns its entry (section 6.4.3).
    fn command_entry(&mut self, number: usize, order: Order) -> Option<[u32; 4]> {
        let input = Input {
            frame: INPUT,
            size: self.controller.context_size(),
        };
        let device = self
            .devices
            .iter()
            .find(|device| device.place == Some(number));
        let place = self.places.get(number)?;
        let to_slot = u32::from(place.slot) << 24;
        let with_input = |kind| entry(self.ram.address(INPUT, 0), 0, kind | to_slot);
        let to_pipe = |side| u32::from(place.pipe(side).index) << 16 | to_slot;
        Some(match order {
            Order::TakeSlot => {
                let ports = self.controller.ports_with(device?.path.root());
                let kind = ports.map_or(0, |ports| ports.slot_type);
                [0, 0, 0, TAKE_SLOT | kind << 16]
            }
            Order::LeaveSlot => [0, 0, 0, LEAVE_SLOT | to_slot],
            Order::SetAddress => {
                let facts = self.facts(device?);
                input.describe_device(&self.ram, place, facts);
                let context = place.clear_context(&self.ram);
                let list_place = 8 * u16::from(place.slot);
                self.ram.write_long(LISTS, list_place, context);
                with_input(SET_ADDRESS)
            }
            Order::SetPacketSize => {
                let facts = self.facts(device?);
                input.describe_packets(&self.ram, place, facts.packet);
                with_input(CHANGE_DEVICE)
            }
            Order::AddEndpoints | Order::Renew(_) => {
                let facts = self.facts(device?);
                let only = match order {
                    Order::Renew(side) => Some(side),
                    _ => None,
                };
                input.describe_endpoints(&self.ram, place, facts, only)?;
                with_input(ADD_ENDPOINT)
            }
            Order::Reset(side) => [0, 0, 0, RESET_ENDPOINT | to_pipe(side)],
            Order::Stop(side) => [0, 0, 0, STOP_ENDPOINT | to_pipe(side)],
            Order::Move(side) => {
                let position = place.pipe(side).ring.position(&self.ram);
                entry(position, 0, MOVE_ENDPOINT | to_pipe(side))
            }
        })
    }

    /// Looks at a port of the controller, if that has said which protocol it speaks.
    pub(crate) fn look_at_port(&mut self, port: u8) -> Result<(), Trouble> {
        if self.controller.ports_with(port).is_some() {
            let look = self.controller.look(port)?;
            if look.has_new_power {
                self.look_anew();
            }
            if !self.see_link(port, &look) {
                self.see(Path::new(port), look);
            }
        }
        Ok(())
    }

    /// Looks at all ports of the controller.
    pub(crate) fn look_at_all_ports(&mut self) -> Result<(), Trouble> {
        self.look_at_links_later();
        for port in self.controller.all_ports() {
            self.look_at_port(port)?;
        }
        Ok(())
    }

    /// Notes how a port is, of the controller or of a hub.
    pub(crate) fn see(&mut self, path: Path, look: Look) {
        if look.has_changed || !look.is_connected {
            // It can come back at once, also at the other half of its port.
            if self.is_open_behind(path) {
                self.look_anew();
            }
            self.forget(path);
        }
        if !look.is_connected {
            return;
        }
        let Some(device) = self.device(path) else {
            let order = self.next_order();
            let timer = self.begin(STAY_TIME);
            let is_usb3 = self.controller.is_usb3(path.root());
            self.devices.push(Device {
                path,
                order,
                failures: 0,
                state: State::New(timer),
                place: None,
                speed: Speed::Full,
                names: Names::default(),
                is_on: look.is_enabled && !is_usb3,
                switching: None,
                is_fresh: true,
                is_known: false,
                server_ends: 0,
                skips_disks: false,
                doubt: Some(Doubt::Silent),
                skips_rest: false,
            });
            return;
        };
        let state = device.state;
        let is_used = matches!(
            state,
            State::Preparing(_) | State::Keyboard(_) | State::Hub(_) | State::Stick(_)
        );
        if look.is_enabled && !is_used && !self.controller.is_usb3(path.root()) {
            self.change(path, |device| device.is_on = true);
        }
        match state {
            State::Preparing(preparing) => self.see_prepared(path, preparing, look),
            // The port has switched itself off after an error (section 4.19.1.1.6, and section
            // 11.8.1 of USB 2.0).
            State::Keyboard(_) | State::Hub(_) | State::Stick(_) if !look.is_enabled => {
                self.begin_anew(path)
            }
            _ => {}
        }
    }

    /// Returns the number for a device that goes to the end of the row.
    fn next_order(&mut self) -> u64 {
        self.count += 1;
        self.count
    }

    /// Returns the device at a port.
    pub(crate) fn device(&self, path: Path) -> Option<&Device> {
        self.devices.iter().find(|device| device.path == path)
    }

    /// Changes the device at a port, if there is one.
    pub(crate) fn change(&mut self, path: Path, change: impl FnOnce(&mut Device)) {
        let mut devices = self.devices.iter_mut();
        if let Some(device) = devices.find(|device| device.path == path) {
            change(device);
        }
    }

    /// Returns the place of a device.
    pub(crate) fn place_of(&self, device: &Device) -> Option<&Place> {
        device.place.and_then(|number| self.places.get(number))
    }

    /// Takes the place from a device. The controller forgets the device as soon as its port is off.
    fn leave_place(&mut self, path: Path) {
        let mut number = None;
        let mut is_on = false;
        self.change(path, |device| {
            number = device.place.take();
            is_on = device.is_on;
        });
        if let Some(place) = number.and_then(|number| self.places.get_mut(number)) {
            place.leave(is_on.then_some(path));
        }
    }

    /// Forgets a device that was pulled out, and all behind it.
    pub(crate) fn forget(&mut self, path: Path) {
        self.drop_devices(path);
        // Nobody is there who could answer.
        self.move_open_ports(|port| port.is_at_or_behind(path), None);
    }

    /// Takes a device and all behind it from the list.
    fn drop_devices(&mut self, path: Path) {
        while let Some(device) = self.last_behind(path) {
            self.let_go(device.path);
            self.part_with(device.path);
            self.leave_place(device.path);
            self.devices.retain(|other| other.path != device.path);
            if device.names.can_be_hub() && !self.controller.is_usb3(device.path.root()) {
                self.switch_lone_links_on();
            }
            if device.is_known {
                self.write(device.path, false, format_args!("gone"));
            }
        }
    }

    /// Returns a device that is here or behind, and behind which there is none.
    fn last_behind(&self, path: Path) -> Option<Device> {
        let devices = self.devices.iter();
        let devices = devices.filter(|device| device.path.is_at_or_behind(path));
        devices.max_by_key(|device| device.path.route()).copied()
    }

    /// Lets go of all keys of a keyboard.
    fn let_go(&mut self, path: Path) {
        self.set_keys(path, Keys::default());
    }

    /// Begins with a device that did work as if it were new. It goes to the end of the row.
    pub(crate) fn begin_anew(&mut self, path: Path) {
        self.stop_using(path);
        self.change(path, |device| {
            device.failures = 0;
            // It must be offered once more. If it fails before that, nobody knows any more what is
            // on it.
            if let State::Stick(_) = device.state {
                device.doubt = Some(Doubt::Stick);
            }
        });
        self.put_away(path, State::Waiting);
    }

    /// Ignores a device until somebody pulls it out, and says why.
    fn ignore(&mut self, path: Path, fault: Fault) {
        self.stop_using(path);
        self.put_away(path, State::Ignored(false));
        self.change(path, |device| device.is_known = false);
        let text = format_args!("the device does not work: {fault}");
        self.write(path, true, text);
    }

    /// Ends all that others do with a device, and forgets what is behind it.
    ///
    /// If it is a hub, whatever is behind it is still there and hears everything, until the port of
    /// the hub itself is off. Nobody can switch off the ports behind it one by one any more.
    fn stop_using(&mut self, path: Path) {
        for port in 1..=LAST_PORT {
            if let Some(path) = path.behind(port) {
                self.drop_devices(path);
            }
        }
        let is_on = self.device(path).is_some_and(|device| device.is_on);
        let is_behind = |port: Path| port != path && port.is_at_or_behind(path);
        self.move_open_ports(is_behind, is_on.then_some(path));
        self.let_go(path);
        self.part_with(path);
    }

    /// Ends an attempt that has failed. After too many, the device is ignored.
    pub(crate) fn fail(&mut self, path: Path, fault: Fault) {
        let mut failures = 0;
        self.change(path, |device| {
            // An error at a further configuration does not count, whatever comes of it. And whatever
            // fails after them may have failed because of them, so the next attempt leaves them out.
            let is_forgiven = if let State::Preparing(preparing) = device.state {
                device.skips_rest |= preparing.first.is_some();
                preparing.is_forgiven || preparing.step.is_further()
            } else {
                false
            };
            device.failures += u8::from(!is_forgiven);
            failures = device.failures;
        });
        if failures < MOST_FAILURES {
            self.put_away(path, State::Waiting);
        } else {
            self.ignore(path, fault);
        }
    }

    /// Takes the place from a device, and gives it another state, at the end of the row.
    pub(crate) fn put_away(&mut self, path: Path, state: State) {
        self.leave_place(path);
        let order = self.next_order();
        self.change(path, |device| {
            device.state = state;
            device.order = order;
        });
    }

    /// Writes a line about a device to the log.
    pub(crate) fn write(&mut self, path: Path, is_warning: bool, text: fmt::Arguments<'_>) {
        // Too many lines are left out, and that is right.
        let _ = self.log.device(&mut self.hardware, is_warning, path, text);
    }

    /// Returns the bits of all modifiers that are held down on any keyboard.
    fn held(&self) -> u8 {
        self.devices.iter().fold(0, |held, device| {
            held | match device.state {
                State::Keyboard(keyboard) => keyboard.keys.modifiers,
                _ => 0,
            }
        })
    }

    /// Tells the keyboard server what has changed on a keyboard. Does nothing if the device is
    /// none.
    fn set_keys(&mut self, path: Path, new: Keys) {
        let Some(State::Keyboard(old)) = self.device(path).map(|device| device.state) else {
            return;
        };
        for change in old.keys.changes(new) {
            let bit = modifier_bit(change.usage);
            self.change_keys(path, |keys| {
                if change.is_down {
                    keys.modifiers |= bit;
                } else {
                    keys.modifiers &= !bit;
                }
            });
            let held = self.held();
            if change.is_down {
                self.typing.end_repetition();
            }
            let start = self.beginning();
            self.typing
                .tell(&mut self.hardware, path, change, start, held);
        }
        self.change_keys(path, |keys| *keys = new);
    }

    /// Changes which keys of a keyboard are held down.
    fn change_keys(&mut self, path: Path, change: impl FnOnce(&mut Keys)) {
        self.change(path, |device| {
            if let State::Keyboard(keyboard) = &mut device.state {
                change(&mut keyboard.keys);
            }
        });
    }

    /// Calls this for each time that is running.
    fn each_timer(&mut self, mut change: impl FnMut(&mut Timer)) {
        for device in &mut self.devices {
            if let Some(timer) = &mut device.switching {
                change(timer);
            }
            match &mut device.state {
                State::New(timer) => change(timer),
                State::Preparing(preparing) => {
                    change(&mut preparing.timer);
                    if let Some(timer) = preparing.step.timer() {
                        change(timer);
                    }
                }
                State::Hub(hub) => {
                    if let Some(timer) = &mut hub.power_timer {
                        change(timer);
                    }
                }
                _ => {}
            }
        }
        for place in &mut self.places {
            if let Flow::Busy(job) = &mut place.control.flow
                && let Some(timer) = &mut job.timer
            {
                change(timer);
            }
        }
        if let Some(command) = &mut self.command {
            change(&mut command.timer);
        }
        if let Some(timer) = self.typing.timer() {
            change(timer);
        }
        for timer in self.sticks.order_timers_mut() {
            change(timer);
        }
        if let Some(Looking::Power(timer)) = &mut self.looking {
            change(timer);
        }
    }

    /// Calls this for each time after which the driver only looks at something. Nobody waits for
    /// that, so these times have no alarm of their own while another one is running.
    fn each_quiet_timer(&mut self, mut change: impl FnMut(&mut Timer)) {
        for timer in self.links.timers_mut() {
            change(timer);
        }
        if let Some(timer) = &mut self.patience {
            change(timer);
        }
        if let Some(timer) = &mut self.sticks.devices.retry {
            change(timer);
        }
    }

    /// Returns when the next time is over.
    fn next_time(&mut self) -> Option<u64> {
        let mut next: Option<u64> = None;
        self.each_timer(|timer| {
            let end = timer.end();
            next = Some(next.map_or(end, |next| next.min(end)));
        });
        next
    }

    /// Tries to use the clock that runs now. If there is one, everything gets its full time again,
    /// because the old one could have ended long ago.
    fn look_for_clock(&mut self) {
        let now = self.hardware.now();
        self.each_timer(|timer| timer.restart(now));
        self.each_quiet_timer(|timer| timer.restart(now));
        self.has_clock = true;
        self.alarm = None;
        self.set_alarm(true);
    }

    /// Sets the alarm for the time that is over next, unless one comes early enough anyway.
    /// `is_done` is `false` if there can be more events. Then it comes at once.
    ///
    /// **While a time is running, the alarm is short, and nothing replaces it** as long as it comes
    /// early enough. On a computer whose counter stands still, all time since the last alarm would
    /// be lost otherwise, and whoever types would stop all other times.
    fn set_alarm(&mut self, is_done: bool) {
        let now = self.hardware.now();
        let after = |time: u32| now.saturating_add(u64::from(time) * 1_000);
        let next = if is_done { self.next_time() } else { Some(now) };
        let is_needed = next.is_some();
        // A broken controller need not interrupt, so the driver looks at it from time to time. And
        // a device that waits for its turn gets none without a clock, so the driver must notice
        // that there is none.
        let mut devices = self.devices.iter();
        let is_watching = devices.any(|device| {
            matches!(
                device.state,
                State::Keyboard(_) | State::Hub(_) | State::Stick(_) | State::Waiting
            )
        });
        let mut look = is_watching.then(|| after(WATCH_TIME));
        self.each_quiet_timer(|timer| {
            let end = timer.end();
            look = Some(look.map_or(end, |look| look.min(end)));
        });
        let next = match (next, look) {
            (Some(next), _) => next.min(after(STEP)),
            (None, Some(look)) => look,
            (None, None) => {
                // Nothing needs a clock.
                self.has_clock = true;
                if let Some(alarm) = &mut self.alarm {
                    alarm.is_needed = false;
                }
                return;
            }
        };
        if !self.has_clock {
            return;
        }
        if let Some(alarm) = &mut self.alarm
            && alarm.end <= next
            && (alarm.is_needed || !is_needed)
        {
            alarm.is_needed = is_needed;
            return;
        }
        // An alarm that comes a moment too early would only be followed by another one.
        let time = next.saturating_sub(now).div_ceil(1_000).max(1);
        let time = u32::try_from(time).unwrap_or(u32::MAX);
        self.has_clock = self.hardware.set_alarm(time);
        self.alarm = self.has_clock.then(|| Alarm {
            end: after(time),
            is_needed,
        });
    }

    /// Chooses the next device to get ready, if none is.
    fn choose_next(&mut self) -> bool {
        if self.count_in_use() < MOST_IN_USE {
            for device in &mut self.devices {
                if let State::Ignored(true) = device.state {
                    device.state = State::Waiting;
                    device.failures = 0;
                }
            }
        }
        // Only one device may be in between, or on without being used: two of them could hear the
        // same request.
        let is_in_the_way = |device: &Device| match device.state {
            State::Preparing(_) => true,
            State::Keyboard(_) | State::Hub(_) | State::Stick(_) => false,
            _ => device.is_on,
        };
        // The device for which this command was can be gone. Then the next one would get the address
        // in its place.
        let is_addressing = self
            .command
            .is_some_and(|command| command.order == Order::SetAddress && !command.is_over);
        // A place whose device is not forgotten yet is worth waiting for. Otherwise the attempt could
        // fail because the controller has no room.
        let used = self.places.iter().filter(|place| place.usage != Use::Free);
        let is_full = used.count() >= usize::from(self.controller.slots.min(PLACES));
        let has_place = self.places.iter().any(|place| place.usage == Use::Free)
            && !(is_full && self.places.iter().any(Place::is_leaving));
        // The last device can have been too slow with a configuration, and still write it. Its
        // commands go first today, so this is only a second lock.
        let is_read = self.places.iter().any(Place::uses_shared_answer);
        let is_blocked = !has_place || is_addressing || is_read;
        if !self.has_clock || is_blocked || self.devices.iter().any(is_in_the_way) {
            return false;
        }
        let waiting = self.devices.iter_mut();
        let waiting = waiting.filter(|device| matches!(device.state, State::Waiting));
        let Some(device) = waiting.min_by_key(|device| device.order) else {
            return false;
        };
        let path = device.path;
        let timer = self.begin(ATTEMPT_TIME);
        self.change(path, |device| {
            device.state = State::Preparing(Preparing::new(timer));
        });
        true
    }
}

/// Notes that a request is over.
fn end_request(place: &mut Place, result: Result<u32, Fault>) {
    if let Some(side) = place.resuming.take() {
        let pipe = place.pipe_mut(side);
        pipe.flow = Flow::Still;
        match result {
            // The server for sticks hears of it.
            Err(fault) if side.is_bulk() => pipe.clearing = Clearing::Failed(fault),
            // If a keyboard or a hub has refused, the next report fails too, and that counts.
            _ => pipe.progress.is_resumed = true,
        }
    } else if place.work == Work::Request {
        place.work = Work::Done(result);
    }
}

/// Panics if Ctrl, Alt, Shift and F12 are held down together. So a test of the whole system can
/// see what `init` does then.
#[cfg(feature = "testing")]
#[expect(clippy::panic, reason = "the test asks for a crash")]
fn crash_if_asked(report: [u8; REPORT]) {
    /// The left and the right one of each of the three keys.
    const BITS: [u8; 3] = [0x11, 0x22, 0x44];
    /// The key F12.
    const F12: u8 = 0x45;
    let [bits, _, keys @ ..] = report;
    if BITS.iter().all(|both| bits & both != 0) && keys.contains(&F12) {
        panic!("somebody has pressed Ctrl, Alt, Shift and F12");
    }
}
