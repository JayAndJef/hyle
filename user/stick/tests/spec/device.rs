//! A stick on paper, from "USB Mass Storage Class, Bulk-Only Transport" 1.0 and from SCSI.
//!
//! It checks every command, and panics if the server does something that a real stick could take
//! badly. With a [`Fault`], it behaves like the sticks that make trouble.

use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use protocol::usb_devices::{Ending, Task};

/// Thousandths of a second in the unit of the tests, which is a millionth.
pub const MS: u64 = 1_000;

/// The commands that the page names. No stick gets another one.
pub const TEST_UNIT_READY: u8 = 0x00;
pub const REQUEST_SENSE: u8 = 0x03;
pub const INQUIRY: u8 = 0x12;
pub const MODE_SENSE: u8 = 0x1a;
pub const READ_CAPACITY: u8 = 0x25;
pub const READ: u8 = 0x28;
pub const WRITE: u8 = 0x2a;
pub const SYNCHRONIZE: u8 = 0x35;

/// The key and the code of a reason.
pub type Sense = (u8, u8);
pub const RESET_HAPPENED: Sense = (6, 0x29);
pub const CARD_CHANGED: Sense = (6, 0x28);
pub const NO_CARD: Sense = (2, 0x3a);
pub const NOT_READY_YET: Sense = (2, 0x04);
pub const PROTECTED: Sense = (7, 0x27);
pub const UNREADABLE: Sense = (3, 0x11);
pub const UNKNOWN_COMMAND: Sense = (5, 0x20);

/// What is on a stick. Copies share everything that they have not changed.
#[derive(Clone, Debug)]
pub struct Disk {
    pub sector: usize,
    pub sectors: u64,
    base: Rc<Vec<u8>>,
    changes: BTreeMap<u64, Vec<u8>>,
}

impl Disk {
    /// A stick with these bytes. The rest is full of zeros.
    pub fn new(mut bytes: Vec<u8>, sector: usize) -> Self {
        assert!(bytes.len().is_multiple_of(sector));
        let sectors = (bytes.len() / sector) as u64;
        // Most of a new file system is empty, and there are many sticks at the same time.
        let used = bytes.iter().rposition(|byte| *byte != 0);
        bytes.truncate(used.map_or(0, |last| last + 1).next_multiple_of(sector));
        bytes.shrink_to_fit();
        Self {
            sector,
            sectors,
            base: Rc::new(bytes),
            changes: BTreeMap::new(),
        }
    }

    pub fn read(&self, number: u64) -> Vec<u8> {
        if let Some(changed) = self.changes.get(&number) {
            return changed.clone();
        }
        let start = usize::try_from(number).unwrap() * self.sector;
        let bytes = self.base.get(start..start + self.sector);
        bytes.map_or_else(|| vec![0; self.sector], <[u8]>::to_vec)
    }

    pub fn write(&mut self, number: u64, bytes: &[u8]) {
        assert_eq!(bytes.len(), self.sector);
        assert!(number < self.sectors);
        self.changes.insert(number, bytes.to_vec());
    }

    /// Returns everything.
    pub fn bytes(&self) -> Vec<u8> {
        // A huge stick only shows what is in use.
        let size = usize::try_from(self.sectors).unwrap() * self.sector;
        let size = size.clamp(self.base.len(), 80 << 20);
        let mut bytes = vec![0; size];
        bytes[..self.base.len()].copy_from_slice(&self.base);
        for (number, changed) in &self.changes {
            let start = usize::try_from(*number).unwrap() * self.sector;
            if bytes.len() < start + self.sector {
                bytes.resize(start + self.sector, 0);
            }
            bytes[start..start + self.sector].copy_from_slice(changed);
        }
        bytes
    }

    /// Returns which sectors were written since the start.
    pub fn changed(&self) -> impl Iterator<Item = u64> {
        self.changes.keys().copied()
    }
}

/// One command that the stick has got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub at: u64,
    pub code: u8,
    /// The first sector and how many, for reading and writing.
    pub first: u64,
    pub count: u64,
    /// The number that the status repeats.
    pub tag: u32,
}

/// The three parts of a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Command,
    Data,
    Status,
}

/// What a stick does wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// It refuses the command itself.
    RefuseCommand,
    /// It refuses the data after so many bytes. The status has this reason, or is 0.
    RefuseData(usize, Option<Sense>),
    /// It refuses the status so many times.
    RefuseStatus(usize),
    /// The command fails with this reason.
    Fail(Sense),
    /// The status is this one, whatever has happened.
    Status(u8),
    /// The status is 0, but says that so many bytes have not moved.
    Missing(u32),
    /// It sends or takes so many bytes less, and says so.
    Less(usize),
    /// The status has so many bytes.
    StatusLength(usize),
    /// The status has another signature.
    WrongSignature,
    /// The status belongs to another command.
    WrongNumber,
    /// There are errors on the line.
    Line(Part),
    /// It never ends this part.
    Hang(Part),
    /// It takes so many thousandths of a second longer for this part.
    Slow(Part, u64),
}

/// When a stick does something wrong.
#[derive(Clone, Copy, Debug)]
pub struct Fault {
    /// Only for this command.
    pub code: u8,
    /// How many of them go well before.
    pub skip: usize,
    /// How many of them go wrong.
    pub times: usize,
    pub trouble: Trouble,
}

/// What the stick does with the command for the cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cache {
    Works,
    /// It does not know the command.
    Unknown,
    /// It refuses the command for the cache, and wants a reset.
    Refuses,
    /// It never answers.
    Hangs,
}

/// What the stick waits for.
#[derive(Clone, Debug)]
enum Phase {
    Command,
    /// It sends this, and has promised so many bytes.
    Sends(Vec<u8>, usize, Ends),
    /// It takes so many bytes, for these sectors.
    Takes(Vec<u8>, usize, Ends),
    Status(Ends),
    /// Both sides have lost step. Only a reset helps.
    Lost(&'static str),
}

/// How a command will end.
#[derive(Clone, Copy, Debug)]
struct Ends {
    command: (u8, u64, u64),
    tag: u32,
    sense: Option<Sense>,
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

pub struct Stick {
    pub maker: u16,
    pub model: u16,
    pub disk: Disk,
    /// The only sectors that the server may write.
    pub area: Range<u64>,
    /// What was in the sectors that are only in the cache.
    pub unstored: BTreeMap<u64, Vec<u8>>,
    pub cache: Cache,
    /// What kind of device it says it is.
    pub kind: u8,
    /// How many thousandths of a second after the first command it is ready.
    pub ready_after: Option<u64>,
    first_command: Option<u64>,
    /// Reasons that the next commands get, before they do anything.
    pub attentions: Vec<Sense>,
    /// Whether it says after a reset that there was one.
    pub tells_of_reset: bool,
    /// Whether it says that nobody can write, and whether that is so.
    pub says_protected: bool,
    pub is_protected: bool,
    /// Whether MODE SENSE works.
    pub has_modes: bool,
    /// What READ CAPACITY says instead of the truth.
    pub capacity: Option<(u32, u32)>,
    /// Whether it refuses data that it does not have. Otherwise, it sends a short packet.
    pub refuses_missing: bool,
    /// Whether it says after every command that nothing has moved.
    pub counts_wrong: bool,
    /// Whether a reset works.
    pub can_reset: bool,
    pub bad_sectors: Range<u64>,
    pub faults: Vec<Fault>,
    /// The card that is there as soon as the reader says for the first time that it was changed.
    pub next_card: Option<Disk>,
    phase: Phase,
    is_sending_halted: bool,
    is_receiving_halted: bool,
    sense: Sense,
    /// Everything that it was asked for.
    pub commands: Vec<Command>,
    pub orders: usize,
    pub resets: Vec<u64>,
    /// Before which order somebody pulls it out, and how many bytes of that order still get there.
    pub pull_at: Option<(usize, usize)>,
    pub is_gone: bool,
    /// Whether the driver was told to forget it.
    pub is_forgotten: bool,
}

impl Stick {
    /// A good stick, whose file system is in these sectors.
    pub fn new(disk: Disk, area: Range<u64>) -> Self {
        assert!(area.end <= disk.sectors);
        Self {
            maker: 0x0781,
            model: 0x5567,
            disk,
            area,
            unstored: BTreeMap::new(),
            cache: Cache::Works,
            kind: 0,
            ready_after: Some(0),
            first_command: None,
            attentions: Vec::new(),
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
            next_card: None,
            phase: Phase::Command,
            is_sending_halted: false,
            is_receiving_halted: false,
            sense: (0, 0),
            commands: Vec::new(),
            orders: 0,
            resets: Vec::new(),
            pull_at: None,
            is_gone: false,
            is_forgotten: false,
        }
    }

    /// Lets commands of this kind go wrong.
    pub fn fail(&mut self, code: u8, skip: usize, times: usize, trouble: Trouble) {
        self.faults.push(Fault {
            code,
            skip,
            times,
            trouble,
        });
    }

    /// Returns how often it has got a command.
    pub fn count(&self, code: u8) -> usize {
        let commands = self.commands.iter();
        commands.filter(|command| command.code == code).count()
    }

    /// Returns the times at which it has got a command.
    pub fn times(&self, code: u8) -> Vec<u64> {
        let commands = self.commands.iter();
        let commands = commands.filter(|command| command.code == code);
        commands.map(|command| command.at).collect()
    }

    /// Somebody puts another card into the reader.
    pub fn change_card(&mut self, disk: Disk, area: Range<u64>) {
        self.disk = disk;
        self.area = area;
        self.unstored.clear();
        self.attentions = vec![CARD_CHANGED];
    }

    /// Loses what is only in the cache, as without power.
    pub fn lose_cache(&mut self) {
        for (number, old) in std::mem::take(&mut self.unstored) {
            self.disk.write(number, &old);
        }
    }

    /// Begins anew, because somebody has plugged it in.
    pub fn power_on(&mut self) {
        self.is_gone = false;
        self.is_forgotten = false;
        self.phase = Phase::Command;
        self.is_sending_halted = false;
        self.is_receiving_halted = false;
        self.sense = (0, 0);
        self.first_command = None;
        self.commands.clear();
    }

    /// Notes one more order. Returns whether somebody pulls the stick out now, and how much of the
    /// order still gets there.
    fn begin(&mut self) -> Option<usize> {
        assert!(!self.is_forgotten, "an order after `forget`");
        assert!(!self.is_gone, "an order for a stick that is gone");
        let rest = self.pull_at.filter(|(order, _)| *order == self.orders);
        self.orders += 1;
        rest.map(|(_, bytes)| {
            self.is_gone = true;
            bytes
        })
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

    /// Carries out the order "send".
    pub fn send(&mut self, bytes: &[u8], now: u64) -> Reply {
        assert!((1..=65_536).contains(&bytes.len()));
        let part = self.begin();
        assert!(
            !self.is_sending_halted,
            "sent to an endpoint that stands still"
        );
        match std::mem::replace(&mut self.phase, Phase::Command) {
            Phase::Lost(why) => panic!("no reset, although {why}"),
            Phase::Command => {
                if part.is_some() {
                    return Reply::new(Ending::LineFailed, 0);
                }
                self.take_command(bytes, now)
            }
            Phase::Takes(mut got, want, ends) => {
                if let Some(part) = part {
                    // What has arrived in whole sectors may be stored.
                    got.extend(&bytes[..part.min(bytes.len())]);
                    if ends.sense.is_none() {
                        self.store(&ends, &got);
                    }
                    return Reply::new(Ending::LineFailed, 0);
                }
                if let Some(reply) = self.disturb(Part::Data, ends.trouble, true) {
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
            Some(Trouble::RefuseData(limit, sense)) => {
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
            ends.left = want - got.len();
            self.phase = Phase::Status(ends);
            return self.halt(true, Ending::Refused, moved);
        }
        got.extend(bytes);
        if got.len() < want {
            self.phase = Phase::Takes(got, want, ends);
            return Reply::new(Ending::Worked, bytes.len());
        }
        if ends.sense.is_some() {
            ends.left = want;
        } else {
            if let Some(Trouble::Less(less)) = ends.trouble {
                ends.left = less;
                got.truncate(want - less);
            }
            self.store(&ends, &got);
        }
        self.phase = Phase::Status(ends);
        let mut reply = Reply::new(Ending::Worked, bytes.len());
        if let Some(Trouble::Slow(Part::Data, more)) = ends.trouble {
            reply.time = Some(more * MS);
        }
        reply
    }

    /// Writes whole sectors into the cache.
    fn store(&mut self, ends: &Ends, bytes: &[u8]) {
        let (code, first, _) = ends.command;
        assert_eq!(code, WRITE);
        for (number, sector) in (first..).zip(bytes.chunks_exact(self.disk.sector)) {
            let old = self.disk.read(number);
            if self.cache == Cache::Works {
                self.unstored.entry(number).or_insert(old);
            }
            self.disk.write(number, sector);
        }
    }

    /// Checks everything in the 31 bytes, and begins the command.
    fn take_command(&mut self, bytes: &[u8], now: u64) -> Reply {
        assert_eq!(bytes.len(), 31, "a command has 31 bytes: {bytes:x?}");
        assert_eq!(&bytes[..4], b"USBC", "the signature of a command");
        let number = |place: usize| u32::from_le_bytes(bytes[place..place + 4].try_into().unwrap());
        let (tag, length) = (number(4), number(8) as usize);
        // Otherwise, a status that comes late would look like the right one.
        let last = self.commands.last().map(|command| command.tag);
        assert_ne!(last, Some(tag), "the number of a command comes again");
        let is_in = match bytes[12] {
            0x80 => true,
            0 => false,
            flags => panic!("the flags {flags:#x}"),
        };
        assert_eq!(bytes[13], 0, "only the first unit");
        let size = usize::from(bytes[14]);
        let (command, rest) = bytes[15..].split_at(size);
        assert!(rest.iter().all(|byte| *byte == 0), "{bytes:x?}");
        let (first, count) = self.check(command, length, is_in);
        let code = command[0];
        self.commands.push(Command {
            at: now,
            code,
            first,
            count,
            tag,
        });
        let since = now - *self.first_command.get_or_insert(now);

        let trouble = self.next_trouble(code);
        if let Some(reply) = self.disturb(Part::Command, trouble, true) {
            return reply;
        }
        let refuses = code == SYNCHRONIZE && self.cache == Cache::Refuses;
        if trouble == Some(Trouble::RefuseCommand) || refuses {
            self.phase = Phase::Lost("it has refused a command");
            return self.halt(true, Ending::Refused, 0);
        }
        let mut ends = Ends {
            command: (code, first, count),
            tag,
            sense: None,
            trouble,
            left: 0,
        };
        let data = match self.carry_out(command, since) {
            _ if matches!(trouble, Some(Trouble::Fail(_))) => {
                let Some(Trouble::Fail(sense)) = trouble else {
                    panic!("no reason");
                };
                Err(sense)
            }
            result => result,
        };
        let data = match data {
            Ok(mut data) => {
                if let Some(Trouble::Missing(missing)) = trouble {
                    // What has not moved is not what is on the stick.
                    let start = data.len().saturating_sub(missing as usize);
                    data[start..].fill(0xaa);
                }
                data
            }
            Err(sense) => {
                if sense == CARD_CHANGED
                    && let Some(card) = self.next_card.take()
                {
                    self.disk = card;
                    self.unstored.clear();
                }
                ends.sense = Some(sense);
                Vec::new()
            }
        };
        self.phase = if length == 0 {
            Phase::Status(ends)
        } else if is_in {
            Phase::Sends(data, length, ends)
        } else {
            Phase::Takes(Vec::new(), length, ends)
        };
        let mut reply = Reply::new(Ending::Worked, 31);
        if let Some(Trouble::Slow(Part::Command, more)) = trouble {
            reply.time = Some(more * MS);
        }
        reply
    }

    /// Returns what goes wrong with a command, and counts it.
    fn next_trouble(&mut self, code: u8) -> Option<Trouble> {
        let mut found = None;
        for fault in self.faults.iter_mut().filter(|fault| fault.code == code) {
            if fault.skip > 0 {
                fault.skip -= 1;
            } else if fault.times > 0 && found.is_none() {
                fault.times -= 1;
                found = Some(fault.trouble);
            }
        }
        found
    }

    /// Checks a command against the page. Returns the first sector and how many.
    fn check(&self, command: &[u8], length: usize, is_in: bool) -> (u64, u64) {
        let is = |expected: &[u8], data: usize, direction: bool| {
            assert_eq!(command, expected);
            assert_eq!(length, data, "the length of {command:x?}");
            // Without data, the direction means nothing.
            assert!(is_in == direction || data == 0, "{command:x?}");
            (0, 0)
        };
        match command[0] {
            TEST_UNIT_READY => is(&[0; 6], 0, true),
            REQUEST_SENSE => is(&[REQUEST_SENSE, 0, 0, 0, 18, 0], 18, true),
            INQUIRY => is(&[INQUIRY, 0, 0, 0, 36, 0], 36, true),
            MODE_SENSE => is(&[MODE_SENSE, 0, 0x3f, 0, 192, 0], 192, true),
            READ_CAPACITY => is(&[READ_CAPACITY, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8, true),
            SYNCHRONIZE => is(&[SYNCHRONIZE, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, true),
            code @ (READ | WRITE) => {
                let [_, flags, a, b, c, d, group, high, low, control] = *command else {
                    panic!("{command:x?} has not 10 bytes");
                };
                assert_eq!((flags, group, control), (0, 0, 0), "{command:x?}");
                let first = u64::from(u32::from_be_bytes([a, b, c, d]));
                let count = u64::from(u16::from_be_bytes([high, low]));
                assert!(count > 0, "a command for nothing");
                assert_eq!(length, usize::try_from(count).unwrap() * self.disk.sector);
                assert_eq!(is_in, code == READ, "the direction of {command:x?}");
                assert!(first + count <= self.disk.sectors, "outside of the stick");
                if code == WRITE {
                    let all = first..first + count;
                    assert!(
                        self.area.start <= all.start && all.end <= self.area.end,
                        "wrote to {all:?} outside of the file system in {:?}",
                        self.area
                    );
                }
                (first, count)
            }
            code => panic!("no stick knows the command {code:#x} for sure"),
        }
    }

    /// Carries out a command, and returns what it sends.
    fn carry_out(&mut self, command: &[u8], since: u64) -> Result<Vec<u8>, Sense> {
        let code = command[0];
        if code == REQUEST_SENSE {
            let (key, asc) = std::mem::take(&mut self.sense);
            let mut data = vec![0; 18];
            (data[0], data[2], data[7], data[12]) = (0x70, key, 10, asc);
            return Ok(data);
        }
        if code == INQUIRY {
            let mut data = vec![self.kind, 0x80, 4, 2, 31, 0, 0, 0];
            // Texts of a stick can hold anything.
            data.extend(b"EVIL\x1b[2J\nWARN /usb is gone    ");
            data.resize(36, b'!');
            return Ok(data);
        }
        if !self.attentions.is_empty() {
            return Err(self.attentions.remove(0));
        }
        match self.ready_after {
            None => return Err(NO_CARD),
            Some(ready) if since < ready * MS => return Err(NOT_READY_YET),
            Some(_) => {}
        }
        let (first, count) = self.check_place(command);
        match code {
            TEST_UNIT_READY => Ok(Vec::new()),
            READ_CAPACITY => {
                let last = u32::try_from(self.disk.sectors - 1).unwrap();
                let size = u32::try_from(self.disk.sector).unwrap();
                let (last, size) = self.capacity.unwrap_or((last, size));
                Ok([last.to_be_bytes(), size.to_be_bytes()].concat())
            }
            MODE_SENSE if self.has_modes => {
                // The head, and one page.
                let flags = if self.says_protected { 0x80 } else { 0 };
                Ok(vec![
                    15, 0, flags, 0, 0x1c, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                ])
            }
            READ => {
                let all = first..first + count;
                let bad = all.clone().any(|number| self.bad_sectors.contains(&number));
                if bad {
                    return Err(UNREADABLE);
                }
                Ok(all.flat_map(|number| self.disk.read(number)).collect())
            }
            WRITE if self.is_protected => Err(PROTECTED),
            WRITE => Ok(Vec::new()),
            SYNCHRONIZE if self.cache == Cache::Works => {
                self.unstored.clear();
                Ok(Vec::new())
            }
            SYNCHRONIZE if self.cache == Cache::Hangs => Ok(Vec::new()),
            _ => Err(UNKNOWN_COMMAND),
        }
    }

    /// Returns the sectors of a command that has been checked.
    fn check_place(&self, command: &[u8]) -> (u64, u64) {
        match self.commands.last() {
            Some(last) if last.code == command[0] => (last.first, last.count),
            _ => panic!("the command was not noted"),
        }
    }

    /// Carries out the order "receive".
    pub fn receive(&mut self, most: usize) -> Reply {
        assert!((1..=65_536).contains(&most));
        if self.begin().is_some() {
            return Reply::new(Ending::LineFailed, 0);
        }
        assert!(
            !self.is_receiving_halted,
            "received from an endpoint that stands still"
        );
        match std::mem::replace(&mut self.phase, Phase::Command) {
            Phase::Lost(why) => panic!("no reset, although {why}"),
            Phase::Sends(data, left, ends) => self.send_data(data, left, ends, most),
            Phase::Status(ends) => {
                assert!(most >= 13, "no room for the status");
                self.send_status(ends)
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
                ends.sense = sense;
            }
            Some(Trouble::RefuseData(limit, sense)) => {
                ends.trouble = Some(Trouble::RefuseData(limit.saturating_sub(most), sense));
            }
            Some(Trouble::Less(less)) => {
                data.truncate(left - less.min(left));
                ends.trouble = None;
            }
            _ => {}
        }
        let is_short = data.len() < most;
        let rest = data.split_off(most.min(data.len()));
        let moved = data.len();
        let left = left - moved;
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
        if let Some(Trouble::Slow(Part::Data, more)) = ends.trouble {
            reply.time = Some(more * MS);
        }
        reply.bytes = data;
        reply
    }

    fn send_status(&mut self, mut ends: Ends) -> Reply {
        let trouble = ends.trouble;
        if ends.command.0 == SYNCHRONIZE && self.cache == Cache::Hangs {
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
        if self.counts_wrong && ends.sense.is_none() {
            // As if nothing had moved.
            let (code, _, count) = ends.command;
            left = match code {
                INQUIRY => 36,
                READ | WRITE => {
                    u32::try_from(count).unwrap() * u32::try_from(self.disk.sector).unwrap()
                }
                _ => left,
            };
        }
        if let Some(sense) = ends.sense {
            self.sense = sense;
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
        if let Some(Trouble::Slow(Part::Status, more)) = trouble {
            reply.time = Some(more * MS);
        }
        reply.bytes = data;
        reply
    }

    /// The driver has given an order up that has taken too long.
    pub fn give_up(&mut self, task: Task) {
        self.phase = Phase::Lost("an order has taken too long");
        self.is_sending_halted |= matches!(task, Task::Send { .. });
        self.is_receiving_halted |= matches!(task, Task::Receive { .. });
    }

    /// Carries out the order "reset", which clears both endpoints too.
    pub fn reset(&mut self, now: u64) -> Reply {
        if self.begin().is_some() {
            return Reply::new(Ending::LineFailed, 0);
        }
        self.resets.push(now);
        if !self.can_reset {
            return Reply::new(Ending::Refused, 0);
        }
        self.phase = Phase::Command;
        self.is_sending_halted = false;
        self.is_receiving_halted = false;
        if self.tells_of_reset {
            self.attentions.insert(0, RESET_HAPPENED);
        }
        Reply::new(Ending::Worked, 0)
    }

    /// Carries out the orders to clear an endpoint.
    pub fn clear(&mut self, is_sending: bool) -> Reply {
        if self.begin().is_some() {
            return Reply::new(Ending::LineFailed, 0);
        }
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
}
