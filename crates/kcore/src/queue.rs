//! The queues of the Threads that are Ready: one for each priority.
//!
//! A queue is not one list. Whether a Thread is covered depends on the share that pays
//! for it, and all Threads of a share can become covered at once. So the kernel sorts
//! them into **groups** by who pays, and each queue consists of one [ring]
//! for each group. To pass over a group takes one look at its mark.
//!
//! **Tickets** say what the order in the whole queue is. A Thread that joins at the back
//! gets the next higher number, and one that joins at the front the next lower one. So
//! the tickets rise in each ring, and the first Thread of some groups is the one with
//! the lowest ticket among the first ones of their rings.
//!
//! | Bytes of a Thread | Hold, while it is Ready |
//! |---|---|
//! | 600 | Its ticket |
//! | 608 | Its [`Group`], plus 1 |
//!
//! `docs/design/threads.md` explains why. The functions here keep rules 16 and 28 of the
//! invariants.

use crate::addr::{PhysAddr, SizeBits};
use crate::mem::Window;
use crate::ring;
use crate::share::{Number, SHARES};
use crate::slot::{decode_address, encode_address};
use crate::thread::{PREVIOUS, Priority, load_priority};

/// Where in a Thread its ticket is.
const TICKET: u64 = 600;
/// Where its group is.
const GROUP: u64 = 608;

/// How many priorities there are, and so how many queues.
const PRIORITIES: usize = 64;

/// How many words it takes to have one bit for each group.
const WORDS: usize = 3;
/// Which of them has the groups of [`Group::servers`].
const SERVERS: usize = 1;

/// The first ticket at the back. About as many numbers are above it as below.
const FIRST_TICKET: u64 = 1 << 63;

/// Threads for which the same share stands in the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Group(u64);

impl Group {
    /// The Threads for which no share stands. They are never covered.
    pub(crate) const NOBODY: Self = Self(128);

    /// Returns the group of the Threads that use this share.
    pub(crate) const fn own(share: Number) -> Self {
        Self(share.get())
    }

    /// Returns the group of the servers that this share pays for as that of their client.
    pub(crate) const fn servers(share: Number) -> Self {
        Self(share.get().saturating_add(SHARES))
    }

    /// Returns the share that stands for the group, and whether that is the one of a client.
    pub(crate) fn share(self) -> Option<(Number, bool)> {
        match self.0.checked_sub(SHARES) {
            // It is at least 64, so it is the group of the servers of a client.
            Some(number) => Some((Number::new(number)?, true)),
            None => Some((Number::new(self.0)?, false)),
        }
    }

    /// The one with the lowest number.
    pub(crate) const FIRST: Self = Self(0);

    /// Returns the group with the next number.
    pub(crate) fn next(self) -> Option<Self> {
        (self != Self::NOBODY).then_some(Self(self.0.saturating_add(1)))
    }

    /// Returns what a Ready Thread of this group stores: the number plus 1.
    pub(crate) const fn stored(self) -> u64 {
        self.0.saturating_add(1)
    }

    /// Returns the position of the word with the bit for this group.
    fn word(self) -> usize {
        // At most 2, so it always fits.
        usize::try_from(self.0 / 64).unwrap_or(0)
    }

    /// Returns the bit for this group in that word.
    const fn bit(self) -> u64 {
        1 << (self.0 % 64)
    }
}

/// A set of groups, with one bit for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Groups([u64; WORDS]);

impl Groups {
    /// No group.
    const NONE: Self = Self([0; WORDS]);
    /// Every group.
    pub(crate) const ALL: Self = Self([u64::MAX; WORDS]);

    /// Returns the groups that are covered if these shares have time left, with one bit for
    /// each share. Nobody pays for the last group.
    pub(crate) const fn covered(has_time: u64) -> Self {
        Self([has_time, has_time, 0])
    }

    /// Reports whether a group is in the set.
    pub(crate) fn contains(self, group: Group) -> bool {
        self.word(group.word()) & group.bit() != 0
    }

    /// Returns one of the words.
    fn word(self, position: usize) -> u64 {
        self.0.get(position).copied().unwrap_or(0)
    }

    /// Adds a group, or takes it out.
    fn set(&mut self, group: Group, is_in: bool) {
        if let Some(word) = self.0.get_mut(group.word()) {
            if is_in {
                *word |= group.bit();
            } else {
                *word &= !group.bit();
            }
        }
    }
}

/// An end of a queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// Where the Thread is that runs next.
    Front,
    /// Where the Thread is that runs last.
    Back,
}

/// The Threads that are Ready.
#[derive(Debug)]
pub(crate) struct Queues {
    /// The first Thread of [`Group::NOBODY`] for each priority. Stored like a link, so
    /// that a queue needs only one word here.
    nobody: [u64; PRIORITIES],
    /// Where the RAM starts that holds the same for all other groups: 64 words for each.
    /// They are too many for the kernel's own variables. `None` if boot has given none:
    /// then no share can stand for a Thread, and no Thread is in these groups.
    others: Option<PhysAddr>,
    /// Which groups have a Thread, for each priority.
    filled: [Groups; PRIORITIES],
    /// Bit `n` is set if any group has a Thread with the priority `n`. So the highest
    /// one is found in one instruction.
    ready: u64,
    /// The lowest ticket of all, for the last Thread that joined at the front.
    front: u64,
    /// The next ticket at the back.
    back: u64,
}

/// The fields of a Ready Thread, as they are stored. For `check_all`, which must not
/// stop at a wrong value.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RawTicket {
    /// Its place in the queue.
    pub ticket: u64,
    /// The number of its [`Group`] plus 1, or 0 if it is in no queue.
    pub group: u64,
}

/// Reads the ticket and the group of a Thread without checks.
pub(crate) fn load_raw_ticket(mem: &Window, thread: PhysAddr) -> RawTicket {
    RawTicket {
        ticket: mem.read_word(thread.plus(TICKET)),
        group: mem.read_word(thread.plus(GROUP)),
    }
}

impl Queues {
    /// The size of the RAM for the first Threads: 64 words for each of 128 groups. It is a
    /// power of two, so boot can take it in one piece.
    pub(crate) const RAM: SizeBits = SizeBits::new(16).unwrap();

    /// No Thread is Ready.
    pub(crate) const EMPTY: Self = Self {
        nobody: [0; PRIORITIES],
        others: None,
        filled: [Groups::NONE; PRIORITIES],
        ready: 0,
        front: FIRST_TICKET,
        back: FIRST_TICKET,
    };

    /// Gives RAM for the first Threads of all groups but [`Group::NOBODY`]. It must be
    /// clear, and [`Queues::RAM`] says how much it is.
    ///
    /// # Panics
    /// If there is such RAM already.
    pub(crate) fn use_ram(&mut self, start: PhysAddr) {
        assert!(self.others.is_none(), "the queues have their RAM already");
        self.others = Some(start);
    }

    /// Returns the word in RAM that names the first Thread of a ring. `None` for
    /// [`Group::NOBODY`], whose words are here, and if there is no such RAM.
    fn word_in_ram(&self, priority: Priority, group: Group) -> Option<PhysAddr> {
        if group == Group::NOBODY {
            return None;
        }
        let position = group.0.saturating_mul(64).saturating_add(priority.get());
        Some(self.others?.plus(position.saturating_mul(8)))
    }

    /// Returns the first Thread of a ring.
    pub(crate) fn first(&self, mem: &Window, priority: Priority, group: Group) -> Option<PhysAddr> {
        let stored = match self.word_in_ram(priority, group) {
            Some(word) => mem.read_word(word),
            None if group == Group::NOBODY => *self.nobody.get(priority.index())?,
            None => 0,
        };
        decode_address(stored, SizeBits::THREAD)
    }

    /// Changes where a ring begins, and its marks with it. Nothing else changes any of
    /// them.
    fn set_first(
        &mut self,
        mem: &mut Window,
        priority: Priority,
        group: Group,
        thread: Option<PhysAddr>,
    ) {
        let is_possible = group == Group::NOBODY || self.others.is_some();
        assert!(is_possible, "there is no RAM for {group:?}");
        if let Some(word) = self.word_in_ram(priority, group) {
            mem.write_word(word, encode_address(thread));
        } else if let Some(first) = self.nobody.get_mut(priority.index()) {
            *first = encode_address(thread);
        }
        if let Some(filled) = self.filled.get_mut(priority.index()) {
            filled.set(group, thread.is_some());
            if *filled == Groups::NONE {
                self.ready &= !priority.bit();
            } else {
                self.ready |= priority.bit();
            }
        }
    }

    /// Returns the groups that have a Thread with this priority.
    pub(crate) fn filled(&self, priority: Priority) -> Groups {
        let filled = self.filled.get(priority.index()).copied();
        filled.unwrap_or(Groups::NONE)
    }

    /// Reports whether the queue of a priority is marked as not empty.
    pub(crate) const fn is_marked(&self, priority: Priority) -> bool {
        self.ready & priority.bit() != 0
    }

    /// Returns the lowest ticket that a Thread can have, and the first one above all.
    pub(crate) const fn tickets(&self) -> (u64, u64) {
        (self.front, self.back)
    }

    /// Returns the RAM that [`Queues::use_ram`] has set.
    pub(crate) const fn ram(&self) -> Option<PhysAddr> {
        self.others
    }

    /// Returns the first Thread of the highest priority that has one in these groups,
    /// and that priority.
    ///
    /// Looks at up to 64 priorities, and for one of them at the first Thread of each
    /// group.
    pub(crate) fn best(&self, mem: &Window, among: Groups) -> Option<(Priority, PhysAddr)> {
        let mut left = self.ready;
        while let Some(priority) = highest(left) {
            if let Some(thread) = self.first_among(mem, priority, among) {
                return Some((priority, thread));
            }
            left &= !priority.bit();
        }
        None
    }

    /// Returns the Thread with the lowest ticket in the rings of one priority and of
    /// these groups. In each ring that is the first one.
    fn first_among(&self, mem: &Window, priority: Priority, among: Groups) -> Option<PhysAddr> {
        let filled = self.filled(priority);
        let mut best = None;
        let mut lowest = u64::MAX;
        let mut position: usize = 0;
        while position < WORDS {
            let mut left = filled.word(position) & among.word(position);
            while left != 0 {
                let group = group_at(position, left);
                left &= !group.bit();
                if let Some(thread) = self.first(mem, priority, group) {
                    let ticket = mem.read_word(thread.plus(TICKET));
                    // No ticket is as high as the start value.
                    if ticket < lowest {
                        lowest = ticket;
                        best = Some(thread);
                    }
                }
            }
            position = position.saturating_add(1);
        }
        best
    }

    /// Returns the first Thread of a group with the highest priority that it has.
    pub(crate) fn first_of(&self, mem: &Window, group: Group) -> Option<PhysAddr> {
        let mut only = Groups::NONE;
        only.set(group, true);
        let (_, thread) = self.best(mem, only)?;
        Some(thread)
    }

    /// Returns the last server in the queue of the highest priority that has one for which
    /// one of these shares pays. There is one bit for each share.
    pub(crate) fn last_server(&self, mem: &Window, shares: u64) -> Option<PhysAddr> {
        let mut priorities = self.ready;
        while let Some(priority) = highest(priorities) {
            let mut left = self.filled(priority).word(SERVERS) & shares;
            let mut last = None;
            let mut highest_ticket = 0;
            while left != 0 {
                let group = group_at(SERVERS, left);
                left &= !group.bit();
                if let Some(first) = self.first(mem, priority, group) {
                    let thread = ring::neighbour(mem, first, PREVIOUS);
                    let ticket = mem.read_word(thread.plus(TICKET));
                    if ticket > highest_ticket {
                        highest_ticket = ticket;
                        last = Some(thread);
                    }
                }
            }
            if last.is_some() {
                return last;
            }
            priorities &= !priority.bit();
        }
        None
    }

    /// Reports whether a Ready Thread is in a ring for servers.
    pub(crate) fn is_among_servers(&self, mem: &Window, thread: PhysAddr) -> bool {
        matches!(load_group(mem, thread).share(), Some((_, true)))
    }

    /// Returns the shares that have servers in any queue, with one bit for each.
    pub(crate) fn servers(&self) -> u64 {
        let mut shares = 0;
        let mut left = self.ready;
        while let Some(priority) = highest(left) {
            shares |= self.filled(priority).word(SERVERS);
            left &= !priority.bit();
        }
        shares
    }

    /// Adds a Thread at one end of the queue of its priority. It must not be in any
    /// queue.
    pub(crate) fn join(&mut self, mem: &mut Window, thread: PhysAddr, group: Group, end: End) {
        let priority = load_priority(mem, thread);
        // 2^63 Threads would have to join one end before the numbers are used up.
        let ticket = match end {
            End::Front => {
                self.front = self.front.saturating_sub(1);
                self.front
            }
            End::Back => {
                let ticket = self.back;
                self.back = self.back.saturating_add(1);
                ticket
            }
        };
        mem.write_word(thread.plus(TICKET), ticket);
        mem.write_word(thread.plus(GROUP), group.stored());
        let first = self.first(mem, priority, group);
        ring::insert(mem, first, thread);
        if first.is_none() || end == End::Front {
            self.set_first(mem, priority, group, Some(thread));
        }
    }

    /// Takes a Thread out of its queue. It must be in one, and must still have the
    /// priority with which it joined. Who pays for it can have changed since then.
    pub(crate) fn leave(&mut self, mem: &mut Window, thread: PhysAddr) {
        let priority = load_priority(mem, thread);
        let group = load_group(mem, thread);
        let first = self.first(mem, priority, group);
        let after = ring::remove(mem, first, thread);
        self.set_first(mem, priority, group, after);
        mem.write_word(thread.plus(TICKET), 0);
        mem.write_word(thread.plus(GROUP), 0);
    }
}

/// Returns the group with which a Ready Thread has joined its queue.
pub(crate) fn load_group(mem: &Window, thread: PhysAddr) -> Group {
    let stored = load_raw_ticket(mem, thread).group;
    assert!(stored != 0, "{thread:?} is in no queue");
    Group(stored.saturating_sub(1))
}

/// Returns the highest priority whose bit is set.
fn highest(ready: u64) -> Option<Priority> {
    let bit = ready.checked_ilog2()?;
    Priority::new(u64::from(bit)).ok()
}

/// Returns the group of the lowest bit that is set in the word at a position. There must
/// be one.
fn group_at(position: usize, word: u64) -> Group {
    let before = u64::try_from(position).unwrap_or(0).saturating_mul(64);
    Group(before.saturating_add(u64::from(word.trailing_zeros())))
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;
    use crate::mem::testing::with_window;
    use crate::thread::{NEXT, PREVIOUS, load_link};

    impl Queues {
        /// Returns all Threads of one priority, from the one that runs next to the last.
        pub(crate) fn order(&self, mem: &Window, priority: Priority) -> Vec<PhysAddr> {
            let mut threads = Vec::new();
            for group in (0..=128).map(Group) {
                let Some(first) = self.first(mem, priority, group) else {
                    continue;
                };
                threads.push(first);
                let mut next = ring::neighbour(mem, first, NEXT);
                while next != first {
                    threads.push(next);
                    next = ring::neighbour(mem, next, NEXT);
                }
            }
            threads.sort_by_key(|thread| load_raw_ticket(mem, *thread).ticket);
            threads
        }

        /// Changes where a ring begins and nothing else, to test that somebody notices.
        pub(crate) fn break_first(&mut self, priority: Priority, thread: Option<PhysAddr>) {
            self.nobody[priority.index()] = encode_address(thread);
        }

        /// The same for the marks, of which there are two.
        pub(crate) fn break_marks(&mut self, priority: Priority, group: Group, is_set: bool) {
            self.filled[priority.index()].set(group, is_set);
        }

        /// The same for the mark of a priority.
        pub(crate) fn break_ready(&mut self, priority: Priority) {
            self.ready ^= priority.bit();
        }
    }

    /// Three Threads that are only RAM. No capability names them.
    const THREE: [PhysAddr; 3] = [
        PhysAddr::new(0x1000),
        PhysAddr::new(0x1800),
        PhysAddr::new(0x2000),
    ];

    /// Checks that a queue in which all Threads have one group holds exactly `expected`,
    /// in this order, with links that agree, and is marked as it should be.
    fn check_queue(
        mem: &Window,
        queues: &Queues,
        (priority, group): (Priority, Group),
        expected: &[PhysAddr],
    ) {
        let first = queues.first(mem, priority, group);
        assert_eq!(first, expected.first().copied());
        assert_eq!(queues.order(mem, priority), expected);
        assert_eq!(queues.is_marked(priority), !expected.is_empty());
        assert_eq!(
            queues.filled(priority).contains(group),
            !expected.is_empty()
        );
        let mut previous = expected.last().copied();
        for (position, thread) in expected.iter().enumerate() {
            let next = expected.get(position + 1).or(expected.first()).copied();
            assert_eq!(load_link(mem, *thread, PREVIOUS), previous);
            assert_eq!(load_link(mem, *thread, NEXT), next);
            previous = Some(*thread);
        }
    }

    /// Adds three Threads, each at either end, and takes any one out again. These are
    /// all ways to do that with a queue of up to three.
    #[test]
    fn a_queue_keeps_its_order() {
        let ring = (Priority::new(0).unwrap(), Group::NOBODY);
        for (ends, taken) in (0..8).flat_map(|ends| [(ends, 0), (ends, 1), (ends, 2)]) {
            with_window(0x1000, 2, |mut mem| {
                mem.clear(PhysAddr::new(0x1000), 0x2000);
                let mut queues = Queues::EMPTY;
                let mut order = Vec::new();
                for (number, thread) in THREE.into_iter().enumerate() {
                    if ends >> number & 1 == 0 {
                        queues.join(&mut mem, thread, ring.1, End::Back);
                        order.push(thread);
                    } else {
                        queues.join(&mut mem, thread, ring.1, End::Front);
                        order.insert(0, thread);
                    }
                    check_queue(&mem, &queues, ring, &order);
                    let best = queues.best(&mem, Groups::ALL);
                    assert_eq!(best, Some((ring.0, order[0])));
                }
                let gone = order.remove(taken);
                queues.leave(&mut mem, gone);
                check_queue(&mem, &queues, ring, &order);
                for word in [NEXT, PREVIOUS, TICKET, GROUP] {
                    assert_eq!(mem.read_word(gone.plus(word)), 0);
                }
            });
        }
    }

    /// The marks and the first Threads agree for every queue after any change, and only
    /// the queue that was changed differs. Tries every pair of priorities.
    #[test]
    fn a_mark_says_whether_its_queue_is_empty() {
        with_window(0x1000, 2, |mut mem| {
            let mem = &mut mem;
            let group = Group::NOBODY;
            for (one, other) in (0..64).flat_map(|one| (0..64).map(move |other| (one, other))) {
                let [one, other] = [one, other].map(|raw| Priority::new(raw).unwrap());
                let mut queues = Queues::EMPTY;
                queues.set_first(mem, one, group, Some(THREE[0]));
                assert!(queues.is_marked(one));
                assert_eq!(highest(queues.ready), Some(one));
                assert!(other == one || !queues.is_marked(other));
                queues.set_first(mem, other, group, Some(THREE[0]));
                assert!(queues.is_marked(one) && queues.is_marked(other));
                assert_eq!(highest(queues.ready), Some(one.max(other)));
                queues.set_first(mem, one, group, None);
                assert!(!queues.is_marked(one));
                assert_eq!(queues.is_marked(other), one != other);
                assert_eq!(queues.first(mem, other, group).is_some(), one != other);
            }
        });
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// The highest mark is found whatever other marks there are.
    #[kani::proof]
    fn the_highest_queue_is_found() {
        let queues = Queues {
            ready: kani::any(),
            ..Queues::EMPTY
        };
        let any = Priority::new(kani::any());
        // TRUST: `Priority::new` makes every priority there is.
        kani::assume(any.is_ok());
        let any = any.unwrap_or(Priority::HIGHEST);
        match highest(queues.ready) {
            Some(highest) => {
                assert!(queues.is_marked(highest));
                assert!(any <= highest || !queues.is_marked(any));
            }
            None => assert!(!queues.is_marked(any)),
        }
    }
}
