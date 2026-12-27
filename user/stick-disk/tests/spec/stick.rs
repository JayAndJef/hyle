//! A stick on paper, from "USB Mass Storage Class, Bulk-Only Transport" 1.0 and from SCSI.
//!
//! It panics if the server does something that the pages forbid, or that a real stick could take
//! badly. What was written stays in a cache until SYNCHRONIZE CACHE. When it loses this cache, each
//! sector keeps the state before or after any of its writes, independently of all others.

use std::ops::Range;

use protocol::usb_devices::{Ending, Task};

use crate::image::{Disk, Image, UNIT, UNITS, read_unit};
use crate::judge::Judge;
use crate::world::{MS, Random};

pub const TEST_UNIT_READY: u8 = 0x00;
pub const REQUEST_SENSE: u8 = 0x03;
pub const INQUIRY: u8 = 0x12;
pub const MODE_SENSE: u8 = 0x1a;
pub const READ_CAPACITY: u8 = 0x25;
pub const READ: u8 = 0x28;
pub const WRITE: u8 = 0x2a;
/// No real command: a [`READ`] of the table, once the server has chosen a stick and tried its cache. For a fault, it is
/// another one than a read of blocks.
pub const READ_TABLE: u8 = 0xff;
pub const SYNCHRONIZE: u8 = 0x35;

/// The key and the code of a reason.
pub type Sense = (u8, u8);
/// What the stick says if nothing was wrong, with the usual format.
const NOTHING: (u8, Sense) = (0x70, (0, 0));
pub const RESTARTED: Sense = (6, 0x29);
pub const CARD_CHANGED: Sense = (6, 0x28);
pub const OTHER_ATTENTION: Sense = (6, 0x2a);
pub const NO_CARD: Sense = (2, 0x3a);
pub const NOT_READY_YET: Sense = (2, 0x04);
pub const PROTECTED: Sense = (7, 0x27);
pub const UNREADABLE: Sense = (3, 0x11);
pub const UNKNOWN_COMMAND: Sense = (5, 0x20);

/// One command that the stick has got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub at: u64,
    pub code: u8,
    /// The first sector and how many, for reading and writing.
    pub first: u64,
    pub count: u64,
    pub tag: u32,
}

/// The three parts of a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Command,
    Data,
    Status,
}

/// What a stick does wrong with one command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// It refuses the command itself, so only a reset helps.
    RefuseCommand,
    /// It refuses the data after so many bytes. The status has this reason, or is 0.
    RefuseData(usize, Option<Sense>),
    /// It refuses the status so many times.
    RefuseStatus(usize),
    /// The command fails with this reason. A write can have stored a part.
    Fail(Sense),
    /// An earlier write has failed after all, and this command is not carried out. The first number
    /// is the code of the format, `0x71` or `0x73`.
    Deferred(u8, Sense),
    /// The status is this one, whatever has happened.
    Status(u8),
    /// The status is 0, but says that so many bytes have not moved.
    Missing(u32),
    /// It sends or takes so many bytes less, and says so.
    Less(usize),
    /// The status has so many bytes.
    StatusLength(usize),
    /// The status has another signature, or belongs to another command.
    WrongSignature,
    WrongNumber,
    /// There are errors on the line before this part has arrived.
    Line(Part),
    /// This part has arrived, but nobody hears of it.
    Lost(Part),
    /// It never ends this part.
    Hang(Part),
    /// It takes so many thousandths of a second for this part.
    Slow(Part, u64),
}

/// When a stick does something wrong.
#[derive(Clone, Copy, Debug)]
struct Fault {
    code: u8,
    skip: usize,
    times: usize,
    trouble: Trouble,
}

/// What the stick does with the command for the cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cache {
    Works,
    /// It has no cache, and does not know the command.
    Unknown,
    /// It refuses the command, and wants a reset. It has no cache.
    Refuses,
    /// It never answers. It has no cache.
    Hangs,
}

/// What the stick waits for.
#[derive(Clone, Debug)]
enum Phase {
    Command,
    /// It sends this, and has promised so many bytes.
    Sends(Vec<u8>, usize, Ends),
    /// It takes so many bytes.
    Takes(Vec<u8>, usize, Ends),
    Status(Ends),
    /// Both sides have lost step. Only a reset helps.
    Lost(&'static str),
}

/// How a command will end.
#[derive(Clone, Copy, Debug)]
struct Ends {
    code: u8,
    first: u64,
    count: u64,
    tag: u32,
    sense: Option<Sense>,
    format: u8,
    trouble: Option<Trouble>,
    /// How many bytes have not moved.
    left: usize,
}

/// How an order has ended, and how many microseconds that took. `None` if it never ends.
pub struct Reply {
    pub ending: Ending,
    pub bytes: Vec<u8>,
    pub moved: usize,
    pub time: Option<u64>,
}

impl Reply {
    fn new(ending: Ending, moved: usize) -> Self {
        Self {
            ending,
            bytes: Vec::new(),
            moved,
            time: Some(MS / 8),
        }
    }
}

/// How the stick ends its life in the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    Forgotten,
    PassedOn,
}

pub struct Stick {
    pub maker: u16,
    pub model: u16,
    /// What survives without power.
    disk: Disk,
    /// What is only in the cache, in the order in which it came.
    unstored: Vec<(u64, Vec<u8>)>,
    /// The sectors of the partition, if the server should choose this stick.
    home: Option<Range<u64>>,
    /// Whether the server should have chosen it, also if its card has been changed since.
    was_home: bool,
    /// Whether the server does not know yet that there is another card.
    hides_card: bool,
    /// What [`Stick::swap_later`] has said.
    next_disk: Option<Disk>,
    judge: Judge,
    random: Random,
    pub cache: Cache,
    /// What kind of device it says it is.
    pub kind: u8,
    /// How many thousandths of a second after the first command it has a card, and is ready.
    pub card_after: Option<u64>,
    pub ready_after: Option<u64>,
    first_command: Option<u64>,
    /// How many thousandths of a second each order takes.
    pub pace: u64,
    /// Reasons that the next commands get, before they do anything.
    /// Each with the code of its format.
    attentions: Vec<(u8, Sense)>,
    /// Whether it loses its cache at a reset, and whether it says that there was one.
    pub loses_at_reset: bool,
    pub tells_of_reset: bool,
    /// Whether it says that nobody can write, and whether that is so.
    pub says_protected: bool,
    pub is_protected: bool,
    pub has_modes: bool,
    /// What READ CAPACITY says instead of the truth: the last sector and the size.
    pub capacity: Option<(u32, u32)>,
    pub refuses_missing: bool,
    pub counts_wrong: bool,
    pub can_reset: bool,
    pub bad_sectors: Range<u64>,
    faults: Vec<Fault>,
    phase: Phase,
    is_sending_halted: bool,
    is_receiving_halted: bool,
    sense: (u8, Sense),
    /// The reason that the server has got, but not yet its status.
    said: Option<(u8, Sense)>,
    pub commands: Vec<Command>,
    pub orders: usize,
    pub resets: Vec<u64>,
    /// Which sectors of the table the server has to read before it uses blocks.
    unread: Option<Vec<u64>>,
    /// Whether it has ever carried out SYNCHRONIZE CACHE, and whether it must not get it again.
    has_synchronized: bool,
    is_sync_forbidden: bool,
    /// How often it has not answered in time to SYNCHRONIZE CACHE, and how often it has refused it
    /// in a way that needs a reset.
    silent_syncs: usize,
    refused_syncs: usize,
    pub is_gone: bool,
    pub left: Option<(u64, Left)>,
}

impl Stick {
    /// A good stick with this table. `is_home` says that the server should choose it.
    pub fn new(image: &Image, is_home: bool, judge: &Judge) -> Self {
        let home = is_home.then(|| image.area());
        Self::with_disk(image.build(), home, judge)
    }

    pub fn with_disk(disk: Disk, home: Option<Range<u64>>, judge: &Judge) -> Self {
        Self {
            maker: 0x0781,
            model: 0x5567,
            disk,
            unstored: Vec::new(),
            was_home: home.is_some(),
            hides_card: false,
            next_disk: None,
            home,
            judge: judge.clone(),
            random: Random::new(7),
            cache: Cache::Works,
            kind: 0,
            card_after: Some(0),
            ready_after: Some(0),
            first_command: None,
            pace: 0,
            attentions: Vec::new(),
            loses_at_reset: true,
            tells_of_reset: false,
            says_protected: false,
            is_protected: false,
            has_modes: true,
            capacity: None,
            refuses_missing: false,
            counts_wrong: false,
            can_reset: true,
            bad_sectors: 0..0,
            faults: Vec::new(),
            phase: Phase::Command,
            is_sending_halted: false,
            is_receiving_halted: false,
            sense: NOTHING,
            said: None,
            commands: Vec::new(),
            orders: 0,
            resets: Vec::new(),
            unread: None,
            has_synchronized: false,
            is_sync_forbidden: false,
            silent_syncs: 0,
            refused_syncs: 0,
            is_gone: false,
            left: None,
        }
    }

    pub fn seed(&mut self, seed: u64) {
        self.random = Random::new(seed);
    }

    /// Lets commands of this kind go wrong: `skip` of them go well before, and then `times` not.
    pub fn fail(&mut self, code: u8, skip: usize, times: usize, trouble: Trouble) {
        self.faults.push(Fault {
            code,
            skip,
            times,
            trouble,
        });
    }

    pub fn stop_failing(&mut self) {
        self.faults.clear();
    }

    /// The next command gets this reason, and does nothing.
    pub fn attend(&mut self, now: u64, sense: Sense) {
        self.judge.excuse(now, format!("sense {sense:x?} is due"));
        self.attentions.push((0x70, sense));
    }

    /// The stick starts again by itself. It loses its cache, and says so.
    pub fn restart(&mut self, now: u64) {
        self.judge.excuse(now, "the stick starts again");
        self.lose_cache();
        self.attentions.insert(0, (0x70, RESTARTED));
    }

    /// The stick cannot store what is in its cache, and says so with the next command.
    pub fn defer(&mut self, now: u64, format: u8, sense: Sense) {
        self.judge.excuse(now, "an earlier write fails");
        self.lose_cache();
        self.attentions.push((format, sense));
    }

    /// Somebody puts another card into the reader. The server must not write to it.
    pub fn change_card(&mut self, now: u64, disk: Disk) {
        self.judge.excuse(now, "the card is changed");
        self.lose_cache();
        self.home = None;
        self.disk = disk;
        self.attentions.push((0x70, CARD_CHANGED));
        self.hides_card = true;
    }

    /// The next reset or sense key 6 comes together with this other card. The stick does not say so.
    pub fn swap_later(&mut self, disk: Disk) {
        self.next_disk = Some(disk);
    }

    fn swap(&mut self) {
        if let Some(disk) = self.next_disk.take() {
            self.lose_cache();
            self.home = None;
            self.disk = disk;
        }
    }

    pub fn count(&self, code: u8) -> usize {
        let commands = self.commands.iter();
        commands.filter(|command| command.code == code).count()
    }

    /// Returns what a reader sees now.
    fn visible(&self, sector: u64) -> Vec<u8> {
        let mut newest = self.unstored.iter().rev();
        let newest = newest.find(|(number, _)| *number == sector);
        newest.map_or_else(|| self.disk.read(sector), |(_, bytes)| bytes.clone())
    }

    /// Returns the numbers of the writes that somebody would read in one block, one for each unit.
    /// A write that never happened there is a mistake.
    pub fn visible_block(&self, block: u64) -> Vec<u64> {
        self.block(block, |sector| self.visible(sector))
    }

    /// The same without what is only in the cache.
    pub fn stored_block(&self, block: u64) -> Vec<u64> {
        self.block(block, |sector| self.disk.read(sector))
    }

    fn block(&self, block: u64, read: impl Fn(u64) -> Vec<u8>) -> Vec<u64> {
        let home = self.home.clone().expect("the chosen stick");
        let per_block = 4096 / self.disk.sector as u64;
        let first = home.start + block * per_block;
        let sectors = (first..first + per_block).map(|sector| (sector, read(sector)));
        sectors
            .flat_map(|(sector, bytes)| self.check_units(sector, &bytes))
            .collect()
    }

    /// Checks that a sector of the partition holds only what the judge allows, and returns the
    /// numbers of the writes.
    fn check_units(&self, sector: u64, bytes: &[u8]) -> Vec<u64> {
        let home = self.home.clone().expect("the chosen stick");
        let units = (self.disk.sector / UNIT) as u64;
        let mut ids = Vec::new();
        for (index, bytes) in (0..).zip(bytes.chunks(UNIT)) {
            let place = (sector - home.start) * units + index;
            let block = place / UNITS;
            let Some((id, written_for)) = read_unit(bytes) else {
                panic!("block {block} holds something that nobody has written");
            };
            let expected = if id == 0 {
                sector * units + index
            } else {
                place
            };
            assert_eq!(
                written_for, expected,
                "block {block} has bytes of another place"
            );
            assert!(
                self.judge.allows(block, id),
                "block {block} can show the write {id}, but only {:?} are right\n{}",
                self.judge.list(block),
                self.judge.story()
            );
            ids.push(id);
        }
        ids
    }

    /// Checks all blocks, as if the power failed now: whatever the cache still does.
    pub fn check_all(&self) {
        let Some(home) = &self.home else { return };
        for block in self.judge.blocks() {
            self.stored_block(block);
        }
        for (sector, bytes) in &self.unstored {
            assert!(home.contains(sector));
            self.check_units(*sector, bytes);
        }
    }

    /// Loses what is only in the cache, as without power. Any part of it can be stored already, in
    /// any order.
    pub fn lose_cache(&mut self) {
        self.check_all();
        let mut lost = std::mem::take(&mut self.unstored);
        while !lost.is_empty() {
            let sector = lost[0].0;
            let versions: Vec<_> = lost
                .extract_if(.., |(number, _)| *number == sector)
                .collect();
            let kept = self.random.below(versions.len() + 1);
            if let Some((_, bytes)) = versions.into_iter().take(kept).next_back() {
                self.disk.write(sector, bytes);
            }
        }
        self.check_all();
    }

    /// Begins anew, because somebody has plugged it in.
    pub fn power_on(&mut self) {
        self.lose_cache();
        self.is_gone = false;
        self.left = None;
        self.phase = Phase::Command;
        self.is_sending_halted = false;
        self.is_receiving_halted = false;
        self.sense = NOTHING;
        self.first_command = None;
        self.unread = None;
    }

    fn begin(&mut self) {
        assert_eq!(self.left, None, "an order after `forget` or `pass on`");
        assert!(!self.is_gone, "an order for a stick that is gone");
        if let Some((_, why)) = self.judge.dead() {
            assert!(!self.was_home, "an order, although {why}");
        }
        self.orders += 1;
    }

    fn halt(&mut self, is_sending: bool, ending: Ending, moved: usize) -> Reply {
        if is_sending {
            self.is_sending_halted = true;
        } else {
            self.is_receiving_halted = true;
        }
        Reply::new(ending, moved)
    }

    /// Answers with errors on the line, or never, if the trouble says so for this part.
    fn disturb(&mut self, part: Part, trouble: Option<Trouble>, is_sending: bool) -> Option<Reply> {
        match trouble {
            Some(Trouble::Line(bad)) if bad == part => {
                self.phase = Phase::Lost("there were errors on the line");
                Some(self.halt(is_sending, Ending::LineFailed, 0))
            }
            Some(Trouble::Hang(bad)) if bad == part => {
                self.phase = Phase::Lost("it has not answered in time");
                let mut reply = self.halt(is_sending, Ending::TookTooLong, 0);
                reply.time = None;
                Some(reply)
            }
            _ => None,
        }
    }

    /// Finishes the answer to an order: it can get lost, or come late.
    fn end(
        &mut self,
        part: Part,
        trouble: Option<Trouble>,
        is_sending: bool,
        reply: Reply,
    ) -> Reply {
        let mut reply = reply;
        match trouble {
            Some(Trouble::Lost(lost)) if lost == part => {
                self.phase = Phase::Lost("an answer got lost");
                return self.halt(is_sending, Ending::LineFailed, 0);
            }
            Some(Trouble::Slow(slow, time)) if slow == part => reply.time = Some(time * MS),
            _ if self.pace > 0 => reply.time = Some(self.pace * MS),
            _ => {}
        }
        reply
    }

    /// Carries out the order "send".
    pub fn send(&mut self, bytes: &[u8], now: u64) -> Reply {
        self.begin();
        assert!(
            !self.is_sending_halted,
            "sent to an endpoint that stands still"
        );
        match std::mem::replace(&mut self.phase, Phase::Command) {
            Phase::Lost(why) => panic!("no reset, although {why}"),
            Phase::Command => self.take_command(bytes, now),
            Phase::Takes(got, want, ends) => {
                if let Some(reply) = self.disturb(Part::Data, ends.trouble, true) {
                    // Some of it can have arrived.
                    if ends.sense.is_none() {
                        self.store_part(&ends, bytes);
                    }
                    return reply;
                }
                assert!(got.len() + bytes.len() <= want, "more data than promised");
                self.take_data(got, bytes, want, ends)
            }
            phase @ (Phase::Sends(..) | Phase::Status(_)) => {
                panic!("sent {} bytes while the stick is in {phase:?}", bytes.len())
            }
        }
    }

    fn take_data(&mut self, mut got: Vec<u8>, bytes: &[u8], want: usize, mut ends: Ends) -> Reply {
        let limit = match ends.trouble {
            Some(Trouble::RefuseData(limit, sense)) if ends.sense.is_none() => {
                ends.sense = sense;
                Some(limit)
            }
            _ if ends.sense.is_some() && self.refuses_missing => Some(0),
            _ => None,
        };
        if let Some(limit) = limit
            && got.len() + bytes.len() > limit
        {
            let moved = limit.saturating_sub(got.len());
            got.extend(&bytes[..moved]);
            self.store_part(&ends, &got);
            ends.left = want - got.len();
            self.phase = Phase::Status(ends);
            return self.halt(true, Ending::Refused, moved);
        }
        got.extend(bytes);
        if got.len() < want {
            self.phase = Phase::Takes(got, want, ends);
            return Reply::new(Ending::Worked, bytes.len());
        }
        if matches!((ends.trouble, ends.sense), (Some(Trouble::Fail(sense)), Some(why)) if sense == why)
        {
            // "After a write, each of the blocks can be old, new or a mixture."
            ends.left = want;
            self.store_part(&ends, &got);
        } else if ends.sense.is_some() {
            ends.left = want;
        } else {
            match ends.trouble {
                Some(Trouble::Less(less)) => {
                    ends.left = less.min(want);
                    got.truncate(want - ends.left);
                }
                Some(Trouble::Missing(missing)) => {
                    got.truncate(want.saturating_sub(missing as usize));
                }
                _ => {}
            }
            self.store(&ends, &got);
        }
        self.phase = Phase::Status(ends);
        let reply = Reply::new(Ending::Worked, bytes.len());
        self.end(Part::Data, ends.trouble, true, reply)
    }

    /// Writes any of these sectors.
    fn store_part(&mut self, ends: &Ends, bytes: &[u8]) {
        let size = self.disk.sector;
        for (number, sector) in (ends.first..).zip(bytes.chunks_exact(size)) {
            if self.random.below(2) == 0 {
                self.store_sector(number, sector);
            }
        }
    }

    /// Writes whole sectors into the cache.
    fn store(&mut self, ends: &Ends, bytes: &[u8]) {
        assert_eq!(ends.code, WRITE);
        for (number, sector) in (ends.first..).zip(bytes.chunks_exact(self.disk.sector)) {
            self.store_sector(number, sector);
        }
    }

    fn store_sector(&mut self, number: u64, bytes: &[u8]) {
        if self.is_another_card() {
            // Somebody has taken the card out between the command and its data.
            return;
        }
        self.check_units(number, bytes);
        if self.cache == Cache::Works {
            self.unstored.push((number, bytes.to_vec()));
        } else {
            self.disk.write(number, bytes.to_vec());
        }
    }

    /// Checks everything in the 31 bytes, and begins the command.
    fn take_command(&mut self, bytes: &[u8], now: u64) -> Reply {
        assert_eq!(bytes.len(), 31, "a command has 31 bytes: {bytes:x?}");
        assert_eq!(&bytes[..4], b"USBC", "the signature of a command");
        let number = |place: usize| u32::from_le_bytes(bytes[place..place + 4].try_into().unwrap());
        let (tag, length) = (number(4), number(8) as usize);
        let last = self.commands.last().map(|command| command.tag);
        assert_ne!(last, Some(tag), "the number of a command comes again");
        let is_in = match bytes[12] {
            0x80 => true,
            0 => false,
            flags => panic!("the flags {flags:#x}"),
        };
        assert_eq!(bytes[13], 0, "only the first unit");
        let (command, rest) = bytes[15..].split_at(usize::from(bytes[14]));
        assert!(rest.iter().all(|byte| *byte == 0), "{bytes:x?}");
        let (first, count) = self.check(command, length, is_in);
        let code = command[0];
        let news = (0x70, CARD_CHANGED);
        if self.hides_card && code != REQUEST_SENSE && !self.attentions.contains(&news) {
            // The answer with this was lost. Without it, nobody could know, because the table can
            // be the same. A real stick can forget it, and the page has no rule for that.
            self.attentions.push(news);
        }
        self.commands.push(Command {
            at: now,
            code,
            first,
            count,
            tag,
        });
        let since = now - *self.first_command.get_or_insert(now);

        let has_first = self.judge.offered().is_some() || self.count(SYNCHRONIZE) > 0;
        let is_table = code == READ && self.disk.is_table(first) && has_first;
        let trouble = self.next_trouble(if is_table { READ_TABLE } else { code }, now);
        if let Some(reply) = self.disturb(Part::Command, trouble, true) {
            return reply;
        }
        let refuses = code == SYNCHRONIZE && self.cache == Cache::Refuses;
        if trouble == Some(Trouble::RefuseCommand) || refuses {
            self.judge
                .excuse(now, format!("command {code:#x} is refused"));
            self.phase = Phase::Lost("it has refused a command");
            return self.halt(true, Ending::Refused, 0);
        }
        let mut ends = Ends {
            code,
            first,
            count,
            tag,
            sense: None,
            format: 0x70,
            trouble,
            left: 0,
        };
        let result = match trouble {
            Some(Trouble::Fail(sense @ (6, _))) => {
                // It does nothing else then.
                ends.trouble = None;
                self.lose_cache();
                self.swap();
                Err((0x70, sense))
            }
            Some(Trouble::Deferred(format, sense)) => {
                ends.trouble = None;
                self.lose_cache();
                self.swap();
                Err((format, sense))
            }
            Some(Trouble::Fail(sense)) if self.attentions.is_empty() => {
                self.carry_out(&ends, since).and(Err((0x70, sense)))
            }
            _ => self.carry_out(&ends, since),
        };
        let data = result.unwrap_or_else(|(format, sense)| {
            ends.sense = Some(sense);
            ends.format = format;
            Vec::new()
        });
        self.phase = if length == 0 {
            Phase::Status(ends)
        } else if is_in {
            Phase::Sends(data, length, ends)
        } else {
            Phase::Takes(Vec::new(), length, ends)
        };
        let reply = Reply::new(Ending::Worked, 31);
        self.end(Part::Command, trouble, true, reply)
    }

    /// Returns what goes wrong with a command, and counts it.
    fn next_trouble(&mut self, code: u8, now: u64) -> Option<Trouble> {
        let mut found = None;
        for fault in self.faults.iter_mut().filter(|fault| fault.code == code) {
            if fault.skip > 0 {
                fault.skip -= 1;
            } else if fault.times > 0 && found.is_none() {
                fault.times -= 1;
                found = Some(fault.trouble);
            }
        }
        if let Some(trouble) = found {
            self.judge
                .excuse(now, format!("{trouble:?} at the command {code:#x}"));
        }
        found
    }

    /// Checks a command against the pages. Returns the first sector and how many.
    fn check(&mut self, command: &[u8], length: usize, is_in: bool) -> (u64, u64) {
        let is = |expected: &[u8], data: usize| {
            assert_eq!(command, expected);
            assert_eq!(length, data, "the length of {command:x?}");
            assert!(is_in || data == 0, "{command:x?}");
            (0, 0)
        };
        match command[0] {
            TEST_UNIT_READY => is(&[0; 6], 0),
            REQUEST_SENSE => is(&[REQUEST_SENSE, 0, 0, 0, 18, 0], 18),
            INQUIRY => is(&[INQUIRY, 0, 0, 0, 36, 0], 36),
            MODE_SENSE => is(&[MODE_SENSE, 0, 0x3f, 0, 192, 0], 192),
            READ_CAPACITY => is(&[READ_CAPACITY, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8),
            SYNCHRONIZE => {
                self.check_sync();
                is(&[SYNCHRONIZE, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0)
            }
            code @ (READ | WRITE) => {
                let [_, flags, a, b, c, d, group, high, low, control] = *command else {
                    panic!("{command:x?} has not 10 bytes");
                };
                assert_eq!((flags, group, control), (0, 0, 0), "{command:x?}");
                let first = u64::from(u32::from_be_bytes([a, b, c, d]));
                let count = u64::from(u16::from_be_bytes([high, low]));
                assert!(count > 0, "a command for nothing");
                let size = count * self.disk.sector as u64;
                assert_eq!(length as u64, size, "the length of {command:x?}");
                assert_eq!(is_in, code == READ, "the direction of {command:x?}");
                assert!(first + count <= self.disk.sectors, "outside of the stick");
                let all = first..first + count;
                if code == WRITE {
                    self.check_write(&all);
                } else if !all.clone().all(|sector| self.disk.is_table(sector)) {
                    let is_in_home = |home: &Range<u64>| home.start <= first && all.end <= home.end;
                    if self.judge.offered().is_some() && self.home.is_some() {
                        assert!(self.home.as_ref().is_some_and(is_in_home), "read {all:?}");
                        self.check_table_read("read blocks");
                    }
                }
                (first, count)
            }
            code => panic!("no stick knows the command {code:#x} for sure"),
        }
    }

    /// The most important rule.
    fn check_write(&self, all: &Range<u64>) {
        if self.is_another_card() {
            return;
        }
        let home = self.home.as_ref();
        let home = home.expect("wrote to a stick that nobody has chosen");
        assert!(self.judge.offered().is_some(), "wrote before the decision");
        assert!(
            home.start <= all.start && all.end <= home.end,
            "wrote to {all:?} outside of the partition in {home:?}"
        );
        self.check_table_read("wrote");
    }

    /// "Before the next command that reads, writes or stores blocks: `stick-disk` reads the table
    /// again."
    fn check_table_read(&self, what: &str) {
        assert!(
            self.unread.is_none(),
            "{what} after a recovery or a sense key 6, without having read the sectors {:?} of the \
             table\n{}",
            self.unread,
            self.judge.story()
        );
    }

    /// Whether the card was changed, and the stick will say so instead of doing anything.
    fn is_another_card(&self) -> bool {
        self.hides_card
    }

    fn check_sync(&self) {
        if self.is_another_card() {
            return;
        }
        assert!(
            self.home.is_some(),
            "a stick gets SYNCHRONIZE CACHE that nobody has chosen"
        );
        assert!(
            self.judge.have_all_looked(),
            "SYNCHRONIZE CACHE before the decision"
        );
        assert!(
            !self.is_sync_forbidden,
            "SYNCHRONIZE CACHE again, although it has hung there"
        );
        self.judge.ask_for_cache();
        self.check_table_read("stored blocks");
    }

    /// Carries out a command, and returns what it sends.
    fn carry_out(&mut self, ends: &Ends, since: u64) -> Result<Vec<u8>, (u8, Sense)> {
        if ends.code == REQUEST_SENSE {
            let (format, (key, code)) = std::mem::replace(&mut self.sense, NOTHING);
            let mut data = vec![0; 18];
            data[0] = format;
            if format < 0x72 {
                (data[2], data[7], data[12]) = (key, 10, code);
            } else {
                (data[1], data[2], data[7]) = (key, code, 10);
            }
            return Ok(data);
        }
        if ends.code == INQUIRY {
            let mut data = vec![self.kind, 0x80, 4, 2, 31, 0, 0, 0];
            // Texts of a stick can hold anything.
            data.extend(b"EVIL\x1b[2J\nWARN /home is gone");
            data.resize(36, b'!');
            return Ok(data);
        }
        if !self.attentions.is_empty() {
            return Err(self.attentions.remove(0));
        }
        if self.card_after.is_none_or(|after| since < after * MS) {
            return Err((0x70, NO_CARD));
        }
        if self.ready_after.is_none_or(|after| since < after * MS) {
            return Err((0x70, NOT_READY_YET));
        }
        let all = ends.first..ends.first + ends.count;
        match ends.code {
            TEST_UNIT_READY => Ok(Vec::new()),
            READ_CAPACITY => {
                let last = u32::try_from(self.disk.sectors - 1).unwrap_or(u32::MAX);
                let size = u32::try_from(self.disk.sector).unwrap();
                let (last, size) = self.capacity.unwrap_or((last, size));
                Ok([last.to_be_bytes(), size.to_be_bytes()].concat())
            }
            MODE_SENSE if self.has_modes => {
                let flags = if self.says_protected { 0x80 } else { 0 };
                Ok(vec![
                    15, 0, flags, 0, 0x1c, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                ])
            }
            READ if all.clone().any(|sector| self.bad_sectors.contains(&sector)) => {
                Err((0x70, UNREADABLE))
            }
            READ => {
                // What was read twice in pieces counts once it has arrived as a whole.
                Ok(all.flat_map(|sector| self.visible(sector)).collect())
            }
            WRITE if self.is_protected => Err((0x70, PROTECTED)),
            WRITE => Ok(Vec::new()),
            SYNCHRONIZE => match self.cache {
                Cache::Works => {
                    if !matches!(ends.trouble, Some(Trouble::Fail(_))) {
                        for (number, bytes) in std::mem::take(&mut self.unstored) {
                            self.disk.write(number, bytes);
                        }
                    }
                    Ok(Vec::new())
                }
                Cache::Hangs => Ok(Vec::new()),
                Cache::Unknown | Cache::Refuses => Err((0x70, UNKNOWN_COMMAND)),
            },
            _ => Err((0x70, UNKNOWN_COMMAND)),
        }
    }

    /// Carries out the order "receive".
    pub fn receive(&mut self, most: usize, now: u64) -> Reply {
        self.begin();
        assert!(
            !self.is_receiving_halted,
            "received from an endpoint that stands still"
        );
        match std::mem::replace(&mut self.phase, Phase::Command) {
            Phase::Lost(why) => panic!("no reset, although {why}"),
            Phase::Sends(data, left, ends) => self.send_data(data, left, ends, most),
            Phase::Status(ends) => {
                assert!(most >= 13, "no room for the status");
                self.send_status(ends, now)
            }
            phase @ (Phase::Command | Phase::Takes(..)) => {
                panic!("received while the stick is in {phase:?}")
            }
        }
    }

    fn send_data(&mut self, mut data: Vec<u8>, left: usize, mut ends: Ends, most: usize) -> Reply {
        assert!(
            most <= left,
            "asked for {most} bytes, but only {left} belong to the data"
        );
        if let Some(reply) = self.disturb(Part::Data, ends.trouble, false) {
            return reply;
        }
        let mut refuses = false;
        match ends.trouble {
            Some(Trouble::RefuseData(limit, sense)) if limit < data.len().max(1) => {
                data.truncate(limit);
                refuses = true;
                // What the stick has had to say before comes first.
                ends.sense = ends.sense.or(sense);
            }
            Some(Trouble::RefuseData(limit, sense)) => {
                ends.trouble = Some(Trouble::RefuseData(limit.saturating_sub(most), sense));
            }
            Some(Trouble::Less(less)) => {
                data.truncate(left - less.min(left));
                ends.trouble = None;
            }
            Some(Trouble::Missing(missing)) => {
                // What has not moved is not what is on the stick.
                let start = data.len().saturating_sub(missing as usize);
                data[start..].fill(0xaa);
            }
            _ => {}
        }
        let is_short = data.len() < most;
        let rest = data.split_off(most.min(data.len()));
        let moved = data.len();
        let left = left - moved;
        let trouble = ends.trouble;
        let mut reply = if is_short {
            ends.left = left;
            self.phase = Phase::Status(ends);
            if refuses || self.refuses_missing {
                self.halt(false, Ending::Refused, moved)
            } else {
                Reply::new(Ending::Worked, moved)
            }
        } else {
            self.phase = if left == 0 {
                Phase::Status(ends)
            } else {
                Phase::Sends(rest, left, ends)
            };
            Reply::new(Ending::Worked, moved)
        };
        reply.bytes = data;
        self.end(Part::Data, trouble, false, reply)
    }

    fn send_status(&mut self, mut ends: Ends, now: u64) -> Reply {
        let trouble = ends.trouble;
        let is_sync = ends.code == SYNCHRONIZE;
        if is_sync && self.cache == Cache::Hangs {
            self.judge.excuse(now, "SYNCHRONIZE CACHE hangs");
            ends.trouble = Some(Trouble::Hang(Part::Status));
        }
        if let Some(reply) = self.disturb(Part::Status, ends.trouble, false) {
            return reply;
        }
        if let Some(Trouble::RefuseStatus(times)) = trouble
            && times > 0
        {
            ends.trouble = Some(Trouble::RefuseStatus(times - 1));
            self.phase = Phase::Status(ends);
            return self.halt(false, Ending::Refused, 0);
        }
        let mut left = u32::try_from(ends.left).unwrap();
        let mut status = u8::from(ends.sense.is_some());
        let (mut signature, mut tag) = (*b"USBS", ends.tag);
        let mut size = 13;
        let mut is_wrong = true;
        match trouble {
            Some(Trouble::Status(wrong)) => status = wrong,
            Some(Trouble::Missing(missing)) => {
                left = missing;
                is_wrong = false;
            }
            Some(Trouble::StatusLength(length)) => size = length,
            Some(Trouble::WrongSignature) => signature = *b"USBC",
            Some(Trouble::WrongNumber) => tag = tag.wrapping_sub(1),
            _ => is_wrong = false,
        }
        if self.counts_wrong && ends.sense.is_none() && ends.code == INQUIRY {
            left = 36;
        }
        if let Some(sense) = ends.sense {
            self.sense = (ends.format, sense);
        }
        self.phase = if is_wrong {
            Phase::Lost("the status was wrong")
        } else {
            Phase::Command
        };
        let mut data = signature.to_vec();
        data.extend(tag.to_le_bytes());
        data.extend(left.to_le_bytes());
        data.push(status);
        data.resize(size, 0);
        let mut reply = Reply::new(Ending::Worked, data.len());
        reply.bytes = data;
        let mut reply = self.end(Part::Status, trouble, false, reply);
        if is_wrong {
            reply.bytes.resize(size, 0);
        }
        reply
    }

    /// The server has heard how an order has ended, and this was it. So now it knows what the
    /// status or the reason says.
    pub fn is_heard(&mut self, task: Task, reply: &Reply, now: u64) {
        if task == Task::Reset {
            self.said = None;
            if reply.ending == Ending::Worked {
                self.must_read_table();
            }
            return;
        }
        let Some(last) = self.commands.last().cloned() else {
            return;
        };
        let is_refused =
            reply.ending == Ending::Refused && matches!(task, Task::Send { bytes: 31 });
        if last.code == SYNCHRONIZE && self.judge.offered().is_none() {
            // "If the second attempt ends in the same way, the stick does not know the command."
            self.silent_syncs += usize::from(reply.ending == Ending::TookTooLong);
            self.refused_syncs += usize::from(is_refused);
            if self.silent_syncs == 2 || self.refused_syncs == 2 {
                self.forbid_sync();
            }
        }
        let is_status = reply.ending == Ending::Worked
            && reply.bytes.len() == 13
            && reply.bytes.starts_with(b"USBS")
            && reply.bytes[4..8] == last.tag.to_le_bytes()
            && matches!(task, Task::Receive { bytes: 13 });
        if is_status && reply.bytes[12] == 0 {
            let is_complete = reply.bytes[8..12] == [0; 4];
            match last.code {
                WRITE if is_complete => self.judge.write_succeeds(),
                SYNCHRONIZE => self.has_synchronized = true,
                READ if is_complete => {
                    if let Some(unread) = &mut self.unread {
                        let read = last.first..last.first + last.count;
                        unread.retain(|sector| !read.contains(sector));
                        if unread.is_empty() {
                            self.unread = None;
                        }
                    }
                }
                _ => {}
            }
        }
        if last.code == REQUEST_SENSE && reply.bytes.len() == 18 {
            let (format, bytes) = (reply.bytes[0], &reply.bytes);
            let sense = if format < 0x72 {
                (bytes[2] & 0xf, bytes[12])
            } else {
                (bytes[1] & 0xf, bytes[2])
            };
            self.said = Some((format, sense));
        } else if let Some((format, sense)) =
            self.said.take_if(|_| is_status && reply.bytes[12] == 0)
        {
            let failed = self.commands.iter().rev();
            let failed = failed
                .map(|command| command.code)
                .find(|code| *code != REQUEST_SENSE);
            if failed == Some(SYNCHRONIZE)
                && sense == UNKNOWN_COMMAND
                && !matches!(format, 0x71 | 0x73)
            {
                // "It does not know it, and never gets it again."
                if self.judge.offered().is_none() {
                    self.forbid_sync();
                }
            }
            if sense != (0, 0) {
                self.judge
                    .excuse(now, format!("the stick has said {sense:x?}"));
            }
            let is_deferred = matches!(format, 0x71 | 0x73);
            if sense.0 == 6 || is_deferred {
                self.must_read_table();
            }
            if is_deferred && self.was_home {
                self.judge.has_lost_something();
            }
            if self.was_home && (sense == CARD_CHANGED || sense == NO_CARD) {
                self.hides_card = false;
                self.judge
                    .kill(now, format!("the stick has said {sense:x?}"));
            }
        }
    }

    fn forbid_sync(&mut self) {
        self.is_sync_forbidden = true;
        self.judge.never_covers();
    }

    fn must_read_table(&mut self) {
        let table = self.disk.table.iter().cloned().flatten();
        self.unread = Some(table.collect());
        if self.was_home {
            self.judge.may_lose_cache();
        }
    }

    /// The driver has given an order up that has taken too long.
    pub fn give_up(&mut self, task: Task) {
        self.phase = Phase::Lost("an order has taken too long");
        self.is_sending_halted |= matches!(task, Task::Send { .. });
        self.is_receiving_halted |= matches!(task, Task::Receive { .. });
    }

    /// Carries out the order "reset", which clears both endpoints too.
    pub fn reset(&mut self, now: u64) -> Reply {
        self.begin();
        self.resets.push(now);
        self.judge.excuse(now, "a reset");
        if !self.can_reset {
            return Reply::new(Ending::Refused, 0);
        }
        self.phase = Phase::Command;
        self.is_sending_halted = false;
        self.is_receiving_halted = false;
        self.sense = NOTHING;
        if self.loses_at_reset {
            self.lose_cache();
        }
        self.swap();
        if self.tells_of_reset {
            self.attentions.insert(0, (0x70, RESTARTED));
        }
        Reply::new(Ending::Worked, 0)
    }

    /// Carries out the orders to clear an endpoint.
    pub fn clear(&mut self, is_sending: bool) -> Reply {
        self.begin();
        if let Phase::Lost(why) = self.phase {
            panic!("no reset, although {why}");
        }
        let halted = if is_sending {
            &mut self.is_sending_halted
        } else {
            &mut self.is_receiving_halted
        };
        assert!(std::mem::take(halted), "cleared an endpoint that works");
        Reply::new(Ending::Worked, 0)
    }

    /// The driver has fetched one of the two orders with which a server gives a device away.
    pub fn leave(&mut self, now: u64, left: Left) {
        assert_eq!(self.left, None, "given away twice");
        self.left = Some((now, left));
    }

    pub fn sector_size(&self) -> usize {
        self.disk.sector
    }

    pub fn is_home(&self) -> bool {
        self.home.is_some()
    }
}
