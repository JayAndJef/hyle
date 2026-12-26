//! The server for PCI Express, as `docs/spec/pci.md` specifies it: it finds the devices, and
//! decides which program may use each one.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call |
//! | `src/area.rs` | The trait [`Area`], through which it reaches the settings of the devices |
//! | `src/function.rs` | What the settings of one device mean, and switching it on and off |
//! | `src/search.rs` | The search for all devices at the start |
//! | `src/settings.rs` | The words of the start page |
//! | `src/bin/server.rs` | The program around the server, with the real area |
//! | `tests/server.rs` | Its tests, for any system |
//!
//! **What is mapped:** during the search, the settings of one bus. After that, those of the
//! devices that are handed over, one Page for each. So nothing can go wrong any more when a
//! device must be switched off because its driver has ended. For everything else, the server
//! maps the Page of the device for the length of one request.
//!
//! **Bridges** are all devices that call themselves one: by their class, or by the layout of
//! their settings. That includes those to the processor and to old kinds of buses, which have
//! no bus of their own to search. Without them the computer does not work, so nobody gets one.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod area;
mod function;
mod search;
mod settings;

pub use area::{Area, Registers};
pub use search::{Buses, Problem};
pub use settings::{Mistake, Settings};

use alloc::vec::Vec;

use abi::SlotName;
use protocol::pci::{Answer, MAX_HANDED_OVER, Place, Request, VERSION};
use protocol::{Error, Failure, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Outcome, Server};

use function::Function;
use search::Found;

/// A device that belongs to a driver.
#[derive(Debug)]
struct HandedOver<R> {
    /// Where it is.
    place: Place,
    /// The driver. It stays here after its end, until `init` takes the device back.
    program: ProgramNumber,
    /// Its settings, which stay reachable for as long.
    settings: R,
}

/// The server. `A` is the area with the settings, and `C` the kernel, or their stand-ins in a
/// test.
///
/// # Examples
/// A computer without an area for the settings has no devices.
/// ```
/// use pci::{Area, PciServer, Registers};
/// use protocol::pci::{Answer, Place, Request, Width};
/// use runtime::root::Root;
/// use runtime::stand_in::StandIn;
///
/// struct Nothing;
/// impl Registers for Nothing {
///     fn read(&self, _: u32, _: Width) -> u32 { u32::MAX }
///     fn write(&self, _: u32, _: Width, _: u32) {}
/// }
/// impl Area for Nothing {
///     type Registers = Nothing;
///     fn open(&mut self, _: Place, _: u16) -> Option<Nothing> { None }
///     fn close(&mut self, _: Nothing) {}
///     fn wait(&mut self) {}
/// }
///
/// let root = StandIn::root();
/// let notification = root.notification();
/// let root = Root::with_calls(root.client(7));
/// let server = PciServer::new(root, notification, Nothing, None, |problem| panic!("{problem}"))?;
/// let server = StandIn::new(server);
/// let answer = server.client(1).ask(Request::NextDevice { from: Place(0) });
/// assert_eq!(answer, Ok(Answer::NextDevice(None)));
/// # Ok::<(), protocol::Failure>(())
/// ```
#[derive(Debug)]
pub struct PciServer<A: Area, C = SystemCalls> {
    /// The way to the settings.
    area: A,
    /// All devices, sorted by their places.
    devices: Vec<Found>,
    /// Those that belong to a driver. No two have the same place or program.
    handed_over: [Option<HandedOver<A::Registers>>; MAX_HANDED_OVER],
    /// The drivers that have asked for something, so that the server hears when they end. Each
    /// one has a device, so there is always a place.
    drivers: Clients<(), MAX_HANDED_OVER, C>,
}

impl<A: Area, C: RootCalls> PciServer<A, C> {
    /// Searches all `buses`. Without them, there are no devices. The root program signals
    /// `notification` when a driver ends. `report` hears why devices may be missing.
    ///
    /// # Errors
    /// As for [`Root::listen`].
    pub fn new(
        root: Root<C>,
        notification: SlotName,
        mut area: A,
        buses: Option<Buses>,
        report: impl FnMut(Problem),
    ) -> Result<Self, Failure> {
        let drivers = Clients::new(root, notification)?;
        let devices = buses.map_or(Vec::new(), |buses| search::search(&mut area, buses, report));
        Ok(Self {
            area,
            devices,
            handed_over: [const { None }; MAX_HANDED_OVER],
            drivers,
        })
    }

    /// Returns how many devices there are, with all bridges.
    #[must_use]
    pub fn count(&self) -> usize {
        self.devices.len()
    }

    /// Returns the first device from this place on.
    fn next(&self, from: Place) -> Option<&Found> {
        let index = self
            .devices
            .partition_point(|found| found.device.place < from);
        self.devices.get(index)
    }

    /// Returns whether a device is a bridge.
    ///
    /// # Errors
    /// [`Error::NotFound`] if there is no device at this place.
    fn is_bridge(&self, place: Place) -> Result<bool, Error> {
        let found = self.next(place);
        let found = found.filter(|found| found.device.place == place);
        found.map(|found| found.is_bridge).ok_or(Error::NotFound)
    }

    /// Checks that there is a device which somebody could use.
    ///
    /// # Errors
    /// In this order: [`Error::NotFound`] and, for a bridge, [`Error::NotAllowed`].
    fn check(&self, place: Place) -> Result<(), Error> {
        if self.is_bridge(place)? {
            Err(Error::NotAllowed)
        } else {
            Ok(())
        }
    }

    /// Returns whether `init` has given this device to somebody, and not taken it back.
    fn is_handed_over(&self, place: Place) -> bool {
        let mut all = self.handed_over.iter().flatten();
        all.any(|device| device.place == place)
    }

    /// Finds an area of a device.
    fn area(&mut self, place: Place, number: u8) -> Result<Answer, Error> {
        let is_bridge = self.is_bridge(place)?;
        if self.is_handed_over(place) {
            return Err(Error::AlreadyExists);
        }
        if is_bridge {
            return Err(Error::NotAllowed);
        }
        let settings = self.area.open(place, 1).ok_or(Error::LimitReached)?;
        let (address, size) = Function::first(&settings).area(number);
        self.area.close(settings);
        Ok(Answer::Area { address, size })
    }

    /// Gives a device to a driver.
    fn hand_over(&mut self, place: Place, program: ProgramNumber) -> Result<Answer, Error> {
        self.check(place)?;
        let mut all = self.handed_over.iter().flatten();
        if all.any(|device| device.place == place || device.program == program) {
            return Err(Error::AlreadyExists);
        }
        let free = self.handed_over.iter_mut().find(|entry| entry.is_none());
        let free = free.ok_or(Error::LimitReached)?;
        let settings = self.area.open(place, 1).ok_or(Error::LimitReached)?;
        let function = Function::first(&settings);
        function.switch_off();
        function.let_registers_answer();
        *free = Some(HandedOver {
            place,
            program,
            settings,
        });
        Ok(Answer::HandOver)
    }

    /// Takes a device from its driver, and waits until it is quiet.
    fn take_back(&mut self, place: Place) -> Result<Answer, Error> {
        self.check(place)?;
        let mut all = self.handed_over.iter_mut();
        let entry = all.find(|entry| entry.as_ref().is_some_and(|device| device.place == place));
        let settings = match entry.and_then(Option::take) {
            Some(device) => {
                // It hears nothing of this program any more, which need not have ended.
                self.drivers.forget(device.program);
                device.settings
            }
            None => self.area.open(place, 1).ok_or(Error::LimitReached)?,
        };
        let function = Function::first(&settings);
        function.switch_off();
        function.wait_until_quiet(|| self.area.wait());
        self.area.close(settings);
        Ok(Answer::TakeBack)
    }

    /// Returns the device of a driver.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if this program has none, and [`Error::Gone`] if it has ended
    /// already. Nobody would switch the device off again then.
    fn device_of(&mut self, program: ProgramNumber) -> Result<Function<'_, A::Registers>, Error> {
        let mut all = self.handed_over.iter().flatten();
        let device = all.find(|device| device.program == program);
        let device = device.ok_or(Error::NotAllowed)?;
        self.drivers.find_or_add(program)?;
        Ok(Function::first(&device.settings))
    }
}

impl<A: Area, C: RootCalls> Server for PciServer<A, C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        let is_for_init = matches!(
            request,
            Request::NextDevice { .. }
                | Request::Area { .. }
                | Request::HandOver { .. }
                | Request::TakeBack { .. }
        );
        if is_for_init && client != ProgramNumber::INIT {
            return Err(Error::NotAllowed);
        }
        let answer = match request {
            Request::Describe => Answer::Describe { version: VERSION },
            Request::NextDevice { from } => {
                Answer::NextDevice(self.next(from).map(|found| found.device))
            }
            Request::Area { place, number } => self.area(place, number)?,
            Request::HandOver { place, program } => self.hand_over(place, program)?,
            Request::TakeBack { place } => self.take_back(place)?,
            Request::ReadSetting(setting) => Answer::ReadSetting {
                value: self.device_of(client)?.read(setting),
            },
            Request::SwitchOn { address, value } => {
                let device = self.device_of(client)?;
                if address == 0 {
                    device.switch_on()?;
                } else {
                    device.switch_on_with(address, value)?;
                }
                Answer::SwitchOn
            }
        };
        Ok(Outcome::Answer(answer))
    }

    fn signal(&mut self, _bits: u64, _context: &mut Context<'_, Request>) {
        let handed_over = &self.handed_over;
        self.drivers.forget_ended(|program, ()| {
            let mut all = handed_over.iter().flatten();
            if let Some(device) = all.find(|device| device.program == program) {
                Function::first(&device.settings).switch_off();
            }
        });
    }
}
