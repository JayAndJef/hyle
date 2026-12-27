//! Checks for tests: whether all notes about programs agree with each other.

use std::collections::BTreeSet;
use std::vec::Vec;

use protocol::ProgramNumber;
use protocol::programs::{Signal, SignalSet};

use super::cleaning::Priorities;
use super::table::{Phase, Program, State};
use super::{Priority, Programs};
use crate::machine::Place;

impl Programs<'_> {
    /// Checks what is known about signals, copies and replacements of one program.
    fn check_replacement(&self, place: Place, program: &Program) {
        assert!(!program.handled.has(Signal::KILL), "{place:?} handles 9");
        if program.state == State::Running {
            let unhandled = program.pending.minus(program.handled);
            assert_eq!(unhandled, SignalSet::EMPTY, "what waits for {place:?}");
            assert_eq!(program.copying, None, "{place:?} runs, but is not complete");
        }
        let creator = program.creator.and_then(|creator| self.table.get(creator));
        if program.copying.is_some() {
            assert_eq!(creator.unwrap().first, program.first);
        }
        if program.is_hidden {
            let creator = creator.unwrap();
            let is_next = creator.replacement.is_some_and(|new| new.new == place);
            let is_ending = matches!(creator.state, State::Ending(_));
            assert!(is_next || is_ending, "nobody knows {place:?}");
            assert!(is_ending || program.state == State::New, "{place:?}");
        }
        if let Some(replacement) = program.replacement {
            assert_eq!(program.state, State::Running, "{place:?} is replaced");
            assert_eq!(program.kept, None, "{place:?} waits and is replaced");
            assert!(!program.is_fixed(), "{place:?} cannot be replaced");
            let new = self.table.get(replacement.new).unwrap();
            assert!(new.is_hidden && new.first == program.first);
            assert_eq!(new.creator, Some(place));
        }
    }

    /// Checks all lists and counts. This holds after every message and after every step.
    ///
    /// # Panics
    /// If two notes contradict each other.
    pub(super) fn check(&self) {
        self.table.check();
        let place = |item: &u32| Place::from_number(*item).unwrap();
        let queue = |item: u32| self.table.queue_links(item);
        let stopping: Vec<Place> = self.stopping.items(queue).iter().map(place).collect();
        let cleaning: Vec<Place> = self.cleaning.items(queue).iter().map(place).collect();
        let announcing = self
            .announcing
            .items(|item| self.table.announcing_links(item));
        let announcing: BTreeSet<Place> = announcing.iter().map(place).collect();

        let mut priorities = Priorities::NONE;
        for (place, program) in self.table.iter() {
            assert!(program.number.get() < self.next_number, "a number too high");
            let has_none = program.children.is_empty() && program.results.is_empty();
            let (stops, cleans) = match program.state {
                State::Ending(Phase::Children) => (true, false),
                State::Ending(Phase::Waiting) => {
                    assert!(!program.children.is_empty(), "{place:?} waits for nobody");
                    assert!(program.results.is_empty());
                    (false, false)
                }
                State::Ending(_) => {
                    assert!(has_none, "{place:?} is cleaned before its own programs");
                    (false, true)
                }
                _ => (false, program.replacement.is_some()),
            };
            self.check_replacement(place, program);
            assert_eq!(stopping.contains(&place), stops, "{place:?}");
            assert_eq!(cleaning.contains(&place), cleans, "{place:?}");

            let announces = program.next_announcement().is_some();
            assert_eq!(announcing.contains(&place), announces, "{place:?}");
            if announces {
                priorities.add(program.priority);
            }
            let creator = program.creator.and_then(|creator| self.table.get(creator));
            let may_get = creator.is_none_or(|creator| creator.may_inspect);
            assert!(may_get || !program.may_inspect, "nobody let {place:?} look");
            let has_mark = creator.is_some_and(|creator| creator.is_untrusted);
            if program.state == State::Running && has_mark {
                let may_lack_it = program.has_begun_in_trust;
                assert!(program.is_untrusted || may_lack_it, "{place:?} is trusted");
            }
            if program.replacement.is_some() {
                priorities.add(program.priority);
            }
            if creator.is_none() {
                let name = program.name.map(|name| name.words());
                assert_eq!(name, Some([0x7469_6e69, 0, 0]), "the name of `init`");
                assert!(program.may_inspect && !program.is_untrusted);
            }
            if let State::Ending(_) = program.state
                && program.is_first
            {
                priorities.add(creator.map_or(Priority::INIT, |creator| creator.priority));
            }
            match creator {
                None => assert_eq!(program.number, ProgramNumber::INIT),
                // Nobody runs under a creator whose own programs have all been stopped.
                Some(creator) => match creator.state {
                    State::Running | State::Ending(Phase::Children) => {}
                    State::Ending(_) => {
                        assert!(matches!(program.state, State::Ending(_)), "{place:?}");
                    }
                    other => panic!("the creator of {place:?} is {other:?}"),
                },
            }
        }
        assert_eq!(self.priorities, priorities, "who waits for work");
        let has_work = !(stopping.is_empty() && cleaning.is_empty() && announcing.is_empty());
        assert_eq!(self.work_priority().is_some(), has_work);
    }
}
