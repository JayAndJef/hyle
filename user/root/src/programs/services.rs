//! Objects, services and connections.

use protocol::programs::ObjectKind;
use protocol::{Error, Name};

use super::memory::MemoryServer;
use super::table::{Kept, all_places, is_reserved};
use super::{Answers, Now, Outside, Programs, Reply};
use crate::machine::Place;
use crate::program_machine::{Capability, Connection, ProgramMachine};

impl Programs {
    /// Carries out `make`.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if the program has 32 objects already.
    pub(super) fn make(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        caller: Place,
        kind: ObjectKind,
    ) -> Result<Reply, Error> {
        let frames = outside.memory.object_frames(caller).ok_or(Error::Gone)?;
        let own = self.table.caller_mut(caller)?;
        if !own.has_room_for_object() {
            return Err(Error::LimitReached);
        }
        let index = own.objects;
        own.objects = index.saturating_add(1);
        let machine = &mut *outside.machine;
        machine.make_object(frames.objects, caller, index, kind);
        let place = caller;
        Ok(Reply::with(0, Capability::Object { place, index }))
    }

    /// Carries out `offer`, and answers those that wait for this service: at most 127.
    ///
    /// # Errors
    /// Those that the specification lists, from number 2 on.
    pub(super) fn offer(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        caller: Place,
        name: Name,
    ) -> Result<Reply, Error> {
        if !self.table.caller(caller)?.may_offer(&name) {
            return Err(Error::NotAllowed);
        }
        if self.table.server(&name).is_some() {
            return Err(Error::AlreadyExists);
        }
        let mut services = self.table.caller_mut(caller)?.services.iter_mut();
        let free = services.find(|service| service.is_none());
        *free.ok_or(Error::LimitReached)? = Some(name);

        for place in all_places() {
            let Some(client) = self.table.get_mut(place) else {
                continue;
            };
            if client.kept != Some(Kept::Connect(name)) {
                continue;
            }
            client.kept = None;
            let number = client.number;
            // It has as many connections as when it began to wait, or fewer. If that was the
            // limit, this is where it gets to know.
            let result = self.connect(outside.machine, place, &name);
            let reply = result.unwrap_or_else(Reply::from);
            reply.send(outside.answers, number);
        }
        Ok(Reply::with(0, Capability::Endpoint(caller)))
    }

    /// Carries out `connect`.
    ///
    /// # Errors
    /// Those that the specification lists, from number 2 on.
    pub(super) fn connect(
        &mut self,
        machine: &mut impl ProgramMachine,
        client: Place,
        name: &Name,
    ) -> Result<Reply, Error> {
        let own = self.table.caller(client)?;
        if !own.may_connect(name.as_str()) || own.offers(name) {
            return Err(Error::NotAllowed);
        }
        let place = self.table.server(name).ok_or(Error::NotFound)?;
        let server = self.table.caller(place)?.number;

        let own = self.table.caller_mut(client)?;
        let number = own.number;
        // The specification makes no exception for a server that is among the 32.
        let free = own.servers.iter().position(Option::is_none);
        let free = free.ok_or(Error::LimitReached)?;
        let older = own.servers.iter().position(|entry| *entry == Some(place));
        let index = older.unwrap_or(free);
        let connection = Connection { client, index };
        if older.is_some() {
            machine.disconnect(connection);
        }
        if let Some(entry) = own.servers.get_mut(index) {
            *entry = Some(place);
        }
        machine.connect(connection, place, number);
        Ok(Reply::with(
            server.get(),
            Capability::Connection(connection),
        ))
    }

    /// Carries out `connect_later`.
    ///
    /// # Errors
    /// As [`connect`](Self::connect), but [`Error::NotFound`] only for names that are no
    /// real services.
    pub(super) fn connect_later(
        &mut self,
        machine: &mut impl ProgramMachine,
        client: Place,
        name: Name,
    ) -> Result<Now, Error> {
        match self.connect(machine, client, &name) {
            Err(Error::NotFound) if !is_reserved(&name) => {
                self.table.caller_mut(client)?.kept = Some(Kept::Connect(name));
                Ok(None)
            }
            result => result.map(Some),
        }
    }
}
