//! A stick on paper that is stricter than a real one: it panics as soon as an order breaks a rule
//! of "Bulk-Only Transport", SPC-4 or SBC-3, or a write leaves the file system.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Range;
use std::vec;
use std::vec::Vec;

use protocol::usb_devices::Ending;

use super::api::{Done, Order};

/// What goes wrong with one order. The stick takes the first order for number 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Misstep {
    /// The endpoint stands still.
    Refuses,
    /// There are errors on the line.
    Line,
    /// Nothing comes in time.
    TooLong,
    /// Only so many bytes move, and the status says how many are missing.
    Short(usize),
    /// The same, but the status says nothing of that.
    ShortSecretly(usize),
    /// If this order receives a status, it is wrong like this.
    Status(Wrong),
}

/// How a status is wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong {
    Signature,
    /// The one of the command before.
    Number,
    /// It has only so many bytes.
    Length(usize),
    /// The code, such as 2 for "out of step".
    Code(u8),
    /// It says about a complete command that so many bytes are missing.
    Missing(u32),
}

/// Which part of a command an order carries out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Command,
    DataIn,
    DataOut,
    Status,
    /// It clears an endpoint, or resets the stick.
    Repair,
}

/// What the stick does with SYNCHRONIZE CACHE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cache {
    Stores,
    Unknown,
    /// It never answers this command, and only a reset helps.
    Hangs,
    /// It refuses the 31 bytes, as if they were no command at all.
    Refuses,
    /// It takes the command, but says with this number that both sides have lost step.
    LosesStep(u8),
}

/// What the stick waits for.
#[derive(Clone, Debug)]
enum Phase {
    Command,
    /// It sends these bytes, and then this status.
    Sends(Vec<u8>, State),
    /// It wants to have so many bytes from this sector on.
    Takes(u64, usize, State),
    /// It refuses the data in this direction, and then has this status.
    Fails {
        receives: bool,
        state: State,
    },
    Status(State),
    /// Nothing but a reset helps.
    Lost,
}

/// How the command will end.
#[derive(Clone, Copy, Debug)]
struct State {
    code: u8,
    missing: u32,
}

const WORKED: State = State {
    code: 0,
    missing: 0,
};

/// How a command goes wrong.
#[derive(Clone, Debug, Default)]
pub struct Way {
    /// Missteps, by the number of the order after the first one of the command.
    pub missteps: Vec<(usize, Misstep)>,
    /// It fails, and says this: the form, the sense key and the code.
    pub reason: Option<(u8, u8, u8)>,
}

pub struct Stick {
    /// Everything on it.
    pub bytes: Vec<u8>,
    pub sector: usize,
    /// The sectors that may be written. If there are none, nobody checks that while there is
    /// [junk](Self::junk).
    pub writable: Range<u64>,
    pub is_protected: bool,
    pub cache: Cache,
    /// The answer to INQUIRY.
    pub inquiry: [u8; 36],
    /// The answer to READ CAPACITY, if it is not the right one.
    pub capacity: Option<[u8; 8]>,
    /// Whether it does not know MODE SENSE.
    pub has_no_modes: bool,
    /// Whether every status says that so many bytes are missing.
    pub always_missing: u32,
    /// Whether a command that fails sends no data, instead of letting the endpoint stand still.
    pub fails_quietly: bool,
    /// Sectors that cannot be read or written.
    pub bad: BTreeSet<u64>,
    /// Missteps by the number of the order.
    pub missteps: BTreeMap<usize, Misstep>,
    /// From this order on, it is gone.
    pub gone_at: Option<usize>,
    /// The next commands with this operation fail for this reason. `None` stands for each one.
    pub reasons: VecDeque<(Option<u8>, u8, u8)>,
    /// The same for a single command, by its number.
    pub reasons_at: BTreeMap<usize, (u8, u8)>,
    /// The form in which it says so, if it is not 0x70. With 0x71 and 0x73, it speaks about an
    /// earlier command.
    pub forms_at: BTreeMap<usize, u8>,
    /// What the next commands for the cache do, one after the other.
    pub at_cache: VecDeque<Way>,
    /// How many orders there have been to send such a command.
    pub cache_orders: usize,
    /// How many commands fail with "becoming ready", or with "no card", before it is ready.
    pub not_ready: usize,
    pub no_card: bool,
    /// How many orders and commands there have been.
    pub orders: usize,
    pub commands: Vec<[u8; 10]>,
    /// What each order was for.
    pub parts: Vec<Part>,
    /// If it is there, every answer is made of numbers that begin with this one, and nothing is
    /// checked.
    pub junk: Option<u64>,
    /// What it has stored for certain, if somebody wants to know that.
    pub stored: Option<Vec<u8>>,
    /// How many writes are only in its cache.
    pub unstored: usize,
    /// Whether nobody has to tell it any more to store its cache, because that has failed.
    pub ignores_cache: bool,
    /// How often it was reset.
    pub resets: usize,
    phase: Phase,
    /// Which endpoint stands still: for sending, and for receiving.
    halted: [bool; 2],
    sense: (u8, u8),
    /// The form of the next answer to REQUEST SENSE.
    form: u8,
    /// The number of the last command, and the one before.
    numbers: [Option<u32>; 2],
}

/// The name in the answer to INQUIRY. No log may contain it.
pub const NAME: &[u8; 28] = b"EvilCorp\x1b[31mRed Stick 0.01!";

impl Stick {
    /// Has these contents. Writes may go to the sectors `writable`.
    pub fn new(bytes: Vec<u8>, sector: usize, writable: Range<u64>) -> Self {
        let mut inquiry = [0; 36];
        inquiry[..8].copy_from_slice(&[0, 0x80, 4, 2, 31, 0, 0, 0]);
        inquiry[8..].copy_from_slice(NAME);
        Self {
            bytes,
            sector,
            writable,
            is_protected: false,
            cache: Cache::Stores,
            inquiry,
            capacity: None,
            has_no_modes: false,
            always_missing: 0,
            fails_quietly: false,
            bad: BTreeSet::new(),
            missteps: BTreeMap::new(),
            gone_at: None,
            // Every real one says after power on that it has been reset.
            reasons: VecDeque::from([(None, 6, 0x29)]),
            reasons_at: BTreeMap::new(),
            forms_at: BTreeMap::new(),
            at_cache: VecDeque::new(),
            cache_orders: 0,
            not_ready: 0,
            no_card: false,
            orders: 0,
            commands: Vec::new(),
            parts: Vec::new(),
            junk: None,
            stored: None,
            unstored: 0,
            ignores_cache: false,
            resets: 0,
            phase: Phase::Command,
            halted: [false; 2],
            sense: (0, 0),
            form: 0x70,
            numbers: [None; 2],
        }
    }

    /// Pulls it out, and plugs it in again. What it has misunderstood is forgotten.
    pub fn plugged_in_again(self) -> Self {
        let (is_protected, cache) = (self.is_protected, self.cache);
        let mut stick = Self::new(self.bytes, self.sector, self.writable);
        (stick.is_protected, stick.cache) = (is_protected, cache);
        stick
    }

    /// Returns how many commands with this operation there have been.
    pub fn count(&self, operation: u8) -> usize {
        let commands = self.commands.iter();
        commands.filter(|command| command[0] == operation).count()
    }

    /// Carries out an order. `None` if somebody has pulled the stick out.
    pub fn order(&mut self, order: Order<'_>) -> Option<Done> {
        let number = self.orders;
        self.orders += 1;
        if self.gone_at.is_some_and(|gone| number >= gone) {
            return None;
        }
        self.parts.push(match (&order, &self.phase) {
            (Order::Send(_), Phase::Command) => Part::Command,
            (Order::Send(_), _) => Part::DataOut,
            (Order::Receive(_), Phase::Status(_)) => Part::Status,
            (Order::Receive(_), _) => Part::DataIn,
            _ => Part::Repair,
        });
        if let (Order::Send(bytes), Phase::Command) = (&order, &self.phase)
            && bytes[15] == 0x35
        {
            self.cache_orders += 1;
            let way = self.at_cache.pop_front().unwrap_or_default();
            for (place, misstep) in way.missteps {
                self.missteps.insert(number + place, misstep);
            }
            if let Some((form, key, code)) = way.reason {
                self.reasons_at.insert(self.commands.len(), (key, code));
                self.forms_at.insert(self.commands.len(), form);
            }
        }
        let stores = match &order {
            Order::Send(bytes) if bytes.len() == 31 => bytes[15] == 0x35,
            _ => self
                .commands
                .last()
                .is_some_and(|command| command[0] == 0x35),
        };
        if stores && self.missteps.get(&number) == Some(&Misstep::TooLong) {
            self.ignores_cache = true;
        }
        if self.junk.is_some() {
            return Some(self.answer_junk(order));
        }
        let misstep = self.missteps.remove(&number);
        Some(match order {
            Order::Reset => self.reset(misstep),
            Order::ClearSending => self.clear(0, misstep),
            Order::ClearReceiving => self.clear(1, misstep),
            Order::Send(bytes) => self.send(bytes, misstep),
            Order::Receive(room) => self.receive(room, misstep),
        })
    }

    /// Returns the next number that means nothing.
    fn next_junk(&mut self) -> u64 {
        let state = self.junk.as_mut().unwrap();
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    /// Answers with junk that is now and then nearly right.
    fn answer_junk(&mut self, order: Order<'_>) -> Done {
        let ending = match self.next_junk() % 40 {
            0 => Ending::Refused,
            1 => Ending::LineFailed,
            2 => Ending::TookTooLong,
            _ => Ending::Worked,
        };
        let bytes = match order {
            Order::Send(bytes) => {
                if bytes.starts_with(b"USBC") {
                    if bytes[15] == 0x2a && !self.writable.is_empty() {
                        let first = u32::from_be_bytes(bytes[17..21].try_into().unwrap());
                        let count = u16::from_be_bytes([bytes[22], bytes[23]]);
                        self.check_write(first.into(), count.into());
                    }
                    self.numbers[0] = Some(u32::from_le_bytes(bytes[4..8].try_into().unwrap()));
                }
                bytes.len()
            }
            Order::Receive(room) => {
                for byte in room.iter_mut() {
                    // Many zeros make more of the answers possible.
                    let junk = self.next_junk();
                    *byte = if junk.is_multiple_of(4) {
                        (junk >> 8) as u8
                    } else {
                        0
                    };
                }
                if room.len() == 13 {
                    room[..4].copy_from_slice(b"USBS");
                    room[4..8].copy_from_slice(&self.numbers[0].unwrap_or(0).to_le_bytes());
                    room[12] %= 3;
                } else if room.len() == 8 {
                    room[4..].copy_from_slice(&[0, 0, 2, 0]);
                } else if room.len() >= 512 {
                    // Nearly the right sectors, or others.
                    let sector = self.next_junk() % 16;
                    let start = if sector < 10 {
                        0
                    } else {
                        sector as usize * 512
                    };
                    room.copy_from_slice(&self.bytes[start..start + room.len()]);
                    for _ in 0..self.next_junk() % 3 {
                        let place = self.next_junk() as usize % room.len();
                        room[place] = self.next_junk() as u8;
                    }
                }
                let count = room.len();
                if self.next_junk().is_multiple_of(20) {
                    self.next_junk() as usize % count
                } else {
                    count
                }
            }
            _ => 0,
        };
        Done { ending, bytes }
    }

    /// Ends an order that went wrong on the line. Then only a reset helps.
    fn lose(&mut self, endpoint: usize, ending: Ending) -> Done {
        self.halted[endpoint] = true;
        self.phase = Phase::Lost;
        Done { ending, bytes: 0 }
    }

    fn reset(&mut self, misstep: Option<Misstep>) -> Done {
        self.resets += 1;
        if let Some(ending) = misstep.and_then(ending) {
            return Done { ending, bytes: 0 };
        }
        self.phase = Phase::Command;
        self.halted = [false; 2];
        done(0)
    }

    fn clear(&mut self, endpoint: usize, misstep: Option<Misstep>) -> Done {
        assert!(self.halted[endpoint], "this endpoint does not stand still");
        assert!(
            !matches!(self.phase, Phase::Lost),
            "only a reset helps after such an error"
        );
        if let Some(ending) = misstep.and_then(ending) {
            return self.lose(endpoint, ending);
        }
        self.halted[endpoint] = false;
        done(0)
    }

    fn send(&mut self, bytes: &[u8], misstep: Option<Misstep>) -> Done {
        assert!(!self.halted[0], "the endpoint for sending stands still");
        assert!((1..=65_536).contains(&bytes.len()));
        if let Some(ending @ (Ending::LineFailed | Ending::TookTooLong)) = misstep.and_then(ending)
        {
            return self.lose(0, ending);
        }
        match self.phase.clone() {
            Phase::Command => match misstep {
                Some(Misstep::Refuses) => self.lose(0, Ending::Refused),
                Some(Misstep::Short(count) | Misstep::ShortSecretly(count)) => {
                    self.phase = Phase::Lost;
                    done(count.min(30))
                }
                _ => {
                    self.take_command(bytes);
                    if bytes[15] == 0x35 && self.cache == Cache::Refuses {
                        self.ignores_cache = true;
                        return self.lose(0, Ending::Refused);
                    }
                    done(31)
                }
            },
            Phase::Takes(first, size, state) => {
                assert_eq!(
                    bytes.len(),
                    size,
                    "the data has another size than the command"
                );
                let (count, state) = match misstep {
                    Some(Misstep::Refuses) => {
                        self.sense = (3, 0x0c);
                        (
                            size / 2,
                            State {
                                code: 1,
                                missing: 0,
                            },
                        )
                    }
                    Some(Misstep::Short(count)) => {
                        let count = count.min(size);
                        let missing = (size - count) as u32;
                        (count, State { missing, ..state })
                    }
                    Some(Misstep::ShortSecretly(count)) => (count.min(size), state),
                    _ => (size, state),
                };
                // A stick writes only whole sectors.
                let count = count / self.sector * self.sector;
                let start = first as usize * self.sector;
                self.bytes[start..start + count].copy_from_slice(&bytes[..count]);
                self.unstored += 1;
                self.phase = Phase::Status(state);
                if misstep == Some(Misstep::Refuses) {
                    self.halted[0] = true;
                    return Done {
                        ending: Ending::Refused,
                        bytes: count,
                    };
                }
                done(count)
            }
            Phase::Fails {
                receives: false,
                state,
            } => {
                self.phase = Phase::Status(state);
                self.halted[0] = true;
                Done {
                    ending: Ending::Refused,
                    bytes: 0,
                }
            }
            phase => panic!("nobody waits for these {} bytes: {phase:?}", bytes.len()),
        }
    }

    fn receive(&mut self, room: &mut [u8], misstep: Option<Misstep>) -> Done {
        assert!(!self.halted[1], "the endpoint for receiving stands still");
        assert!((1..=65_536).contains(&room.len()));
        if let Some(ending @ (Ending::LineFailed | Ending::TookTooLong)) = misstep.and_then(ending)
        {
            return self.lose(1, ending);
        }
        match self.phase.clone() {
            Phase::Sends(bytes, state) => {
                assert_eq!(room.len(), bytes.len(), "the room has another size");
                let (count, state) = match misstep {
                    Some(Misstep::Refuses) => {
                        self.sense = (3, 0x11);
                        self.halted[1] = true;
                        (
                            0,
                            State {
                                code: 1,
                                missing: 0,
                            },
                        )
                    }
                    Some(Misstep::Short(count)) => {
                        let count = count.min(bytes.len());
                        let missing = (bytes.len() - count) as u32;
                        (count, State { missing, ..state })
                    }
                    Some(Misstep::ShortSecretly(count)) => (count.min(bytes.len()), state),
                    _ => (bytes.len(), state),
                };
                room[..count].copy_from_slice(&bytes[..count]);
                self.phase = Phase::Status(state);
                if misstep == Some(Misstep::Refuses) {
                    return Done {
                        ending: Ending::Refused,
                        bytes: 0,
                    };
                }
                done(count)
            }
            Phase::Fails {
                receives: true,
                state,
            } => {
                self.phase = Phase::Status(state);
                if self.fails_quietly {
                    return done(0);
                }
                self.halted[1] = true;
                Done {
                    ending: Ending::Refused,
                    bytes: 0,
                }
            }
            Phase::Status(state) => {
                assert_eq!(room.len(), 13, "a status has 13 bytes");
                self.send_status(room, state, misstep)
            }
            phase => panic!("nothing comes now: {phase:?}"),
        }
    }

    fn send_status(&mut self, room: &mut [u8], state: State, misstep: Option<Misstep>) -> Done {
        if misstep == Some(Misstep::Refuses) {
            // It keeps the status for the next attempt.
            self.halted[1] = true;
            return Done {
                ending: Ending::Refused,
                bytes: 0,
            };
        }
        let wrong = match misstep {
            Some(Misstep::Status(wrong)) => Some(wrong),
            _ => None,
        };
        self.phase = Phase::Command;
        let [number, before] = self.numbers;
        let mut status = [0; 13];
        status[..4].copy_from_slice(b"USBS");
        status[4..8].copy_from_slice(&number.unwrap().to_le_bytes());
        let mut missing = state.missing + self.always_missing;
        status[12] = state.code;
        let mut count = 13;
        match wrong {
            Some(Wrong::Signature) => status[3] = b'C',
            Some(Wrong::Number) => {
                status[4..8].copy_from_slice(&before.unwrap_or(77).to_le_bytes());
            }
            Some(Wrong::Length(length)) => count = length,
            Some(Wrong::Code(code)) => status[12] = code,
            Some(Wrong::Missing(bytes)) => missing = bytes,
            None => {}
        }
        if !matches!(wrong, None | Some(Wrong::Missing(_) | Wrong::Code(0 | 1))) {
            self.phase = Phase::Lost;
        }
        status[8..12].copy_from_slice(&missing.to_le_bytes());
        room[..count].copy_from_slice(&status[..count]);
        done(count)
    }

    /// Checks a command, and begins to carry it out.
    fn take_command(&mut self, bytes: &[u8]) {
        assert_eq!(bytes.len(), 31, "a command has 31 bytes");
        assert_eq!(&bytes[..4], b"USBC");
        let long = |place: usize| u32::from_le_bytes(bytes[place..place + 4].try_into().unwrap());
        let (number, size) = (long(4), long(8) as usize);
        assert_ne!(
            Some(number),
            self.numbers[0],
            "two commands with one number"
        );
        self.numbers = [Some(number), self.numbers[0]];
        let is_in = match bytes[12] {
            0x80 => true,
            0 => false,
            flags => panic!("the flags are {flags:#x}"),
        };
        assert_eq!(bytes[13], 0, "only the first unit is used");
        let command: [u8; 10] = bytes[15..25].try_into().unwrap();
        assert!(bytes[25..].iter().all(|byte| *byte == 0));
        self.commands.push(command);

        let length = bytes[14];
        let operation = command[0];
        assert_eq!(length, if operation < 0x20 { 6 } else { 10 }, "the length");
        assert!(command[usize::from(length)..].iter().all(|byte| *byte == 0));
        let first = u64::from(u32::from_be_bytes(command[2..6].try_into().unwrap()));
        let count = u64::from(u16::from_be_bytes([command[7], command[8]]));
        let sectors = (self.bytes.len() / self.sector) as u64;
        let mut sends = None;
        let mut takes = None;
        match operation {
            0x00 => assert_eq!(command, [0; 10]),
            0x03 => {
                assert_eq!(command, [3, 0, 0, 0, 18, 0, 0, 0, 0, 0]);
                let (key, code) = std::mem::take(&mut self.sense);
                let mut answer = vec![0; 18];
                answer[0] = std::mem::replace(&mut self.form, 0x70);
                if matches!(answer[0], 0x72 | 0x73) {
                    (answer[1], answer[2]) = (key, code);
                } else {
                    (answer[2], answer[7], answer[12]) = (key, 10, code);
                }
                sends = Some(answer);
            }
            0x12 => {
                assert_eq!(command, [0x12, 0, 0, 0, 36, 0, 0, 0, 0, 0]);
                sends = Some(self.inquiry.to_vec());
            }
            0x1a => {
                assert_eq!(command, [0x1a, 0, 0x3f, 0, 192, 0, 0, 0, 0, 0]);
                let mut answer = vec![0; 192];
                (answer[0], answer[2]) = (0x23, u8::from(self.is_protected) << 7);
                sends = Some(answer);
            }
            0x25 => {
                assert_eq!(command, [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                let right = || {
                    let mut answer = [0; 8];
                    answer[..4].copy_from_slice(&(sectors as u32 - 1).to_be_bytes());
                    answer[4..].copy_from_slice(&(self.sector as u32).to_be_bytes());
                    answer
                };
                sends = Some(self.capacity.unwrap_or_else(right).to_vec());
            }
            0x28 | 0x2a => {
                assert_eq!((command[1], command[6], command[9]), (0, 0, 0));
                assert!(count > 0, "a transfer without sectors");
                assert!(first + count <= sectors, "behind the end of the stick");
                let start = first as usize * self.sector;
                let size = count as usize * self.sector;
                if operation == 0x28 {
                    sends = Some(self.bytes[start..start + size].to_vec());
                } else {
                    self.check_write(first, count);
                    takes = Some(size);
                }
            }
            0x35 => assert_eq!(command, [0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            _ => panic!("the command {operation:#x} is not allowed"),
        }
        let moves = sends.as_ref().map(Vec::len).or(takes).unwrap_or(0);
        assert_eq!(size, moves, "both lengths differ");
        assert!(is_in == sends.is_some(), "the direction is wrong");

        if let Some(sense) = self.refusal(operation, first..first + count) {
            self.ignores_cache |= operation == 0x35 && sense.0 == 5;
            self.sense = sense;
            let state = State {
                code: 1,
                missing: moves as u32,
            };
            self.phase = match size {
                0 => Phase::Status(state),
                _ => Phase::Fails {
                    receives: is_in,
                    state,
                },
            };
            return;
        }
        self.phase = if operation == 0x35 {
            if self.cache == Cache::Hangs {
                // The next order receives nothing.
                self.missteps.insert(self.orders, Misstep::TooLong);
            }
            if let Cache::LosesStep(code) = self.cache {
                self.ignores_cache = true;
                self.phase = Phase::Status(State { code, missing: 0 });
                return;
            }
            self.unstored = 0;
            if let Some(stored) = &mut self.stored {
                stored.clone_from(&self.bytes);
            }
            Phase::Status(WORKED)
        } else if let Some(bytes) = sends {
            Phase::Sends(bytes, WORKED)
        } else if let Some(size) = takes {
            Phase::Takes(first, size, WORKED)
        } else {
            Phase::Status(WORKED)
        };
    }

    /// Checks that a write goes only to sectors that may be written.
    fn check_write(&self, first: u64, count: u64) {
        assert!(
            self.writable.start <= first && first + count <= self.writable.end,
            "a write to {first} + {count}, outside of {:?}",
            self.writable
        );
    }

    /// Returns why the stick refuses a command.
    fn refusal(&mut self, operation: u8, sectors: Range<u64>) -> Option<(u8, u8)> {
        // These two always work (section 5.3 of SPC-4).
        if matches!(operation, 0x03 | 0x12) {
            return None;
        }
        let number = self.commands.len() - 1;
        self.form = self.forms_at.remove(&number).unwrap_or(0x70);
        if let Some(reason) = self.reasons_at.remove(&number) {
            return Some(reason);
        }
        let (wanted, key, code) = self.reasons.front().copied().unwrap_or((None, 0, 0));
        if key != 0 && wanted.is_none_or(|wanted| wanted == operation) {
            self.reasons.pop_front();
            return Some((key, code));
        }
        if self.no_card {
            return Some((2, 0x3a));
        }
        if self.not_ready > 0 {
            self.not_ready -= 1;
            return Some((2, 0x04));
        }
        match operation {
            0x1a if self.has_no_modes => Some((5, 0x20)),
            0x35 if self.cache == Cache::Unknown => Some((5, 0x20)),
            0x2a if self.is_protected => Some((7, 0x27)),
            0x28 | 0x2a if self.bad.range(sectors.clone()).next().is_some() => Some((3, 0x11)),
            _ => None,
        }
    }
}

/// An order has worked.
const fn done(bytes: usize) -> Done {
    Done {
        ending: Ending::Worked,
        bytes,
    }
}

/// Returns how an order ends with this misstep, if it does not work.
const fn ending(misstep: Misstep) -> Option<Ending> {
    match misstep {
        Misstep::Refuses => Some(Ending::Refused),
        Misstep::Line => Some(Ending::LineFailed),
        Misstep::TooLong => Some(Ending::TookTooLong),
        _ => None,
    }
}
