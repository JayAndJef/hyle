//! What the process server knows about each program.

use protocol::memory::Limit;
use protocol::programs::{
    Ending, MAX_CONNECTIONS, MAX_NAMES, MAX_OBJECTS, MAX_SERVICES, MAX_WATCHED, PRINT_NAME,
    PROGRAMS_NAME, Permission, Priority,
};
use protocol::{Error, Name, ProgramNumber};

use super::memory::Others;
use crate::machine::{PLACES, Place};

/// Turns a limit of the protocol into the length of a list.
const fn length(limit: u64) -> usize {
    assert!(limit <= 256, "every list is short");
    #[expect(
        clippy::as_conversions,
        reason = "the number is small, as checked above"
    )]
    let length = limit as usize;
    length
}

/// How far a program has come in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    /// It has memory, but does not run yet.
    New,
    /// It runs.
    Running,
    /// Only its number and its result are left.
    Ended {
        /// What its creator will get to know.
        ending: Ending,
        /// A number that is higher for each later end.
        order: u64,
    },
}

/// What a program waits for, whose request is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kept {
    /// The end of the program at this place, or of whichever ends first.
    Wait(Option<Place>),
    /// A service with this name.
    Connect(Name),
}

/// What the creator of a program has allowed it for one name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Allowed {
    /// The name.
    pub(super) name: Name,
    /// Whether it may connect to it.
    pub(super) connect: bool,
    /// Whether it may offer it.
    pub(super) offer: bool,
}

/// One program. When it has ended, all but the first five fields are empty again.
#[derive(Debug)]
pub(super) struct Program {
    /// Its number.
    pub(super) number: ProgramNumber,
    /// The program that has created it, or `init` after that one has ended. It runs. `init`
    /// itself has none.
    pub(super) creator: Option<Place>,
    /// How many Pages it may have.
    pub(super) limit: Limit,
    /// The priority of its Thread.
    pub(super) priority: Priority,
    /// How far it has come.
    pub(super) state: State,
    /// What it may connect to and offer.
    pub(super) names: [Option<Allowed>; length(MAX_NAMES)],
    /// The services that it offers.
    pub(super) services: [Option<Name>; length(MAX_SERVICES)],
    /// The servers to which it is connected. They run, and no two are the same.
    pub(super) servers: [Option<Place>; length(MAX_CONNECTIONS)],
    /// How many objects it has from `make`.
    pub(super) objects: usize,
    /// Whether the root program keeps a Notification for it.
    pub(super) listens: bool,
    /// For each place, whether it watches the program there, which runs.
    pub(super) watched: [bool; PLACES],
    /// The programs that it has watched, that have ended, and that it has not asked for
    /// yet. The first one has ended first, and there are no gaps before the last one.
    pub(super) news: [Option<ProgramNumber>; length(MAX_WATCHED)],
    /// Its request that is still without an answer.
    pub(super) kept: Option<Kept>,
}

/// Returns whether a name is a permission of the root program and no real service.
pub(super) fn is_reserved(name: &Name) -> bool {
    [PROGRAMS_NAME, PRINT_NAME].contains(&name.as_str())
}

impl Program {
    /// Makes a new program that may use no names.
    pub(super) const fn new(
        number: ProgramNumber,
        creator: Option<Place>,
        limit: Limit,
        priority: Priority,
    ) -> Self {
        Self {
            number,
            creator,
            limit,
            priority,
            state: State::New,
            names: [None; _],
            services: [None; _],
            servers: [None; _],
            objects: 0,
            listens: false,
            watched: [false; _],
            news: [None; _],
            kept: None,
        }
    }

    /// Returns whether it may connect to this name.
    pub(super) fn may_connect(&self, name: &str) -> bool {
        self.number == ProgramNumber::INIT
            || self
                .names
                .iter()
                .flatten()
                .any(|allowed| allowed.connect && allowed.name.as_str() == name)
    }

    /// Returns whether it may offer this name.
    pub(super) fn may_offer(&self, name: &Name) -> bool {
        if is_reserved(name) {
            return false;
        }
        self.number == ProgramNumber::INIT
            || self.owns(name)
            || self
                .names
                .iter()
                .flatten()
                .any(|allowed| allowed.offer && allowed.name == *name)
    }

    /// Returns whether a name starts with the number of this program and `/`.
    fn owns(&self, name: &Name) -> bool {
        // `parse` also accepts `+4` and `04`, but no number of a program starts like that.
        name.as_str().split_once('/').is_some_and(|(number, _)| {
            !number.starts_with(['0', '+']) && number.parse() == Ok(self.number.get())
        })
    }

    /// Returns whether it may give this permission to a program that it has created.
    pub(super) fn may_pass_on(&self, permission: Permission, name: &Name) -> bool {
        let offer = self.may_offer(name);
        match permission {
            Permission::Connect => offer || self.may_connect(name.as_str()),
            // Whoever may offer a name may also pass on connecting to it.
            Permission::Offer | Permission::ConnectAndOffer => offer,
        }
    }

    /// Adds a permission.
    ///
    /// # Errors
    /// [`Error::LimitReached`] if the name is new and there are 16 already.
    pub(super) fn allow(&mut self, permission: Permission, name: Name) -> Result<(), Error> {
        let known = |entry: &Option<Allowed>| entry.is_some_and(|allowed| allowed.name == name);
        let index = self
            .names
            .iter()
            .position(known)
            .or_else(|| self.names.iter().position(Option::is_none))
            .ok_or(Error::LimitReached)?;
        let entry = self.names.get_mut(index).ok_or(Error::LimitReached)?;
        let allowed = entry.get_or_insert(Allowed {
            name,
            connect: false,
            offer: false,
        });
        allowed.connect |= permission != Permission::Offer;
        allowed.offer |= permission != Permission::Connect;
        Ok(())
    }

    /// Returns whether it offers a service with this name.
    pub(super) fn offers(&self, name: &Name) -> bool {
        self.services.contains(&Some(*name))
    }

    /// Returns whether it can get another object from `make`.
    pub(super) const fn has_room_for_object(&self) -> bool {
        self.objects < length(MAX_OBJECTS)
    }

    /// Returns whether it can watch another program. This also keeps `news` from
    /// overflowing: a program moves there from `watched`, so the sum stays the same.
    pub(super) fn has_room_to_watch(&self) -> bool {
        let watched = self.watched.iter().filter(|watched| **watched);
        let news = self.news.iter().flatten();
        watched.count().saturating_add(news.count()) < length(MAX_WATCHED)
    }

    /// Notes that the program at this place, with this number, has ended. Returns whether
    /// this one has watched it.
    pub(super) fn hear_of(&mut self, place: Place, number: ProgramNumber) -> bool {
        let watched = self
            .watched
            .get_mut(place.index())
            .is_some_and(core::mem::take);
        if watched && let Some(free) = self.news.iter_mut().find(|news| news.is_none()) {
            *free = Some(number);
        }
        watched
    }

    /// Takes out the first program that it has watched and that has ended.
    pub(super) fn next_news(&mut self) -> Option<ProgramNumber> {
        let first = self.news.first_mut()?.take();
        self.news.rotate_left(1);
        first
    }
}

/// All programs. Every search looks at 128 places at most.
#[derive(Debug)]
pub(super) struct Table {
    /// One for each place.
    places: [Option<Program>; PLACES],
}

/// Returns every place, from the first to the last.
pub(super) fn all_places() -> impl Iterator<Item = Place> {
    (0..PLACES).filter_map(Place::new)
}

impl Table {
    /// Starts without programs.
    pub(super) const fn new() -> Self {
        Self {
            places: [const { None }; PLACES],
        }
    }

    /// Returns the program at this place.
    pub(super) fn get(&self, place: Place) -> Option<&Program> {
        self.places.get(place.index())?.as_ref()
    }

    /// Returns the program at this place, to change it.
    pub(super) fn get_mut(&mut self, place: Place) -> Option<&mut Program> {
        self.places.get_mut(place.index())?.as_mut()
    }

    /// Returns the program that has sent a request.
    ///
    /// # Errors
    /// [`Error::Gone`] if there is none. The caller has checked that before.
    pub(super) fn caller(&self, place: Place) -> Result<&Program, Error> {
        self.get(place).ok_or(Error::Gone)
    }

    /// Returns the program that has sent a request, to change it.
    ///
    /// # Errors
    /// As [`caller`](Self::caller).
    pub(super) fn caller_mut(&mut self, place: Place) -> Result<&mut Program, Error> {
        self.get_mut(place).ok_or(Error::Gone)
    }

    /// Puts a program into a place, or empties it.
    pub(super) fn set(&mut self, place: Place, program: Option<Program>) {
        if let Some(entry) = self.places.get_mut(place.index()) {
            *entry = program;
        }
    }

    /// Returns an empty place.
    pub(super) fn free(&self) -> Option<Place> {
        Place::new(self.places.iter().position(Option::is_none)?)
    }

    /// Returns all programs with their places.
    pub(super) fn iter(&self) -> impl Iterator<Item = (Place, &Program)> {
        let places = self.places.iter().enumerate();
        places.filter_map(|(index, program)| Some((Place::new(index)?, program.as_ref()?)))
    }

    /// Returns all programs with their places, to change them.
    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = (Place, &mut Program)> {
        let places = self.places.iter_mut().enumerate();
        places.filter_map(|(index, program)| Some((Place::new(index)?, program.as_mut()?)))
    }

    /// Returns where the program with this number is, in any state.
    pub(super) fn find(&self, number: u64) -> Option<Place> {
        self.iter()
            .find(|(_, program)| program.number.get() == number)
            .map(|(place, _)| place)
    }

    /// Returns where the program with this number is, if it runs.
    pub(super) fn running(&self, number: u64) -> Option<Place> {
        let place = self.find(number)?;
        (self.get(place)?.state == State::Running).then_some(place)
    }

    /// Returns which program offers this service.
    pub(super) fn server(&self, name: &Name) -> Option<Place> {
        self.iter()
            .find(|(_, program)| program.offers(name))
            .map(|(place, _)| place)
    }

    /// Returns the program with this number, in any state, if `caller` has created it.
    ///
    /// # Errors
    /// [`Error::NotFound`] otherwise.
    pub(super) fn child(&self, caller: Place, number: u64) -> Result<Place, Error> {
        self.iter()
            .find(|(_, program)| program.number.get() == number)
            .filter(|(_, program)| program.creator == Some(caller))
            .map(|(place, _)| place)
            .ok_or(Error::NotFound)
    }

    /// The same as [`child`](Self::child), for a program that has not begun.
    ///
    /// # Errors
    /// - [`Error::NotFound`] if `caller` has not created it.
    /// - [`Error::NotAllowed`] if it is not new any more.
    pub(super) fn new_child(&self, caller: Place, number: u64) -> Result<Place, Error> {
        let place = self.child(caller, number)?;
        match self.get(place) {
            Some(program) if program.state == State::New => Ok(place),
            _ => Err(Error::NotAllowed),
        }
    }
}

impl Others for Table {
    /// Also answers for `watch`, which has the same rule.
    fn find(&self, caller: Place, program: u64) -> Option<Place> {
        let place = self.running(program)?;
        let (own, other) = (self.get(caller)?, self.get(place)?);
        let is_server = own.servers.contains(&Some(place));
        let is_client = other.servers.contains(&Some(caller));
        let is_child = other.creator == Some(caller);
        (is_server || is_client || is_child).then_some(place)
    }
}
