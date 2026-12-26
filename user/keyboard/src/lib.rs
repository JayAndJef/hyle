//! The keyboard server, as `docs/spec/keyboard.md` specifies it: it turns the bytes of a PS/2
//! keyboard, and what the drivers for USB tell it, into keys. It keeps them until its client asks.
//!
//! | File | Has |
//! |---|---|
//! | `src/lib.rs` | The server as a `struct`, which makes no system call |
//! | `src/chip.rs` | The controller chip as a trait, setting it up, and reading its bytes |
//! | `src/keys.rs` | Turning bytes and numbers of USB into the keys of the protocol, with the crate `pc-keyboard` |
//! | `src/settings.rs` | Reading the words of the start page |
//! | `src/queue.rs` | The keys that nobody has asked for |
//! | `src/bin/server.rs` | The program around the server, with the real chip |
//! | `tests/server/main.rs` | An imitation of the chip and of the kernel's part in an interrupt |
//! | `tests/server/chip.rs` | Tests of setting up, also with chips that misbehave |
//! | `tests/server/keys.rs` | Tests of every key |
//! | `tests/server/layouts.rs` | Tests of every layout, and of the settings |
//! | `tests/server/requests.rs` | Tests of the requests |
//! | `tests/server/usb.rs` | Tests of keys from the drivers for USB |
//!
//! **The way of a key:** the keyboard sends one to six bytes to the chip. The chip holds one
//! byte at a time, and interrupts for each. The server reads until the chip has no more, turns
//! the bytes into keys, and signals its client.
//!
//! **The chip delivers scancode set 1.** A keyboard sends set 2 after it is switched on. The
//! chip can translate that into set 1, and firmware usually turns this on. [`set_up`] turns it
//! on in any case, so there is only one set to understand, whatever the firmware has done.
//!
//! **No interrupt gets lost.** Bytes can arrive while the server works, so one interrupt can
//! stand for several of them, and one can arrive after the server has looked for the last time.
//! `docs/spec/devices.md` promises that an interrupt between the signal and `acknowledge` gives
//! another signal afterwards. So the order is: read everything, and only then acknowledge.
//!
//! | The byte arrives | Who reads it |
//! |---|---|
//! | Before the last look at the chip | This round |
//! | Between the last look and `acknowledge` | The next round, because the kernel signals again |
//! | After `acknowledge` | The next round, as usual |
//!
//! **Each keyboard counts for itself.** The server keeps a [`Decoder`] for the chip, and one for
//! each program that has called `key`. If such a program ends, its decoder goes, and with it all
//! keys that were held down there. They share the layout and the queue.
//!
//! **Every signal is treated alike.** The chip and the root program use the same Notification.
//! Asking both costs one request more for each key, and nothing can be overlooked.
#![no_std]
#![forbid(unsafe_code)]

mod chip;
mod keys;
mod queue;
mod settings;

pub use chip::{Chip, MAX_BYTES, Problem, TRIES, set_up};
pub use settings::{Ignored, Layout, Settings};

use abi::SlotName;
use protocol::keyboard::{Answer, Key, MAX_CALLERS, Request, VERSION};
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::calls::SystemCalls;
use runtime::clients::Clients;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Outcome, Server};

use keys::Decoder;
use queue::Queue;

/// The server. `P` is the chip, and `C` the kernel, or their stand-ins in a test.
pub struct KeyboardServer<P, C = SystemCalls> {
    /// Says who has ended.
    root: Root<C>,
    /// Where the bytes come from.
    chip: P,
    /// Turns them into keys. It knows which keys are held down.
    decoder: Decoder,
    /// Which characters the keys of all keyboards have.
    layout: Layout,
    /// The programs that have called `key`, with one decoder for each. It is there after the
    /// first call.
    others: Clients<Option<Decoder>, MAX_CALLERS, C>,
    /// The keys that nobody has asked for.
    keys: Queue,
    /// Who has called `listen`. The server watches this program and `others`.
    client: Option<ProgramNumber>,
    /// Where the Notification of the client goes. The slot is empty if there is no client, or
    /// if the client has taken the Notification back.
    listener: SlotName,
}

impl<P: Chip, C: RootCalls> KeyboardServer<P, C> {
    /// Tells the root program to signal `notification` when a client ends. The interrupt must
    /// be connected with the same one already, and the chip must be [set up](set_up).
    ///
    /// Then it reads what the chip has. Such a byte may have interrupted before the interrupt
    /// was connected, and the chip does not do that a second time.
    ///
    /// `listener` is an empty slot of the server.
    ///
    /// # Errors
    /// As for [`Root::listen`].
    pub fn new(
        root: Root<C>,
        notification: SlotName,
        listener: SlotName,
        chip: P,
        layout: Layout,
    ) -> Result<Self, Failure> {
        let others = Clients::new(root, notification)?;
        let mut server = Self {
            root,
            chip,
            decoder: keys::start(layout),
            layout,
            others,
            keys: Queue::new(),
            client: None,
            listener,
        };
        server.read_keys();
        Ok(server)
    }

    /// Reads all bytes of the chip, and keeps the keys. Returns whether there is a new one.
    ///
    /// It stops after [`MAX_BYTES`]. If the chip has more then, it has interrupted since, so
    /// there will be another signal.
    fn read_keys(&mut self) -> bool {
        let mut is_new = false;
        for _ in 0..MAX_BYTES {
            let Some(byte) = chip::next_byte(&mut self.chip) else {
                break;
            };
            let key = byte.and_then(|byte| keys::from_byte(&mut self.decoder, byte));
            is_new |= key.is_some_and(|key| self.keys.add(key));
        }
        is_new
    }

    /// Makes the caller the client, or replaces its Notification.
    ///
    /// # Errors
    /// Those of the page. Nothing has changed then.
    fn listen(
        &mut self,
        notification: SlotName,
        call: &mut Call<'_, Request>,
    ) -> Result<(), Error> {
        // This is the signal at the start. It comes first, because a wrong capability counts
        // before the question who the client is.
        if !call.signal(notification) {
            return Err(Error::InvalidArgument(Argument::Capability));
        }
        let caller = call.client();
        let is_new = match self.client {
            Some(client) if client == caller => false,
            Some(_) => return Err(Error::LimitReached),
            None => {
                // Before anything is kept. Otherwise nobody would say that it can go.
                self.root.watch(caller).map_err(|_| Error::Gone)?;
                true
            }
        };
        let taken = call.take_capability(self.listener);
        if taken.is_ok() {
            self.client = Some(caller);
        } else if is_new && self.others.find(caller).is_none() {
            // It fails only if there is no root program any more.
            let _ = self.root.unwatch(caller);
        }
        taken
    }

    /// Takes what has happened on a keyboard of the caller. Returns a key if there is one.
    ///
    /// # Errors
    /// As for [`Clients::find_or_add`].
    fn key(
        &mut self,
        caller: ProgramNumber,
        usage: u8,
        is_down: bool,
    ) -> Result<Option<Key>, Error> {
        let decoder = self.others.find_or_add(caller)?;
        let decoder = decoder.get_or_insert_with(|| keys::start(self.layout));
        Ok(keys::from_usage(decoder, usage, is_down))
    }

    /// Tells the client that there is a new key.
    fn tell(&self, context: &mut Context<'_, Request>) {
        if self.client.is_some() {
            // If it fails, the client has taken its Notification back. It can still ask, and
            // call `listen` again.
            let _ = context.signal(self.listener);
        }
    }
}

impl<P: Chip, C: RootCalls> Server for KeyboardServer<P, C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        Ok(Outcome::Answer(match request {
            Request::Describe => Answer::Describe { version: VERSION },
            Request::Listen { notification } => {
                self.listen(notification, call)?;
                Answer::Listen
            }
            Request::NextKey if self.client == Some(call.client()) => Answer::NextKey {
                key: self.keys.take(),
            },
            Request::NextKey => return Err(Error::NotAllowed),
            Request::Key { usage, is_down } => {
                let key = self.key(call.client(), usage, is_down)?;
                if key.is_some_and(|key| self.keys.add(key)) {
                    self.tell(call);
                }
                Answer::Key
            }
        }))
    }

    /// The chip has interrupted, or the client has ended, or both.
    fn signal(&mut self, _bits: u64, context: &mut Context<'_, Request>) {
        while let Ok(Some(program)) = self.root.next_gone() {
            // All its keys count as let go.
            self.others.forget_one(program);
            if self.client == Some(program) {
                self.client = None;
                context.delete(self.listener);
            }
        }
        let is_new = self.read_keys();
        self.chip.acknowledge();
        if is_new {
            self.tell(context);
        }
    }
}
