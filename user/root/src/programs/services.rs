//! Objects, services and connections.

use protocol::programs::ObjectKind;
use protocol::{Error, Name};

use super::cleaning::SHORT_PIECES;
use super::memory::MemoryServer;
use super::table::Kept;
use super::{Answers, Now, Outside, Programs, Reply};
use crate::machine::Place;
use crate::program_machine::{Capability, Connection, ProgramMachine};

impl Programs<'_> {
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

    /// Carries out `offer`, and answers the first of those that wait for this service. If
    /// there are more than 64, [`step`](Programs::step) answers the others.
    ///
    /// # Errors
    /// Those that the specification lists, from number 2 on.
    pub(super) fn offer(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        caller: Place,
        name: Name,
    ) -> Result<Reply, Error> {
        let own = self.table.caller(caller)?;
        if !own.may_offer(&name) {
            return Err(Error::NotAllowed);
        }
        let (was_busy, priority) = (own.next_announcement().is_some(), own.priority);
        self.table.add_service(caller, name)?;
        if !was_busy {
            self.priorities.add(priority);
            self.announcing
                .push(&mut self.table.announcing(), caller.number());
            self.announce(outside, caller);
        }
        Ok(Reply::with(0, Capability::Endpoint(caller)))
    }

    /// Answers up to 64 programs that wait for a service of this server. The server is in the
    /// list of those that still have to do that, and leaves it after the last one.
    pub(super) fn announce(
        &mut self,
        outside: &mut Outside<impl MemoryServer, impl ProgramMachine, impl Answers>,
        server: Place,
    ) {
        let own = self.table.get(server);
        let Some(name) = own.and_then(|own| own.next_announcement()) else {
            self.stop_announcing(server);
            return;
        };
        for _ in 0..SHORT_PIECES {
            let Some(client) = self.table.first_waiting(&name) else {
                break;
            };
            let number = self.table.get(client).map(|client| client.number);
            self.table.drop_kept(client);
            // It has as many connections as when it began to wait, or fewer. If that was the
            // limit, this is where it gets to know.
            let result = self.connect(outside.machine, client, &name);
            if let Some(number) = number {
                let reply = result.unwrap_or_else(Reply::from);
                reply.send_kept(outside.answers, client, number);
            }
        }
        if self.table.first_waiting(&name).is_none()
            && let Some(own) = self.table.get_mut(server)
        {
            own.set_announced(&name);
            if own.next_announcement().is_none() {
                self.stop_announcing(server);
            }
        }
    }

    /// Takes a server out of the list of those that still have to answer clients.
    fn stop_announcing(&mut self, server: Place) {
        self.announcing
            .remove(&mut self.table.announcing(), server.number());
        if let Some(own) = self.table.get(server) {
            self.priorities.remove(own.priority);
        }
    }

    /// Ends all services of a program. Whoever still waits for one goes on waiting.
    pub(super) fn end_services(&mut self, server: Place) {
        let own = self.table.get(server);
        if own.is_some_and(|own| own.next_announcement().is_some()) {
            self.stop_announcing(server);
        }
        self.table.remove_services(server);
    }

    /// Takes back all capabilities that a program has got from the root program, apart from
    /// its objects. It also hears of nothing any more. That takes at most 42 actions.
    pub(super) fn take_capabilities(&mut self, machine: &mut impl ProgramMachine, place: Place) {
        let Some(program) = self.table.get_mut(place) else {
            return;
        };
        // It has none any more if it ends while something takes its place.
        if core::mem::take(&mut program.has_root) {
            machine.take_root(place);
        }
        if core::mem::take(&mut program.has_ports) {
            machine.take_ports(place);
        }
        for index in 0..core::mem::take(&mut program.more_ports) {
            machine.take_more_ports(place, index);
        }
        let interrupts = core::mem::take(&mut program.interrupts);
        // They lie in a row from the first index on.
        for index in 0..interrupts.iter().flatten().count() {
            machine.take_interrupt(place, index);
        }
        if core::mem::take(&mut program.listens) {
            machine.drop_notification(place);
        }
        let (connections, watches) = (program.servers.len(), program.watched.len());
        for index in 0..connections {
            let connection = Connection {
                client: place,
                index,
            };
            let server = self.table.remove_connection(connection);
            // If the server has no Endpoint any more, the capability is gone too.
            let server = server.and_then(|server| self.table.get(server));
            if server.is_some_and(|server| server.has_endpoint) {
                machine.disconnect(connection);
            }
        }
        for index in 0..watches {
            self.table.remove_watch(place, index);
        }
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
        if !own.may_connect(name) || own.offers(name) {
            return Err(Error::NotAllowed);
        }
        let place = self.table.server(name).ok_or(Error::NotFound)?;
        let server = self.table.caller(place)?.number;

        let (number, servers) = (own.number, &own.servers);
        let older = servers.iter().position(|entry| entry.server == Some(place));
        let free = servers.iter().position(|entry| entry.server.is_none());
        // An ending server whose services are gone does not count any more, although the
        // cleaning may not have come to this entry yet. Its capability is gone already.
        let gone = || {
            servers.iter().position(|entry| {
                let server = entry.server.and_then(|server| self.table.get(server));
                server.is_some_and(|server| !server.has_endpoint)
            })
        };
        let index = older.or(free).or_else(gone).ok_or(Error::LimitReached)?;
        let connection = Connection { client, index };
        if older.is_some() {
            machine.disconnect(connection);
        } else {
            self.table.remove_connection(connection);
            let added = self.table.add_connection(connection, place);
            added.ok_or(Error::Gone)?;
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
    /// As [`connect`](Self::connect), but never [`Error::NotFound`].
    pub(super) fn connect_later(
        &mut self,
        machine: &mut impl ProgramMachine,
        client: Place,
        name: Name,
    ) -> Result<Now, Error> {
        match self.connect(machine, client, &name) {
            Err(Error::NotFound) => {
                self.table.keep(client, Kept::Connect(name))?;
                Ok(None)
            }
            result => result.map(Some),
        }
    }
}
