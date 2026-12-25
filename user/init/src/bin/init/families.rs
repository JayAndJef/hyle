//! Programs that start others, and as many programs as there can be.

use alloc::vec::Vec;

use orders::{FAMILY, Order, failure, name, post};
use protocol::memory::{Access, Limit, PAGE_SIZE, PROGRAM_PAGES, SharedAccess};
use protocol::programs::{Ending, MAX_PROGRAMS, Permission, Priority, StartAddress};
use protocol::{Error, ProgramNumber};

use crate::{HELPER, Init, LOWEST, NOWHERE, passed};

/// The limit of a program that gives all that it has left to a child.
const GENEROUS: u64 = 1000;

/// The limit of the first program of a family, in Pages. Those of its children come out of it.
const LEADER: u64 = 5000;

/// How many programs there have to be at once if the RAM allows it.
const MANY: usize = 300;

impl Init {
    /// A program gives a part of its limit to a child, and gets it back.
    pub fn give_away(&self) {
        let before = self.root.usage().unwrap();
        self.expect(self.start_with(Order::GiveAway, GENEROUS, HELPER), 0);
        assert_eq!(self.root.usage(), Ok(before));
        passed!("a program can give its children what it has left, and gets it back");
    }

    /// A program ends, and with it a family of three generations.
    pub fn end_family(&mut self) {
        let root = self.root;
        let not_found = failure(Error::NotFound);
        // The archive is no range, so it cannot be shared.
        let pages = (self.helper.len() as u64).div_ceil(PAGE_SIZE);
        let file = root.map(pages, Access::ReadWrite).unwrap();
        file.write(0, self.helper).unwrap();
        // It waits for a service that only the youngest program will offer.
        let services = [(name(FAMILY), Permission::Connect)];
        let client = self.load(self.helper, orders::LIMIT, HELPER, &services);
        let client = client.unwrap();
        let order = Order::LoseFamily.encode();
        assert_eq!(root.begin(client.program, client.start, order), Ok(()));
        self.settle();
        let ram = self.free_ram();
        let used = root.usage().unwrap().used;

        let services = [
            (name(post::SERVICE), Permission::Connect),
            (name(FAMILY), Permission::Offer),
        ];
        let leader = self.load(self.helper, LEADER, HELPER, &services).unwrap();
        let order = Order::Lead(HELPER).encode();
        assert_eq!(root.begin(leader.program, leader.start, order), Ok(()));
        let leader = leader.program;
        assert_eq!(root.usage().unwrap().used, used + LEADER);
        let share = root.share(&file, SharedAccess::Read, leader).unwrap();
        self.send(leader, [share, self.helper.len() as u64]);
        self.settle();
        // All of them are there, and wait.
        let service = root.connect(name(FAMILY), &mut self.slots).unwrap();
        let youngest = service.server().unwrap();
        assert_eq!(root.watch(youngest), Ok(()));
        assert_eq!(root.next_gone(), Ok(None));
        // What they give each other does not count here.
        assert_eq!(root.usage().unwrap().used, used + LEADER);

        self.send(leader, [0; 2]);
        let ending = root.wait(leader);
        // From here on, everything is gone, and nothing has to be waited for.
        let used_after = root.usage().unwrap().used;
        let ram_after = self.free_ram();
        let Ok(Ending::Exited { code }) = ending else {
            panic!("{ending:?}");
        };
        // The client may have ended meanwhile. Then only its result still counts.
        let client_ended = orders::LIMIT - PROGRAM_PAGES;
        assert!(
            used_after == used || used_after + client_ended == used,
            "{used} Pages counted before, {used_after} after"
        );
        assert!(ram_after >= ram, "{ram} Pages before, {ram_after} after");
        assert_eq!(root.next_gone(), Ok(Some(youngest)));
        let missing = root.connect(name(FAMILY), &mut self.slots);
        assert_eq!(missing.unwrap_err(), not_found);
        // Nobody gets their results: one had ended before, one was running, and one was new.
        for number in orders::split(code) {
            let child = ProgramNumber::new(number).unwrap();
            assert_eq!(root.wait(child), Err(not_found));
        }
        self.expect(client.program, 0);
        assert_eq!(root.usage().unwrap().used + orders::LIMIT, used);
        self.hang_up(&service);
        assert_eq!(root.unmap(file), Ok(()));
        passed!("a program ends with its children and theirs, and all their memory is free");
    }

    /// Makes as many programs as there can be, and lets most of them run at the same time.
    /// `running` programs exist already.
    pub fn reach_count_of_programs(&self, running: u64) {
        let root = self.root;
        let limit = Limit::new(PROGRAM_PAGES).unwrap();
        let lowest = Priority::new(LOWEST).unwrap();
        self.settle();
        let ram = self.free_ram();
        // The heap must not grow, so this uses what the measurement has freed.
        let mut programs = Vec::with_capacity(MAX_PROGRAMS as usize);
        let used = root.usage().unwrap().used;
        let refused = loop {
            match root.create(limit, lowest, false) {
                Ok(program) => programs.push(program),
                Err(refused) => break refused,
            }
        };
        let count = programs.len() as u64;
        // With less than 1.25 GiB, the RAM runs out first. `xtask` boots with 160 MiB, so in
        // QEMU nobody ever sees `LimitReached` here. That is left to the tests of the root
        // program on the host.
        let reason = if count + running == MAX_PROGRAMS {
            Error::LimitReached
        } else {
            Error::OutOfMemory
        };
        assert_eq!(refused, failure(reason), "after {count} programs");
        // Each one needs 80 Pages, and a few can be left over in each piece of RAM.
        let is_enough = programs.len() >= MANY || ram < MANY as u64 * (PROGRAM_PAGES + 8);
        assert!(is_enough, "only {count} programs with {ram} Pages");
        assert!(count + running > 128, "only {count} programs");
        let given = count * PROGRAM_PAGES;
        assert_eq!(root.usage().unwrap().used, used + given);

        // They begin where nothing is, each one at a place of its own. None of them runs before
        // `init` waits, so all are there at once. The address of its crash tells them apart.
        let place = |index: usize| NOWHERE + index as u64 * PAGE_SIZE;
        for (index, program) in programs.iter().enumerate() {
            // It would never end.
            let too_early = root.wait(*program);
            assert_eq!(too_early, Err(failure(Error::NotAllowed)));
            // Some never begin.
            if index % 8 != 0 {
                let start = StartAddress::new(place(index)).unwrap();
                assert_eq!(root.begin(*program, start, 0), Ok(()));
            }
        }
        for (index, program) in programs.into_iter().enumerate() {
            if index % 8 == 0 {
                self.stop(program);
            } else {
                self.expect_forbidden(program, place(index)..place(index) + 1);
            }
        }
        assert_eq!(root.usage().unwrap().used, used);
        passed!("{count} new programs at once, and each one ends for itself");
    }
}
