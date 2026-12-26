//! A stick on paper, as "Universal Serial Bus Mass Storage Class, Bulk-Only Transport", revision
//! 1.0, and "Universal Serial Bus 2.0" describe it. Only what a driver for USB can notice: its two
//! endpoints, how they count packets, and what it does with the bytes.

use std::collections::VecDeque;

/// In which direction an endpoint moves bytes, as the computer sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Send,
    Receive,
}

/// Something that goes wrong at one packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Upset {
    /// The endpoint refuses, and stands still until somebody clears it.
    Stall,
    /// No answer comes, at no attempt.
    Silent,
    /// The packet has arrived, but no answer comes back.
    Lost,
    /// The stick is not ready for so many microseconds.
    Rest(u64),
    /// It is never ready, until somebody clears the endpoint.
    Hang,
}

/// One endpoint.
#[derive(Debug)]
pub struct Side {
    pub address: u8,
    /// How many bytes a packet can have.
    pub packet: usize,
    pub is_halted: bool,
    /// The number of the next packet. It counts from 0 to this number, and begins again.
    count: u8,
    last: u8,
    /// What goes wrong, each after so many packets from the one before.
    upsets: VecDeque<(usize, Upset)>,
    is_hanging: bool,
    ready_at: u64,
}

impl Side {
    fn new(address: u8, packet: usize) -> Self {
        Self {
            address,
            packet,
            is_halted: false,
            count: 0,
            // USB 2 counts with one bit, and USB 3 with five.
            last: if packet == 1_024 { 31 } else { 1 },
            upsets: VecDeque::new(),
            is_hanging: false,
            ready_at: 0,
        }
    }

    pub fn clear(&mut self) {
        self.is_halted = false;
        self.is_hanging = false;
        self.count = 0;
    }

    fn step(&mut self) {
        self.count = if self.count == self.last {
            0
        } else {
            self.count + 1
        };
        if let Some((after, _)) = self.upsets.front_mut() {
            *after = after.saturating_sub(1);
        }
    }

    /// Takes what goes wrong now, if anything does.
    fn upset(&mut self) -> Option<Upset> {
        if self.upsets.front()?.0 > 0 {
            return None;
        }
        self.upsets.pop_front().map(|(_, upset)| upset)
    }

    fn is_upset(&self) -> bool {
        self.upsets.front().is_some_and(|(after, _)| *after == 0)
    }
}

/// What the controller gets when it moves a packet.
#[derive(Debug, PartialEq, Eq)]
pub enum Moved {
    /// The packet has arrived. When receiving, these are its bytes.
    Packet(Vec<u8>),
    /// The stick has sent a packet with another number, so it has come already.
    Repeated,
    Stall,
    Silent,
    /// Nothing yet.
    NotReady,
}

/// The part of a stick that carries out commands. It believes everything, like a cheap one.
#[derive(Debug, Default)]
pub struct Store {
    pub blocks: Vec<u8>,
    /// Where the data goes for which it waits, and how many bytes of it are missing.
    place: usize,
    missing: usize,
    tag: [u8; 4],
    /// The commands so far.
    pub commands: Vec<u8>,
}

impl Store {
    /// An empty store with so many blocks.
    pub fn new(count: usize) -> Self {
        Self {
            blocks: vec![0; count * 512],
            ..Self::default()
        }
    }
}

#[derive(Debug)]
pub struct Stick {
    pub interface: u8,
    pub sending: Side,
    pub receiving: Side,
    /// Everything that has arrived, and the lengths of the packets.
    pub taken: Vec<u8>,
    pub packets: Vec<usize>,
    /// The packets that it gives next.
    pub gives: VecDeque<Vec<u8>>,
    /// How many packets it has dropped, because they had the number of the one before.
    pub dropped: usize,
    /// How long it needs for each packet.
    pub pause: u64,
    pub store: Option<Store>,
}

/// The bytes that a test sends or expects. They differ everywhere, so that no piece can be taken
/// for another one.
pub fn pattern(seed: usize, length: usize) -> Vec<u8> {
    let bytes = (0..length).map(|place| {
        let mixed = (place + 7 * seed + 1).wrapping_mul(0x9e37_79b1);
        (mixed >> 13).to_le_bytes()[0]
    });
    bytes.collect()
}

impl Stick {
    pub fn new(interface: u8, sending: u8, receiving: u8, packet: usize) -> Self {
        Self {
            interface,
            sending: Side::new(sending, packet),
            receiving: Side::new(receiving, packet),
            taken: Vec::new(),
            packets: Vec::new(),
            gives: VecDeque::new(),
            dropped: 0,
            pause: 0,
            store: None,
        }
    }

    fn side(&mut self, way: Way) -> &mut Side {
        match way {
            Way::Send => &mut self.sending,
            Way::Receive => &mut self.receiving,
        }
    }

    /// Lets something go wrong after so many packets in this direction.
    pub fn upset(&mut self, way: Way, after: usize, upset: Upset) {
        self.side(way).upsets.push_back((after, upset));
    }

    /// Forgets what was still to go wrong, and what it would give.
    pub fn calm(&mut self) {
        self.sending.upsets.clear();
        self.receiving.upsets.clear();
        self.gives.clear();
    }

    /// Gives these bytes, in packets of the usual length. The last one is shorter, or even empty
    /// if `is_ended` says so and there is no other way to show the end.
    pub fn give(&mut self, bytes: &[u8], is_ended: bool) {
        let packet = self.receiving.packet;
        for part in bytes.chunks(packet) {
            self.gives.push_back(part.to_vec());
        }
        if is_ended && bytes.len().is_multiple_of(packet) {
            self.gives.push_back(Vec::new());
        }
    }

    /// Takes everything that has arrived so far.
    pub fn take(&mut self) -> Vec<u8> {
        self.packets.clear();
        std::mem::take(&mut self.taken)
    }

    /// Whether it takes whatever comes next for the data of a command.
    pub fn is_waiting(&self) -> bool {
        self.store.as_ref().is_some_and(|store| store.missing > 0)
    }

    /// Somebody resets the whole device.
    pub fn reset(&mut self) {
        self.sending.clear();
        self.receiving.clear();
        self.gives.clear();
        self.reset_store();
    }

    /// "Bulk-Only Mass Storage Reset" (3.1). The endpoints stay as they are.
    pub fn reset_store(&mut self) {
        if let Some(store) = &mut self.store {
            store.missing = 0;
            self.gives.clear();
        }
    }

    pub fn clear(&mut self, address: u8) -> bool {
        for side in [&mut self.sending, &mut self.receiving] {
            if side.address == address {
                side.clear();
                return true;
            }
        }
        false
    }

    /// Since when it can move a packet, unless something changes before.
    pub fn ready_at(&self, way: Way) -> Option<u64> {
        let side = match way {
            Way::Send => &self.sending,
            Way::Receive => &self.receiving,
        };
        if side.is_hanging {
            return None;
        }
        let has_something = way == Way::Send || !self.gives.is_empty();
        (side.is_halted || side.is_upset() || has_something).then_some(side.ready_at)
    }

    /// Moves one packet. `count` is the number that the controller gives it or expects.
    pub fn work(&mut self, way: Way, count: u8, bytes: &[u8], now: u64) -> Moved {
        let pause = self.pause;
        let side = self.side(way);
        if side.is_halted {
            return Moved::Stall;
        }
        if side.is_hanging || now < side.ready_at {
            return Moved::NotReady;
        }
        let upset = side.upset();
        match upset {
            Some(Upset::Stall) => {
                side.is_halted = true;
                return Moved::Stall;
            }
            Some(Upset::Silent) => return Moved::Silent,
            Some(Upset::Hang) => {
                side.is_hanging = true;
                return Moved::NotReady;
            }
            Some(Upset::Rest(time)) => {
                side.ready_at = now + time;
                return Moved::NotReady;
            }
            Some(Upset::Lost) | None => {}
        }
        side.ready_at = now + pause;
        let is_expected = side.count == count;
        let moved = match way {
            Way::Send if !is_expected => {
                // It answers as if the packet were new (USB 2.0, 8.6.4).
                self.dropped += 1;
                Moved::Packet(Vec::new())
            }
            Way::Send => {
                side.step();
                self.arrive(bytes);
                Moved::Packet(Vec::new())
            }
            Way::Receive => {
                let Some(packet) = self.gives.pop_front() else {
                    return Moved::NotReady;
                };
                self.receiving.step();
                if is_expected {
                    Moved::Packet(packet)
                } else {
                    self.dropped += 1;
                    Moved::Repeated
                }
            }
        };
        if upset.is_some() {
            Moved::Silent
        } else {
            moved
        }
    }

    fn arrive(&mut self, bytes: &[u8]) {
        self.taken.extend(bytes);
        self.packets.push(bytes.len());
        let Some(store) = &mut self.store else {
            return;
        };
        if store.missing > 0 {
            // Whatever comes now is the data, also if it is a command in truth.
            let length = bytes.len().min(store.missing);
            store.blocks[store.place..store.place + length].copy_from_slice(&bytes[..length]);
            store.place += length;
            store.missing -= length;
        } else if bytes.len() == 31 && bytes.starts_with(b"USBC") {
            store.tag.copy_from_slice(&bytes[4..8]);
            store.commands.push(bytes[15]);
            let first = usize::from(u16::from_be_bytes([bytes[19], bytes[20]]));
            let count = usize::from(u16::from_be_bytes([bytes[22], bytes[23]]));
            match bytes[15] {
                0x2a => {
                    store.place = 512 * first;
                    store.missing = 512 * count;
                    return;
                }
                0x28 => {
                    let part = store.blocks[512 * first..512 * (first + count)].to_vec();
                    self.give(&part, false);
                }
                _ => {}
            }
        } else {
            // Neither a command nor data (6.6.1).
            self.sending.is_halted = true;
            self.receiving.is_halted = true;
            return;
        }
        self.finish_command();
    }

    /// Says that the command is over, if no data is missing (5.2).
    fn finish_command(&mut self) {
        if let Some(store) = &self.store
            && store.missing == 0
        {
            let status = [b"USBS".as_slice(), &store.tag, &[0; 5]].concat();
            self.gives.push_back(status);
        }
    }
}

/// Returns the command that writes or reads so many blocks from this one on (5.1).
pub fn command(code: u8, first: u16, count: u16) -> Vec<u8> {
    let length = 512 * u32::from(count);
    let mut bytes = b"USBC\x01\x02\x03\x04".to_vec();
    bytes.extend(length.to_le_bytes());
    bytes.extend([if code == 0x28 { 0x80 } else { 0 }, 0, 10, code, 0, 0, 0]);
    bytes.extend(first.to_be_bytes());
    bytes.push(0);
    bytes.extend(count.to_be_bytes());
    bytes.resize(31, 0);
    bytes
}
