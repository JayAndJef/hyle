//! Protocol 2: programs, services, and news about ended programs.

use core::num::NonZeroU64;

use abi::SlotName;
use protocol::memory::{Access, Address, DeviceRange, Limit, PAGE_SIZE, Pages, Range};
use protocol::programs::{
    Amount, Answer, ClockRate, Ending, FillRange, Interrupt, KERNEL_TEXT_PIECE, MAX_FILL_PAGES,
    MessageInterrupt, ObjectKind, Overview, PciArea, Permission, PortRange, PowerOff, Priority,
    ProgramNote, Request, Screen, SourceAddress, StartAddress, TimeNote,
};
use protocol::{Argument, Error, Failure, Name, ProgramNumber, pci};

use super::memory::in_64_bits;
use super::{Root, RootCalls, pieces};
use crate::client::Connection;
use crate::kernel;
use crate::slots::FreeSlots;

/// An answer to another request than the one that was sent. Decoding never lets one through.
pub(super) const OTHER_ANSWER: Failure = Failure::Malformed;

/// Why a new program is not [marked](Root::mark_untrusted) as untrusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkError {
    /// The kernel cannot protect others from untrusted programs on this processor.
    NoProtection,
    /// The root program has refused for another reason.
    Failed(Failure),
}

impl From<Failure> for MarkError {
    fn from(failure: Failure) -> Self {
        Self::Failed(failure)
    }
}

impl Root {
    /// Ends this program. Its creator gets `code`, and 0 means success.
    ///
    /// # Examples
    /// ```no_run
    /// runtime::root::Root::new().exit(0);
    /// ```
    pub fn exit(&self, code: u64) -> ! {
        let _ = self.connection.ask(&Request::Exit { code });
        // Only a program that has deleted its capability for the root program comes here. The
        // instruction ends it all the same.
        kernel::crash()
    }
}

impl<C: RootCalls> Root<C> {
    /// Makes a new program, which has memory for itself but does not run. [`load`](Self::load)
    /// also puts a file into it.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if the priority is above that of this program.
    /// - [`Error::NotFound`] if `avx512` is set, and the computer does not have it.
    /// - [`Error::LimitReached`] if the root program has no room for another program, or if
    ///   this program has less left of its own limit. The whole `limit` counts for it from now
    ///   on, as [`usage`](Self::usage) says.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM.
    ///
    /// # Examples
    /// ```no_run
    /// use protocol::memory::{Access, Address, Limit};
    /// use protocol::programs::{Ending, Priority, StartAddress};
    /// use runtime::root::Root;
    ///
    /// #[repr(align(4096))]
    /// struct Page([u8; 4096]);
    /// // `ud2`, an instruction that is always a fault, and zeros.
    /// let mut code = Page([0; 4096]);
    /// code.0[..2].copy_from_slice(&[0x0f, 0x0b]);
    ///
    /// let root = Root::new();
    /// let limit = Limit::new(100).unwrap();
    /// let program = root.create(limit, Priority::new(5).unwrap(), false)?;
    /// let address = Address::new(0x40_0000).unwrap();
    /// root.fill(program, address, &code.0, Access::ReadExecute)?;
    /// root.begin(program, StartAddress::new(0x40_0000).unwrap(), 0)?;
    ///
    /// let Ending::Crashed(crash) = root.wait(program)? else { panic!() };
    /// assert_eq!((crash.fault(), crash.instruction()), (6, 0x40_0000));
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn create(
        &self,
        limit: Limit,
        priority: Priority,
        avx512: bool,
    ) -> Result<ProgramNumber, Failure> {
        let request = Request::Create {
            limit,
            priority,
            avx512,
        };
        match self.connection.ask(&request)? {
            Answer::Create { program } => Ok(program),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Copies whole Pages into a new program, from `address` on. `source` starts at a
    /// multiple of 4,096.
    ///
    /// More than 64 Pages take several requests. If one of them fails, those before it stay,
    /// because no request undoes them. [`stop`](Self::stop) the program then.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::InvalidArgument`] with [`Argument::Word2`] if the range would end too high,
    ///   with [`Argument::Word3`] if `source` starts at another address, and with
    ///   [`Argument::Word4`] if it is empty or does not consist of whole Pages.
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more.
    /// - [`Error::AlreadyExists`] if something in the range is in use.
    /// - [`Error::LimitReached`] if the new program would have more than its limit, or more
    ///   than 128 ranges.
    /// - [`Error::OutOfMemory`] if there is not enough free RAM.
    ///
    /// # Examples
    /// See [`create`](Self::create).
    pub fn fill(
        &self,
        program: ProgramNumber,
        address: Address,
        source: &[u8],
        access: Access,
    ) -> Result<(), Failure> {
        let wrong = |argument| Failure::Error(Error::InvalidArgument(argument));
        let size = in_64_bits(source.len());
        let end = address.get().checked_add(size);
        if end.is_none_or(|end| end > protocol::memory::MAP_END) {
            return Err(wrong(Argument::Word2));
        }
        if size == 0 || !size.is_multiple_of(PAGE_SIZE) {
            return Err(wrong(Argument::Word4));
        }
        for (first, count) in pieces(size / PAGE_SIZE, MAX_FILL_PAGES) {
            // Neither sum overflows, because all of it lies in `source`.
            let bytes = usize::try_from(first * PAGE_SIZE).ok().and_then(|from| {
                let length = usize::try_from(count * PAGE_SIZE).ok()?;
                source.get(from..from.checked_add(length)?)
            });
            let bytes = bytes.ok_or(wrong(Argument::Word4))?;
            let target = Address::new(address.get().saturating_add(first * PAGE_SIZE))
                .and_then(|address| Range::new(address, Pages::new(count)?))
                .and_then(FillRange::new)
                .ok_or(wrong(Argument::Word2))?;
            let source =
                SourceAddress::new(self.calls.source(bytes)).ok_or(wrong(Argument::Word3))?;
            let request = Request::Fill {
                program: program.get(),
                target,
                source,
                access,
            };
            self.done(&request)?;
        }
        Ok(())
    }

    /// Lets a new program connect to a service, offer it, or both.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more, or if this program may not do
    ///   it itself.
    /// - [`Error::LimitReached`] if the new program has 16 names already.
    ///
    /// # Examples
    /// ```no_run
    /// # use protocol::ProgramNumber;
    /// use protocol::Name;
    /// use protocol::programs::Permission;
    /// use runtime::root::Root;
    ///
    /// # let new_program = ProgramNumber::new(2).unwrap();
    /// let echo = Name::new("echo").unwrap();
    /// Root::new().allow(new_program, Permission::Connect, echo)?;
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn allow(
        &self,
        program: ProgramNumber,
        permission: Permission,
        name: Name,
    ) -> Result<(), Failure> {
        self.done(&Request::Allow {
            program: Some(program),
            permission,
            name,
        })
    }

    /// Starts a new program. Its register `rdi` holds `argument`.
    ///
    /// # Errors
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more, or is a copy that is not
    ///   complete.
    ///
    /// # Examples
    /// See [`create`](Self::create).
    pub fn begin(
        &self,
        program: ProgramNumber,
        start: StartAddress,
        argument: u64,
    ) -> Result<(), Failure> {
        self.done(&Request::Begin {
            program: program.get(),
            start,
            argument,
        })
    }

    /// Ends a program, with all that it has created, and so on. They can still be ending when
    /// this returns. The result stays until [`wait`](Self::wait) returns it. If the program has
    /// ended before, nothing changes.
    ///
    /// # Errors
    /// [`Error::NotFound`] if this program has not created the other one.
    ///
    /// # Examples
    /// ```no_run
    /// # use protocol::ProgramNumber;
    /// use protocol::programs::Ending;
    /// use runtime::root::Root;
    ///
    /// # let program = ProgramNumber::new(2).unwrap();
    /// let root = Root::new();
    /// root.stop(program)?;
    /// assert_eq!(root.wait(program)?, Ending::Stopped);
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn stop(&self, program: ProgramNumber) -> Result<(), Failure> {
        self.done(&Request::Stop {
            program: program.get(),
        })
    }

    /// Waits until a program has ended, with all that it has created, and returns how. Its
    /// number names nothing any more.
    ///
    /// **Waits**, so a server must not use it.
    ///
    /// # Errors
    /// - [`Error::NotFound`] if this program has not created the other one, or has its result
    ///   already.
    /// - [`Error::NotAllowed`] if that one is still new, so that it would never end.
    ///
    /// # Examples
    /// See [`create`](Self::create).
    pub fn wait(&self, program: ProgramNumber) -> Result<Ending, Failure> {
        self.wait_for(NonZeroU64::new(program.get()))
            .map(|(_, ending)| ending)
    }

    /// Does the same for the program that ends first, of all that this one has created.
    ///
    /// **Waits**, so a server must not use it.
    ///
    /// # Errors
    /// [`Error::NotFound`] if there is none that runs or has ended.
    ///
    /// # Examples
    /// ```no_run
    /// use protocol::{Error, Failure};
    /// use runtime::root::Root;
    ///
    /// // Waits for all of them.
    /// let last = loop {
    ///     match Root::new().wait_for_any() {
    ///         Ok((program, ending)) => runtime::println!("{program:?}: {ending:?}"),
    ///         Err(failure) => break failure,
    ///     }
    /// };
    /// assert_eq!(last, Failure::Error(Error::NotFound));
    /// ```
    pub fn wait_for_any(&self) -> Result<(ProgramNumber, Ending), Failure> {
        self.wait_for(None)
    }

    /// Does what both functions above have in common.
    fn wait_for(&self, program: Option<NonZeroU64>) -> Result<(ProgramNumber, Ending), Failure> {
        match self.connection.ask(&Request::Wait { program })? {
            Answer::Wait { program, ending } => Ok((program, ending)),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Makes a Notification, and returns the slot of a capability with all rights. It has no
    /// badge, so `signal` with it sets bit 0.
    ///
    /// The object lives until this program ends, also if the capability is deleted.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if this program has 32 Notifications and Replies already, or no
    /// empty slot.
    ///
    /// # Examples
    /// ```no_run
    /// use runtime::root::Root;
    /// use runtime::slots::FreeSlots;
    ///
    /// let mut slots = FreeSlots::new();
    /// let notification = Root::new().make_notification(&mut slots)?;
    /// assert_eq!(runtime::kernel::signal(notification), Ok(()));
    /// assert_eq!(runtime::kernel::wait(notification), Ok(1));
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn make_notification(&self, slots: &mut FreeSlots) -> Result<SlotName, Failure> {
        self.make(ObjectKind::Notification, slots)
    }

    /// Makes a Reply, with which a server answers. Otherwise like
    /// [`make_notification`](Self::make_notification).
    ///
    /// # Errors
    /// As there.
    ///
    /// # Examples
    /// See [`offer`](Self::offer).
    pub fn make_reply(&self, slots: &mut FreeSlots) -> Result<SlotName, Failure> {
        self.make(ObjectKind::Reply, slots)
    }

    /// Does what both functions above have in common.
    fn make(&self, kind: ObjectKind, slots: &mut FreeSlots) -> Result<SlotName, Failure> {
        match self.ask_into_slot(&Request::Make { kind }, slots)? {
            Answer::Make { capability } => Ok(capability),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Registers a service of this program, and returns the slot of the Endpoint where its
    /// requests arrive. All services of a program have the same Endpoint, but each call puts
    /// one more capability for it into a slot.
    ///
    /// Clients can connect from then on, so a server calls this last.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if this program may not offer the name.
    /// - [`Error::AlreadyExists`] if somebody offers it already, also this program itself.
    /// - [`Error::LimitReached`] if this program offers 4 services, or has no empty slot.
    ///
    /// # Examples
    /// ```no_run
    /// use protocol::Name;
    /// use runtime::calls::SystemCalls;
    /// use runtime::example::ExampleServer;
    /// use runtime::root::Root;
    /// use runtime::server::{Loop, Slots};
    /// use runtime::slots::FreeSlots;
    ///
    /// let root = Root::new();
    /// let mut slots = FreeSlots::new();
    /// let reply = root.make_reply(&mut slots)?;
    /// let endpoint = root.offer(Name::new("example").unwrap(), &mut slots)?;
    /// let slots = Slots { endpoint, replies: [reply], notification: None, target: None };
    /// Loop::new(slots).run(&mut ExampleServer::<100>::new(), &mut SystemCalls);
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn offer(&self, name: Name, slots: &mut FreeSlots) -> Result<SlotName, Failure> {
        match self.ask_into_slot(&Request::Offer { name }, slots)? {
            Answer::Offer { capability } => Ok(capability),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Finds a service. The connection knows the number of its server.
    ///
    /// If this program is connected with the same server already, the older capability
    /// disappears, also if the names differ. Use [`FreeSlots::delete`] for the slot of an older
    /// connection, or it is never used again.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if this program may not connect to the name, or offers it itself.
    /// - [`Error::NotFound`] if there is no such service.
    /// - [`Error::LimitReached`] if this program is connected with 32 servers, or has no empty
    ///   slot.
    ///
    /// # Examples
    /// ```no_run
    /// use protocol::example::{Answer, Request};
    /// use protocol::{Error, Failure, Name};
    /// use runtime::calls::SystemCalls;
    /// use runtime::root::Root;
    /// use runtime::slots::FreeSlots;
    ///
    /// let root = Root::new();
    /// let mut slots = FreeSlots::new();
    /// let name = Name::new("example").unwrap();
    /// let mut server = root.connect(name, &mut slots)?;
    /// let request = Request::Add { left: 20, right: 22 };
    /// let mut answer = server.ask(&request);
    /// if answer == Err(Failure::Error(Error::Gone)) {
    ///     // The server has ended. Perhaps somebody starts a new one.
    ///     slots.delete(&mut SystemCalls, server.slot());
    ///     server = root.connect_later(name, &mut slots)?;
    ///     answer = server.ask(&request);
    /// }
    /// assert_eq!(answer, Ok(Answer::Add { sum: 42 }));
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn connect(&self, name: Name, slots: &mut FreeSlots) -> Result<Connection<C>, Failure> {
        self.connect_with(&Request::Connect { name }, slots)
    }

    /// Does the same, but if there is no such service, it waits until somebody offers it.
    ///
    /// **Waits**, so a server must not use it.
    ///
    /// # Errors
    /// As for [`connect`](Self::connect), but without [`Error::NotFound`].
    ///
    /// # Examples
    /// See [`connect`](Self::connect).
    pub fn connect_later(
        &self,
        name: Name,
        slots: &mut FreeSlots,
    ) -> Result<Connection<C>, Failure> {
        self.connect_with(&Request::ConnectLater { name }, slots)
    }

    /// Does what both functions above have in common.
    fn connect_with(
        &self,
        request: &Request,
        slots: &mut FreeSlots,
    ) -> Result<Connection<C>, Failure> {
        match self.ask_into_slot(request, slots)? {
            Answer::Connect { server, capability }
            | Answer::ConnectLater { server, capability } => {
                Ok(Connection::with_calls(self.calls, capability, Some(server)))
            }
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Says where this program wants to hear of programs that have ended. The root program
    /// signals the Notification once now, and again whenever a program ends that this one
    /// [watches](Self::watch). A second Notification replaces the first.
    ///
    /// The Notification is also signalled for a [signal](Self::next_signal) that this program
    /// handles, and when a program that it has created has ended.
    ///
    /// A server does not need this: [`Clients`](crate::clients::Clients) does it.
    ///
    /// # Errors
    /// [`Error::InvalidArgument`] with [`Argument::Capability`] if this is no capability for a
    /// Notification with the Write right. An older Notification stays then.
    ///
    /// # Examples
    /// ```no_run
    /// # use protocol::ProgramNumber;
    /// use runtime::root::Root;
    /// use runtime::slots::FreeSlots;
    ///
    /// # let program = ProgramNumber::new(2).unwrap();
    /// let root = Root::new();
    /// let notification = root.make_notification(&mut FreeSlots::new())?;
    /// root.listen(notification)?;
    /// root.watch(program)?;
    /// loop {
    ///     // It returns at least once without a reason, because of the signal at the start.
    ///     let _ = runtime::kernel::wait(notification);
    ///     while let Some(ended) = root.next_gone()? {
    ///         runtime::println!("{ended:?} has ended");
    ///     }
    /// }
    /// # #[expect(unreachable_code, reason = "it gives the example a type")]
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn listen(&self, notification: SlotName) -> Result<(), Failure> {
        self.done(&Request::Listen { notification })
    }

    /// Asks to hear when a program ends. Asking twice changes nothing.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if the program does not run, or is neither a client nor a server
    ///   of this one, nor created by it.
    /// - [`Error::LimitReached`] if this program watches 256 others, with those that have ended
    ///   and that [`next_gone`](Self::next_gone) has not returned yet.
    ///
    /// # Examples
    /// See [`listen`](Self::listen).
    pub fn watch(&self, program: ProgramNumber) -> Result<(), Failure> {
        self.done(&Request::Watch {
            program: program.get(),
        })
    }

    /// Ends a [`watch`](Self::watch). If the program has ended already,
    /// [`next_gone`](Self::next_gone) does not return it any more. A signal for it can still
    /// come. If this program does not watch the other one, nothing changes.
    ///
    /// # Errors
    /// Only those that every function has.
    ///
    /// # Examples
    /// ```no_run
    /// # use protocol::ProgramNumber;
    /// use runtime::root::Root;
    ///
    /// # let program = ProgramNumber::new(2).unwrap();
    /// let root = Root::new();
    /// root.watch(program)?;
    /// // Whatever had to be kept for it is not needed any more.
    /// root.unwatch(program)?;
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn unwatch(&self, program: ProgramNumber) -> Result<(), Failure> {
        self.done(&Request::Unwatch {
            program: program.get(),
        })
    }

    /// Returns a watched program that has ended, or `None` if there is no other. Each one
    /// comes once, in the order in which they have ended.
    ///
    /// # Errors
    /// Only those that every function has.
    ///
    /// # Examples
    /// See [`listen`](Self::listen).
    pub fn next_gone(&self) -> Result<Option<ProgramNumber>, Failure> {
        match self.connection.ask(&Request::NextGone)? {
            Answer::NextGone { program } => Ok(program),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Hands I/O ports to a new program, which finds a capability for them in the slot
    /// [`PORTS_SLOT`](protocol::programs::PORTS_SLOT). Only `init` may do this.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more, or if this program is not
    ///   `init`.
    /// - [`Error::AlreadyExists`] if the new program has ports already.
    ///
    /// # Examples
    /// ```no_run
    /// # use protocol::ProgramNumber;
    /// use protocol::log::{FIRST_PORT, PORT_COUNT};
    /// use protocol::programs::PortRange;
    /// use runtime::root::Root;
    ///
    /// # let new_program = ProgramNumber::new(2).unwrap();
    /// let ports = PortRange::new(FIRST_PORT, PORT_COUNT).unwrap();
    /// Root::new().give_ports(new_program, ports)?;
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn give_ports(&self, program: ProgramNumber, ports: PortRange) -> Result<(), Failure> {
        self.done(&Request::GivePorts {
            program: program.get(),
            ports,
        })
    }

    /// Hands another range of I/O ports to a new program, which finds a capability for them in the
    /// first of [`MORE_PORTS_SLOTS`](protocol::programs::MORE_PORTS_SLOTS) that is still empty. So
    /// a program can have up to 4 ranges with that of [`give_ports`](Self::give_ports). Only
    /// `init` may do this.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more, or if this program is not
    ///   `init`.
    /// - [`Error::NotFound`] if the new program has no ports from [`give_ports`](Self::give_ports).
    /// - [`Error::LimitReached`] if it has 3 other ranges.
    ///
    /// # Examples
    /// ```no_run
    /// # use protocol::ProgramNumber;
    /// use protocol::programs::PortRange;
    /// use runtime::root::Root;
    ///
    /// # let new_program = ProgramNumber::new(2).unwrap();
    /// let root = Root::new();
    /// // The first range goes into slot 2, and the second one into slot 7.
    /// root.give_ports(new_program, PortRange::new(0xcf9, 1).unwrap())?;
    /// root.give_more_ports(new_program, PortRange::new(0x604, 2).unwrap())?;
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn give_more_ports(&self, program: ProgramNumber, ports: PortRange) -> Result<(), Failure> {
        self.done(&Request::GiveMorePorts {
            program: program.get(),
            ports,
        })
    }

    /// Hands one interrupt to a new program, which finds a capability for it in the first of
    /// [`INTERRUPT_SLOTS`](protocol::programs::INTERRUPT_SLOTS) that is still empty. A program
    /// can have up to 4. Only `init` may do this.
    ///
    /// The new program connects the interrupt with [`kernel::bind`]. If two programs get the
    /// same one, only the last one that does so hears it.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more, or if this program is not
    ///   `init`.
    /// - [`Error::AlreadyExists`] if the new program has this interrupt already.
    /// - [`Error::LimitReached`] if it has 4 others.
    ///
    /// # Examples
    /// ```no_run
    /// # use protocol::ProgramNumber;
    /// use protocol::programs::Interrupt;
    /// use runtime::root::Root;
    ///
    /// # let new_program = ProgramNumber::new(2).unwrap();
    /// // The keyboard goes into slot 3, and the mouse into slot 4.
    /// for number in [1, 12] {
    ///     let interrupt = Interrupt::new(number).unwrap();
    ///     Root::new().give_interrupt(new_program, interrupt)?;
    /// }
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn give_interrupt(
        &self,
        program: ProgramNumber,
        interrupt: Interrupt,
    ) -> Result<(), Failure> {
        self.done(&Request::GiveInterrupt {
            program: program.get(),
            interrupt,
        })
    }

    /// Returns where the memory of the screen is, and how its pixels look. `None` if there is no
    /// screen. Only `init` may ask.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if this program is not `init`.
    pub fn screen(&self) -> Result<Option<Screen>, Failure> {
        match self.connection.ask(&Request::Screen)? {
            Answer::Screen { screen } => Ok(screen),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Permits a new program to use this memory of a device, with
    /// [`map_device`](Self::map_device). Only `init` may do this.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more, or if this program is not
    ///   `init`.
    /// - [`Error::NotFound`] if a part of the range is not device memory.
    /// - [`Error::AlreadyExists`] if a program may use a part of it already.
    /// - [`Error::LimitReached`] if the new program has 8 ranges.
    pub fn give_memory(&self, program: ProgramNumber, range: DeviceRange) -> Result<(), Failure> {
        let program = program.get();
        self.done(&Request::GiveMemory { program, range })
    }

    /// Gives a new program a name for lists. It proves nothing.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more.
    pub fn set_name(&self, program: ProgramNumber, name: Name) -> Result<(), Failure> {
        let program = program.get();
        self.done(&Request::SetName { program, name })
    }

    /// Lets a new program [look at others](Self::next_program), which this one must be allowed
    /// to do itself.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more, or if this program may not look
    ///   either.
    pub fn allow_inspect(&self, program: ProgramNumber) -> Result<(), Failure> {
        let program = program.get();
        self.done(&Request::AllowInspect { program })
    }

    /// Returns the program with the next higher number than `after`, or `None` if there is
    /// none. It begins with 0.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if this program may not look at others.
    ///
    /// # Examples
    /// ```no_run
    /// use runtime::root::Root;
    ///
    /// let root = Root::new();
    /// let mut last = 0;
    /// while let Some(note) = root.next_program(last)? {
    ///     last = note.program.get();
    ///     runtime::println!("{last}: {} Pages", note.pages);
    /// }
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn next_program(&self, after: u64) -> Result<Option<ProgramNote>, Failure> {
        match self.connection.ask(&Request::NextProgram { after })? {
            Answer::NextProgram { program } => Ok(program),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Returns the name that the creator of a program has given it, or `None` if it has none.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if this program may not look at others.
    /// - [`Error::NotFound`] if there is no such program.
    pub fn name_of(&self, program: ProgramNumber) -> Result<Option<Name>, Failure> {
        let program = program.get();
        match self.connection.ask(&Request::NameOf { program })? {
            Answer::NameOf { name } => Ok(name),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Returns how much RAM there is, and how many programs.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if this program may not look at others.
    pub fn overview(&self) -> Result<Overview, Failure> {
        match self.connection.ask(&Request::Memory)? {
            Answer::Memory(overview) => Ok(overview),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Returns how fast the processor's counter runs.
    ///
    /// # Errors
    /// Only those that every function has.
    pub fn clock_rate(&self) -> Result<ClockRate, Failure> {
        match self.connection.ask(&Request::ClockRate)? {
            Answer::ClockRate(rate) => Ok(rate),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Returns who has created a client of this program. `None` for `init`.
    ///
    /// A server believes only the creator if somebody tells it something about another program.
    ///
    /// # Errors
    /// [`Error::NotFound`] if the program does not run, or is no client of this one.
    pub fn creator(&self, client: ProgramNumber) -> Result<Option<ProgramNumber>, Failure> {
        let program = client.get();
        match self.connection.ask(&Request::Creator { program })? {
            Answer::Creator { creator } => Ok(creator),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Returns whether a client of this program may connect to a name that this program may
    /// offer. It never changes, so a server has to ask only once for each client.
    ///
    /// So a server can offer several names as permissions: a client that came through one of
    /// them may have the others too, or not.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if this program may not offer the name.
    /// - [`Error::NotFound`] if the program does not run, or is no client of this one.
    pub fn may_connect(&self, client: ProgramNumber, name: Name) -> Result<bool, Failure> {
        let program = client.get();
        match self
            .connection
            .ask(&Request::MayConnect { program, name })?
        {
            Answer::MayConnect { is_allowed } => Ok(is_allowed),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Returns where the settings of the PCI devices are, or `None` if the firmware does not
    /// say it.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if this program is not `init`.
    pub fn pci_area(&self) -> Result<Option<PciArea>, Failure> {
        match self.connection.ask(&Request::PciArea)? {
            Answer::PciArea { area } => Ok(area),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Returns how to switch the computer off, or `None` if the kernel does not know it.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if this program is not `init`.
    pub fn power_off(&self) -> Result<Option<PowerOff>, Failure> {
        match self.connection.ask(&Request::PowerOff)? {
            Answer::PowerOff(power_off) => Ok(power_off),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Returns the number of the disk from which Hyle has started: 16 bytes in the order of its
    /// GPT, with the first one lowest. Both words are 0 if nobody knows it.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if this program is not `init`.
    pub fn boot_disk(&self) -> Result<[u64; 2], Failure> {
        match self.connection.ask(&Request::BootDisk)? {
            Answer::BootDisk { id } => Ok(id),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Returns a part of what the kernel has written at the start: how many bytes there are, and
    /// the bytes, which start at this place of the text. At the end of the text there are none.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::InvalidArgument`] if the place is above
    ///   [`MAX_KERNEL_TEXT`](protocol::programs::MAX_KERNEL_TEXT).
    /// - [`Error::NotAllowed`] if this program is not `init`.
    ///
    /// # Examples
    /// ```no_run
    /// use runtime::root::Root;
    ///
    /// let mut place = 0;
    /// loop {
    ///     let (length, bytes) = Root::new().kernel_text(place)?;
    ///     if length == 0 {
    ///         break;
    ///     }
    ///     // Here it uses the first `length` bytes.
    ///     # let _ = bytes;
    ///     place += length as u64;
    /// }
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn kernel_text(&self, place: u64) -> Result<(usize, [u8; KERNEL_TEXT_PIECE]), Failure> {
        match self.connection.ask(&Request::KernelText { place })? {
            Answer::KernelText { length, bytes } => Ok((length, bytes)),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Makes a new program the driver of a PCI device. From then on, the program can have
    /// [RAM for this device](Self::device_pages), and its limit has 12 Pages less room.
    ///
    /// Returns whether the device reaches only this RAM. **Otherwise it can write to all RAM,** so
    /// the driver must be trusted like the kernel. That is so on a computer without an IOMMU.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more, or if this program is not
    ///   `init`.
    /// - [`Error::AlreadyExists`] if the program has a device already, or if another one has this
    ///   device and has not ended yet, with all that belongs to it.
    /// - [`Error::LimitReached`] if 32 others have a device, or had one and nobody has called
    ///   [`device_is_off`](Self::device_is_off). Also if the 12 Pages are too many for the limit.
    /// - [`Error::NotAllowed`] if the kernel limits other devices and cannot limit this one, or
    ///   if it needs it itself.
    /// - [`Error::OutOfMemory`] if not enough RAM is free.
    pub fn give_device(&self, program: ProgramNumber, place: pci::Place) -> Result<bool, Failure> {
        let program = program.get();
        match self
            .connection
            .ask(&Request::GiveDevice { program, place })?
        {
            Answer::GiveDevice { is_limited } => Ok(is_limited),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Returns the address to which the device of this program must write, and the value, to send
    /// one of the interrupts of this program. The number is from 128 to 175.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::InvalidArgument`] with word 1 for another number.
    /// - [`Error::NotAllowed`] if this program has no device from
    ///   [`give_device`](Self::give_device), or not this interrupt from
    ///   [`give_interrupt`](Self::give_interrupt).
    pub fn interrupt_message(&self, interrupt: u64) -> Result<(u64, u64), Failure> {
        let number = Interrupt::new(interrupt).and_then(MessageInterrupt::new);
        let interrupt = number.ok_or(Error::InvalidArgument(Argument::Word1))?;
        let request = Request::InterruptMessage { interrupt };
        match self.connection.ask(&request)? {
            Answer::InterruptMessage { address, value } => Ok((address, value)),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Promises that the device of a program that has ended writes to no RAM any more, so that
    /// others can get its Pages. Returns how many there are. That is 0 if the device was
    /// limited, because they are free already.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if this program is not `init`.
    /// - [`Error::NotFound`] if the other one had no device, or if this was called for it before.
    /// - [`Error::NotAllowed`] if it has not ended yet, with all that belongs to it.
    pub fn device_is_off(&self, program: ProgramNumber) -> Result<u64, Failure> {
        let program = program.get();
        match self.connection.ask(&Request::DeviceIsOff { program })? {
            Answer::DeviceIsOff { pages } => Ok(pages),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Gives a new program a share of the processor's time of its own. All that it starts use
    /// it too. Without one, a program uses that of its creator.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more, or if this program is not
    ///   `init`.
    /// - [`Error::AlreadyExists`] if it has a share already.
    /// - [`Error::LimitReached`] if all programs with a share would have more than 920
    ///   thousandths together, or if 62 have one. A share ends when its program is cleaned up,
    ///   which [`wait`](Self::wait) waits for.
    ///
    /// # Examples
    /// ```no_run
    /// # use protocol::ProgramNumber;
    /// use protocol::programs::Amount;
    /// use runtime::root::Root;
    ///
    /// # let new_program = ProgramNumber::new(2).unwrap();
    /// // An eighth of the time.
    /// Root::new().give_share(new_program, Amount::new(125).unwrap())?;
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn give_share(&self, program: ProgramNumber, amount: Amount) -> Result<(), Failure> {
        self.done(&Request::GiveShare {
            program: program.get(),
            amount,
        })
    }

    /// Returns whose share of the processor's time a program uses, and for how long all
    /// programs with this share have run. `None` if it has ended.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if this program may not look at others.
    /// - [`Error::NotFound`] if there is no such program.
    pub fn time_of(&self, program: ProgramNumber) -> Result<Option<TimeNote>, Failure> {
        let program = program.get();
        match self.connection.ask(&Request::TimeOf { program })? {
            Answer::TimeOf { time } => Ok(time),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Marks a new program as untrusted, and with it each program that it will create. Nothing
    /// takes the mark away, and doing it twice changes nothing.
    ///
    /// If this fails, the program has no mark. [`stop`](Self::stop) it then, and do not
    /// [`begin`](Self::begin) it.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotFound`] if this program has not created the other one.
    /// - [`Error::NotAllowed`] if that one is not new any more.
    /// - [`MarkError::NoProtection`] if the kernel cannot protect others from untrusted programs
    ///   on this processor.
    ///
    /// # Examples
    /// ```no_run
    /// use protocol::memory::Limit;
    /// use protocol::programs::Priority;
    /// use runtime::root::{MarkError, Root};
    ///
    /// let root = Root::new();
    /// let limit = Limit::new(100).unwrap();
    /// let program = root.create(limit, Priority::new(5).unwrap(), false)?;
    /// if root.mark_untrusted(program) == Err(MarkError::NoProtection) {
    ///     root.stop(program)?;
    /// }
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn mark_untrusted(&self, program: ProgramNumber) -> Result<(), MarkError> {
        let not_found = Failure::Error(Error::NotFound);
        let number = program.get();
        match self.done(&Request::MarkUntrusted { program: number }) {
            Err(failure) if failure == not_found => {}
            other => return other.map_err(MarkError::Failed),
        }
        // This has two reasons, and only one of them is about the program. For a new program of
        // this one, `wait` fails at once with `NotAllowed`. Otherwise it fails with `NotFound`,
        // like the first request, so it never waits.
        match self.wait(program) {
            Err(Failure::Error(Error::NotAllowed)) => Err(MarkError::NoProtection),
            _ => Err(MarkError::Failed(not_found)),
        }
    }

    /// Returns whether a program is untrusted.
    ///
    /// # Errors
    /// In this order:
    /// - [`Error::NotAllowed`] if this program may not look at others.
    /// - [`Error::NotFound`] if there is no such program.
    pub fn is_untrusted(&self, program: ProgramNumber) -> Result<bool, Failure> {
        let program = program.get();
        match self.connection.ask(&Request::IsUntrusted { program })? {
            Answer::IsUntrusted { is_untrusted } => Ok(is_untrusted),
            _ => Err(OTHER_ANSWER),
        }
    }

    /// Sends a request whose answer says nothing but success.
    ///
    /// # Errors
    /// Whatever the root program answers.
    pub(super) fn done(&self, request: &Request) -> Result<(), Failure> {
        self.connection.ask(request).map(drop)
    }

    /// Sends a request whose answer brings a capability, and names a free slot for it.
    ///
    /// # Errors
    /// Whatever the root program answers, and [`Error::LimitReached`] if no slot is free. The
    /// slot is free again then.
    fn ask_into_slot(&self, request: &Request, slots: &mut FreeSlots) -> Result<Answer, Failure> {
        let slot = slots.take().ok_or(Error::LimitReached)?;
        let answer = self.connection.ask_for_capability(request, slot);
        // If somebody has used the slot without asking, no capability arrives. The slot then
        // stays taken, or every later request would fail in the same way.
        if answer.is_err() && { self.calls }.is_empty(slot) {
            slots.give_back(slot);
        }
        answer
    }
}
