//! A model of `docs/spec/copies.md`, for the random sequences in `copy_sequences.rs`.
//!
//! It knows only what these sequences use, but that exactly: each Page of each program with its
//! contents, what counts for it, what it may do, and which signals wait. It does not predict in
//! which order the steps of an end come. The sequences look at all programs after each step, check
//! that the page allows what has happened, and tell the model.

use std::collections::{BTreeMap, BTreeSet};
use std::vec::Vec;

use protocol::memory::{Access, PAGE_SIZE, STACK_START};
use protocol::programs::{Signal, SignalSet};

/// How far a program has come in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Life {
    New,
    Running,
    /// Running for all others, but it has no Thread until its new contents are there.
    Replacing,
    Ending,
    Ended,
}

/// A Page of a program.
#[derive(Clone, Copy, Debug)]
pub(super) struct Page {
    pub(super) access: Access,
    /// Where its contents are. `None` if it was in a share that has ended.
    pub(super) cell: Option<usize>,
    /// The share from which it comes, if another program shares it.
    pub(super) share: Option<u64>,
    /// Whether the program has got it for a write after the end of the share.
    pub(super) is_late: bool,
}

/// The memory of a program, without what is the same for all.
#[derive(Clone, Debug, Default)]
pub(super) struct Body {
    /// By the number of the Page.
    pub(super) pages: BTreeMap<u64, Page>,
    /// The Pages of the stack that were used.
    pub(super) stack: BTreeMap<u64, usize>,
    /// The kind of the Thread, which goes with the memory.
    pub(super) avx512: bool,
    /// What counts for the archive, which only `init` has.
    pub(super) archive: u64,
}

impl Body {
    /// Returns whether these Pages are in no range.
    pub(super) fn is_free(&self, first: u64, count: u64) -> bool {
        self.pages.range(first..first + count).next().is_none()
    }

    /// The lowest place from `first` on where so many Pages are free.
    pub(super) fn free_place(&self, first: u64, count: u64) -> u64 {
        let mut place = first;
        while let Some((used, _)) = self.pages.range(place..place + count).next_back() {
            place = used + 1;
        }
        place
    }

    /// How many PageTables these Pages need. They come in the order of their addresses.
    fn tables(pages: impl Iterator<Item = u64>) -> u64 {
        let mut last = [None; 3];
        let mut count = 0;
        for page in pages {
            for (level, last) in (1..=3).zip(&mut last) {
                let table = page >> (9 * level);
                if last.replace(table) != Some(table) {
                    count += 1;
                }
            }
        }
        count
    }

    /// How many Pages count for this memory and the program itself.
    pub(super) fn count(&self) -> u64 {
        let tables = Self::tables(self.pages.keys().copied());
        let mut shares: BTreeMap<u64, u64> = BTreeMap::new();
        let mut own = 0;
        for page in self.pages.values() {
            if let Some(share) = page.share {
                *shares.entry(share).or_default() += 1;
            }
            own += u64::from(page.share.is_none() || page.is_late);
        }
        let rooms: u64 = shares.values().map(|count| 2 * count.div_ceil(127)).sum();
        80 + self.archive + own + 2 * tables + rooms
    }

    /// How many more count for the PageTables of these Pages.
    pub(super) fn more_tables(&self, first: u64, count: u64) -> u64 {
        let mut all: BTreeSet<u64> = self.pages.keys().copied().collect();
        let before = Self::tables(all.iter().copied());
        all.extend(first..first + count);
        2 * (Self::tables(all.into_iter()) - before)
    }
}

/// Some Pages that one program shares with another one.
#[derive(Clone, Debug)]
pub(super) struct Share {
    pub(super) owner: u64,
    pub(super) borrower: u64,
    pub(super) first: u64,
    pub(super) count: u64,
    pub(super) access: Access,
    pub(super) is_mapped: bool,
}

#[derive(Clone, Debug)]
pub(super) struct Program {
    pub(super) creator: u64,
    /// The first program of its pot.
    pub(super) first: u64,
    /// That of the pot, if it is the first one.
    pub(super) limit: u64,
    pub(super) priority: u64,
    pub(super) life: Life,
    /// The address for the next `copy`, if it is a copy that is not complete.
    pub(super) copying: Option<u64>,
    /// Words 2 to 4 of `wait`, unless it ends only because of a program above it.
    pub(super) how: Option<[u64; 3]>,
    pub(super) body: Body,
    /// The program that takes its place, with its memory.
    pub(super) next: Option<(u64, Body)>,
    /// How many Pages counted for it at the last look.
    pub(super) listed: u64,
    /// Which of the names it may connect to and offer.
    pub(super) names: BTreeMap<&'static str, (bool, bool)>,
    pub(super) may_copy: bool,
    pub(super) inspects: bool,
    pub(super) is_untrusted: bool,
    /// Whether it has got something from `init` that only one program can have.
    pub(super) has_gift: bool,
    pub(super) name: Option<&'static str>,
    pub(super) handled: SignalSet,
    pub(super) pending: SignalSet,
    pub(super) group: u64,
    pub(super) offers: BTreeSet<&'static str>,
    pub(super) servers: BTreeSet<u64>,
    pub(super) objects: usize,
    /// Its Notification.
    pub(super) listens: Option<u64>,
    pub(super) watched: BTreeSet<u64>,
    /// What it waits for: a program, or 0 for any.
    pub(super) waits: Option<u64>,
}

#[derive(Debug)]
pub(super) struct Model {
    pub(super) programs: BTreeMap<u64, Program>,
    /// The numbers of the programs that are about to take the place of another one.
    pub(super) hidden: BTreeMap<u64, Program>,
    pub(super) next: u64,
    /// The contents of all Pages.
    pub(super) cells: Vec<u64>,
    pub(super) shares: BTreeMap<u64, Share>,
    /// All programs with a result, in the order in which they were Ended.
    pub(super) ended: Vec<u64>,
    /// Who has to hear something with this message or step.
    pub(super) must_hear: BTreeSet<u64>,
    /// Who can also hear something, because the page leaves it open.
    pub(super) may_hear: BTreeSet<u64>,
}

impl Model {
    pub(super) fn new(limit: u64) -> Self {
        let mut model = Self {
            programs: BTreeMap::new(),
            hidden: BTreeMap::new(),
            next: 1,
            cells: Vec::new(),
            shares: BTreeMap::new(),
            ended: Vec::new(),
            must_hear: BTreeSet::new(),
            may_hear: BTreeSet::new(),
        };
        model.add(0, None, limit, 62, false);
        let init = model.at(1);
        init.life = Life::Running;
        (init.may_copy, init.inspects) = (true, true);
        init.name = Some("init");
        init.body.archive = 9;
        for name in ["a", "b"] {
            init.names.insert(name, (true, true));
        }
        model
    }

    /// Adds a new program, in a pot of its own or in that of the one at `first`.
    pub(super) fn add(
        &mut self,
        creator: u64,
        first: Option<u64>,
        limit: u64,
        priority: u64,
        avx512: bool,
    ) -> u64 {
        let number = self.next;
        self.next += 1;
        let above = self.programs.get(&creator);
        let program = Program {
            creator,
            first: first.unwrap_or(number),
            limit,
            priority,
            life: Life::New,
            copying: None,
            how: None,
            body: Body {
                avx512,
                ..Body::default()
            },
            next: None,
            listed: 80,
            names: BTreeMap::new(),
            may_copy: false,
            inspects: false,
            is_untrusted: above.is_some_and(|above| above.is_untrusted),
            has_gift: false,
            name: None,
            handled: SignalSet::EMPTY,
            pending: SignalSet::EMPTY,
            group: number,
            offers: BTreeSet::new(),
            servers: BTreeSet::new(),
            objects: 0,
            listens: None,
            watched: BTreeSet::new(),
            waits: None,
        };
        self.programs.insert(number, program);
        number
    }

    pub(super) fn at(&mut self, number: u64) -> &mut Program {
        self.programs.get_mut(&number).expect("a program")
    }

    pub(super) fn life(&self, number: u64) -> Option<Life> {
        self.programs.get(&number).map(|program| program.life)
    }

    /// Whether it runs for all others.
    pub(super) fn runs(&self, number: u64) -> bool {
        matches!(self.life(number), Some(Life::Running | Life::Replacing))
    }

    /// Whether it is New, and all requests for new programs work with it.
    pub(super) fn is_ready(&self, number: u64) -> bool {
        self.programs
            .get(&number)
            .is_some_and(|program| program.life == Life::New && program.copying.is_none())
    }

    pub(super) fn is_child(&self, creator: u64, number: u64) -> bool {
        let program = self.programs.get(&number);
        program.is_some_and(|program| program.creator == creator)
    }

    pub(super) fn children(&self, creator: u64) -> Vec<u64> {
        let programs = self.programs.iter();
        let children = programs.filter(|(_, program)| program.creator == creator);
        children.map(|(number, _)| *number).collect()
    }

    /// Whether it can be neither copied nor replaced.
    pub(super) fn is_fixed(&self, number: u64) -> bool {
        let program = &self.programs[&number];
        number == 1 || program.has_gift || !program.offers.is_empty()
    }

    /// Whether `copy`, `become` and `create_here` are allowed.
    pub(super) fn may_copy(&self, number: u64) -> bool {
        self.programs[&number].may_copy && !self.is_fixed(number)
    }

    /// How many Pages count for the programs that this one has started with `create`.
    pub(super) fn given(&self, who: u64) -> u64 {
        let programs = self.programs.iter();
        let given = programs
            .filter(|(number, program)| program.creator == who && program.first == **number);
        let counts = given.map(|(_, program)| match program.life {
            Life::Ended => 80,
            _ => program.limit,
        });
        counts.sum()
    }

    pub(super) fn members(&self, first: u64) -> Vec<u64> {
        let programs = self.programs.iter();
        let members = programs.filter(|(_, program)| program.first == first);
        members.map(|(number, _)| *number).collect()
    }

    /// What counts for the whole pot of this program, at least and at most. Only while a program
    /// ends in the middle of `become`, nobody can see how much of its new contents is left.
    pub(super) fn pot(&self, number: u64) -> (u64, u64) {
        let members = self.members(self.programs[&number].first).into_iter();
        members.fold((0, 0), |(least, most), member| {
            let program = &self.programs[&member];
            let next = program.next.as_ref().map_or(0, |(_, body)| body.count());
            let (own, open) = match program.life {
                Life::New | Life::Running => (program.body.count() + self.given(member), 0),
                Life::Replacing => (program.listed, 0),
                Life::Ending => (program.listed.max(80), next),
                Life::Ended => (80, 0),
            };
            (least + own, most + own + open)
        })
    }

    pub(super) fn limit(&self, number: u64) -> u64 {
        self.programs[&self.programs[&number].first].limit
    }

    /// Whether so many more Pages fit into the pot, for certain.
    pub(super) fn fits(&self, number: u64, more: u64) -> bool {
        self.pot(number).1 + more <= self.limit(number)
    }

    /// Whether they fit, or perhaps do.
    pub(super) fn may_fit(&self, number: u64, more: u64) -> bool {
        self.pot(number).0 + more <= self.limit(number)
    }

    /// Whether `who` may send signals to `other`.
    pub(super) fn may_send(&self, who: u64, other: u64) -> bool {
        self.programs.get(&other).is_some_and(|program| {
            self.programs[&who].first == program.first || self.is_child(who, program.first)
        })
    }

    /// Whether `who` may share memory with `other`.
    pub(super) fn is_partner(&self, who: u64, other: u64) -> bool {
        self.runs(other)
            && (self.is_child(who, other)
                || self.programs[&other].servers.contains(&who)
                || self.programs[&who].servers.contains(&other))
    }

    pub(super) fn new_cell(&mut self, value: u64) -> usize {
        self.cells.push(value);
        self.cells.len() - 1
    }

    /// Copies all Pages of `who` from the address `from` to `to` into its copy. Returns how many
    /// there were.
    pub(super) fn copy_part(&mut self, who: u64, copy: u64, from: u64, to: u64) -> u64 {
        let is_in = |page: &u64| (from..to).contains(&(page * PAGE_SIZE));
        let body = self.programs[&who].body.clone();
        let mut count = 0;
        for (number, page) in body.pages.iter().filter(|(number, _)| is_in(number)) {
            if page.share.is_none() {
                let cell = self.new_cell(self.cells[page.cell.expect("its own Page")]);
                let page = Page {
                    cell: Some(cell),
                    ..*page
                };
                self.at(copy).body.pages.insert(*number, page);
                count += 1;
            }
        }
        for (number, cell) in body.stack.iter().filter(|(number, _)| is_in(number)) {
            let cell = self.new_cell(self.cells[*cell]);
            self.at(copy).body.stack.insert(*number, cell);
            count += 1;
        }
        count
    }

    /// How many Pages, with PageTables, a copy of `who` needs from this address on. It is enough to
    /// know this roughly.
    pub(super) fn rest_of_copy(&self, who: u64, from: u64) -> u64 {
        let body = &self.programs[&who].body;
        let own = body.pages.range(from / PAGE_SIZE..);
        let own = own.filter(|(_, page)| page.share.is_none()).count();
        match own {
            0 => 0,
            _ => u64::try_from(own).unwrap() + body.count() - 80,
        }
    }

    /// A share ends. The borrower keeps its range without the Pages.
    pub(super) fn end_share(&mut self, number: u64) {
        let share = self.shares.remove(&number).expect("a share");
        if let Some(borrower) = self.programs.get_mut(&share.borrower) {
            let pages = borrower.body.pages.values_mut();
            for page in pages.filter(|page| page.share == Some(number)) {
                page.cell = None;
            }
        }
    }

    pub(super) fn end_shares(&mut self, is_over: impl Fn(&Share) -> bool) {
        let shares = self.shares.iter();
        let ends = shares.filter(|(_, share)| is_over(share));
        for share in ends.map(|(share, _)| *share).collect::<Vec<_>>() {
            self.end_share(share);
        }
    }

    /// Whether the owner of a share is losing its memory, so that the share ends at some moment.
    pub(super) fn is_fading(&self, share: u64) -> bool {
        self.shares
            .get(&share)
            .is_some_and(|share| self.life(share.owner) != Some(Life::Running))
    }

    /// Takes Pages away from a program.
    pub(super) fn unmap(&mut self, who: u64, first: u64, count: u64) {
        let is_hit = |share: &Share| {
            share.owner == who && share.first < first + count && first < share.first + share.count
        };
        self.end_shares(is_hit);
        let body = &mut self.at(who).body;
        let borrowed = body.pages.range(first..first + count);
        let borrowed: BTreeSet<u64> = borrowed.filter_map(|(_, page)| page.share).collect();
        body.pages.retain(|number, page| match page.share {
            Some(share) => !borrowed.contains(&share),
            None => !(first..first + count).contains(number),
        });
        for share in borrowed {
            if let Some(share) = self.shares.get_mut(&share) {
                share.is_mapped = false;
            }
        }
    }

    /// A program loses its Thread, by itself or with a signal, or somebody stops it.
    pub(super) fn end(&mut self, number: u64, how: [u64; 3]) {
        let program = self.at(number);
        if !matches!(program.life, Life::Ending | Life::Ended) {
            (program.life, program.how) = (Life::Ending, Some(how));
        }
    }

    /// The same, by a signal.
    fn end_by(&mut self, number: u64, signal: Signal) {
        self.end(number, [3 + 256 * signal.get(), 0, 0]);
    }

    /// A signal arrives at a program.
    pub(super) fn signal(&mut self, number: u64, signal: Signal) {
        let program = self.at(number);
        let is_kill = signal.get() == 9;
        let ends = match program.life {
            Life::Ending | Life::Ended => false,
            Life::New => {
                if !is_kill {
                    program.pending = program.pending.with(signal);
                }
                is_kill
            }
            Life::Running | Life::Replacing if program.handled.has(signal) => {
                let is_new = !program.pending.has(signal);
                program.pending = program.pending.with(signal);
                if is_new && program.listens.is_some() {
                    self.must_hear.insert(number);
                }
                // The page leaves open what a second one of the same number does.
                self.may_hear.insert(number);
                false
            }
            Life::Running | Life::Replacing => signal.get() != 17,
        };
        self.may_hear.insert(number);
        if ends {
            self.end_by(number, signal);
        }
    }

    /// The root program tells the creator that one of its programs is Ended.
    pub(super) fn tell_creator(&mut self, creator: u64) {
        if self.runs(creator) {
            self.signal(creator, Signal::new(17).unwrap());
            // The Notification is signalled in both cases.
            if self.programs[&creator].listens.is_some() {
                self.must_hear.insert(creator);
            }
        }
    }

    /// Compares the signals that wait with a set. Those that are not in it end the program, by
    /// the lowest one, or are lost. Returns whether it goes on.
    pub(super) fn settle_signals(&mut self, number: u64, handled: SignalSet) -> bool {
        let kept = handled.without(Signal::new(9).unwrap());
        let program = self.at(number);
        let lost = program.pending.minus(kept);
        program.pending = program.pending.common(kept);
        program.handled = kept;
        let lowest = lost.without(Signal::new(17).unwrap()).lowest();
        if let Some(signal) = lowest {
            self.end_by(number, signal);
        }
        lowest.is_none()
    }

    /// The first result for `who`, of this program or for 0 of any.
    pub(super) fn first_result(&self, who: u64, wanted: u64) -> Option<u64> {
        let mut ended = self.ended.iter().copied();
        ended.find(|ended| self.is_child(who, *ended) && (wanted == 0 || wanted == *ended))
    }

    /// Nothing is left of a program, not even its number.
    pub(super) fn forget(&mut self, number: u64) {
        self.programs.remove(&number);
        self.ended.retain(|ended| *ended != number);
    }

    /// Finds the cell of a Page of its own or of its stack, for `fill`. The outer `None` is for a
    /// Page that is not its own, and the inner one for a Page of the stack that it has not used.
    pub(super) fn own_cell(&self, who: u64, page: u64) -> Option<Option<usize>> {
        let body = &self.programs[&who].body;
        let stack = STACK_START / PAGE_SIZE;
        if (stack..stack + 64).contains(&page) {
            return Some(body.stack.get(&page).copied());
        }
        let page = body.pages.get(&page)?;
        page.share.is_none().then_some(page.cell)
    }
}
