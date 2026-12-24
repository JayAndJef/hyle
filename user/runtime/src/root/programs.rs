//! Protocol 2: programs, services, and news about ended programs.

use core::fmt;
use core::num::NonZeroU64;

use abi::SlotName;
use protocol::memory::{Access, Address, Limit, PAGE_SIZE, Pages, Range};
use protocol::programs::{
    Answer, Ending, FillRange, MAX_FILL_PAGES, ObjectKind, Permission, Priority, Request,
    SourceAddress, StartAddress, Text,
};
use protocol::{Argument, Error, Failure, Name, ProgramNumber};

use super::memory::in_64_bits;
use super::{Root, RootCalls, pieces};
use crate::calls::SystemCalls;
use crate::client::Connection;
use crate::kernel;
use crate::slots::FreeSlots;

/// An answer to another request than the one that was sent. Decoding never lets one through.
const OTHER_ANSWER: Failure = Failure::Malformed;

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
    /// - [`Error::NotAllowed`] if this program may not use `programs`, or if the limit or the
    ///   priority is above its own.
    /// - [`Error::NotFound`] if `avx512` is set, and the computer does not have it.
    /// - [`Error::LimitReached`] if there are 128 programs.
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
    ///   it itself. Nobody can offer `programs` and `print`.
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
    /// - [`Error::NotAllowed`] if that one is not new any more.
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

    /// Ends a program. Its result stays until [`wait`](Self::wait) returns it. If it has ended
    /// before, nothing changes.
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

    /// Waits until a program has ended, and returns how. Its number names nothing any more.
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
    /// As for [`connect`](Self::connect). [`Error::NotFound`] comes only for `programs` and
    /// `print`, which are no services.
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
    /// - [`Error::LimitReached`] if this program watches 128 others, with those that have ended
    ///   and that [`next_gone`](Self::next_gone) has not returned yet.
    ///
    /// # Examples
    /// See [`listen`](Self::listen).
    pub fn watch(&self, program: ProgramNumber) -> Result<(), Failure> {
        self.done(&Request::Watch {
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

    /// Writes text to the serial port. [`println!`](crate::println) also formats it.
    ///
    /// More than 32 characters take several requests, so the text of another program can
    /// come between them. If one fails, those before it are written. Characters that are not
    /// allowed become `?`.
    ///
    /// # Errors
    /// [`Error::NotAllowed`] if this program may not use `print`.
    ///
    /// # Examples
    /// ```no_run
    /// runtime::root::Root::new().print("Hello, locOS!\n")?;
    /// # Ok::<(), protocol::Failure>(())
    /// ```
    pub fn print(&self, text: &str) -> Result<(), Failure> {
        let mut printer = Printer::new(*self);
        printer.add(text);
        printer.flush();
        printer.result
    }

    /// Sends a request whose answer says nothing but success.
    ///
    /// # Errors
    /// Whatever the root program answers.
    fn done(&self, request: &Request) -> Result<(), Failure> {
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

/// Text output through [`Root::print`], for use with `write!`. [`println!`](crate::println)
/// uses it.
///
/// It collects up to 32 characters for one request, and sends them at the end of a line, or
/// when the value is dropped. If the program may not print, the text is lost.
///
/// # Examples
/// ```no_run
/// use core::fmt::Write;
/// use runtime::root::{Printer, Root};
///
/// let mut printer = Printer::new(Root::new());
/// for number in 1..=3 {
///     let _ = write!(printer, "{number} ");
/// }
/// let _ = writeln!(printer);
/// ```
#[derive(Debug)]
pub struct Printer<C: RootCalls = SystemCalls> {
    /// Who prints.
    root: Root<C>,
    /// What is collected.
    text: [u8; Text::MAX_LENGTH],
    /// How many characters there are.
    length: usize,
    /// The first error.
    result: Result<(), Failure>,
}

impl<C: RootCalls> Printer<C> {
    /// Has collected nothing yet.
    #[must_use]
    pub const fn new(root: Root<C>) -> Self {
        Self {
            root,
            text: [0; Text::MAX_LENGTH],
            length: 0,
            result: Ok(()),
        }
    }

    /// Adds text, and sends what is full or ends with a line.
    fn add(&mut self, text: &str) {
        for character in text.chars() {
            let byte = u8::try_from(character).ok();
            let byte = byte.filter(|byte| matches!(byte, b' '..=b'~' | b'\n'));
            let byte = byte.unwrap_or(b'?');
            if let Some(place) = self.text.get_mut(self.length) {
                *place = byte;
                self.length += 1;
            }
            if self.length == self.text.len() || byte == b'\n' {
                self.flush();
            }
        }
    }

    /// Sends what is collected. After an error, it is lost.
    fn flush(&mut self) {
        let text = self.text.get(..self.length).unwrap_or_default();
        // There is none if nothing is collected.
        let text = str::from_utf8(text).ok().and_then(Text::new);
        self.length = 0;
        if let Some(text) = text
            && self.result.is_ok()
        {
            self.result = self.root.done(&Request::Print { text });
        }
    }
}

impl<C: RootCalls> fmt::Write for Printer<C> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.add(text);
        Ok(())
    }
}

impl<C: RootCalls> Drop for Printer<C> {
    fn drop(&mut self) {
        self.flush();
    }
}

/// Prints a line on the serial port, through the root program. Nothing happens if this
/// program may not use `print`.
///
/// [`say!`](crate::say) asks the kernel instead, which works only in tests of the kernel.
///
/// # Examples
/// ```no_run
/// runtime::println!("20 + 22 = {}", 20 + 22);
/// ```
#[macro_export]
macro_rules! println {
    ($($text:tt)*) => {{
        use core::fmt::Write as _;
        let mut printer = $crate::root::Printer::new($crate::root::Root::new());
        // `Printer` never returns an error.
        let _ = writeln!(printer, $($text)*);
    }};
}
