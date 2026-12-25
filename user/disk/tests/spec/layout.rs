//! The settings of a virtio disk on paper: where its registers are, and the list that says so.

/// A structure of registers: the number of its area, where it begins there, and its length.
pub type Part = (u8, u32, u32);

/// Common registers.
pub const COMMON: u8 = 1;
/// Where the driver tells the device to look at a queue.
pub const NOTIFY: u8 = 2;
/// The reason of an interrupt on the old line.
pub const REASON: u8 = 3;
/// The registers that only a disk has.
pub const OWN: u8 = 4;
/// Another way to all registers, through the settings.
pub const WINDOW: u8 = 5;

/// An area with registers.
#[derive(Clone, Copy, Debug)]
pub enum Bar {
    /// There is none, or it is the second half of the one before.
    None,
    /// Ports.
    Ports(u32),
    /// Memory at an address with 32 bits, and its size.
    Short(u32, u32),
    /// Memory at an address with 64 bits, and its size.
    Long(u64, u32),
}

/// Where everything is.
#[derive(Clone, Debug)]
pub struct Layout {
    /// The model: `0x1042`, or `0x1001` for a disk that also knows the time before version 1.
    pub model: u16,
    /// The areas.
    pub bars: [Bar; 6],
    /// Entries of the list that come before the right ones: the kind and the structure.
    pub before: Vec<(u8, Part)>,
    /// Those that come after them.
    pub after: Vec<(u8, Part)>,
    /// The common registers.
    pub common: Part,
    /// Where the driver tells the device to look at a queue.
    pub notify: Part,
    /// By how much the places for two queues differ.
    pub multiplier: u32,
    /// The number of the first queue there.
    pub notify_off: u16,
    /// The reason of an interrupt.
    pub reason: Part,
    /// The registers of the disk.
    pub own: Part,
    /// The table with the messages: its area, and its place there.
    pub table: (u8, u32),
    /// How many messages it has room for.
    pub messages: u16,
    /// By how many bytes each entry of the list is longer than needed.
    pub padding: u8,
    /// Bytes that are different in the end: where, and which.
    pub patches: Vec<(usize, Vec<u8>)>,
}

impl Default for Layout {
    /// As in QEMU.
    fn default() -> Self {
        Self {
            model: 0x1042,
            bars: [
                Bar::None,
                Bar::Short(0xfebd_1000, 0x1000),
                Bar::None,
                Bar::None,
                Bar::Long(0xc000_0000, 0x4000),
                Bar::None,
            ],
            before: vec![(WINDOW, (0, 0, 0))],
            after: vec![],
            common: (4, 0, 0x1000),
            notify: (4, 0x3000, 0x1000),
            multiplier: 4,
            notify_off: 0,
            reason: (4, 0x1000, 0x1000),
            own: (4, 0x2000, 0x1000),
            table: (1, 0),
            messages: 2,
            padding: 0,
            patches: vec![],
        }
    }
}

impl Layout {
    /// Returns the physical address of a place in an area with memory.
    pub fn address(&self, bar: u8, place: u32) -> Option<u64> {
        let start = match self.bars.get(usize::from(bar))? {
            Bar::None | Bar::Ports(_) => return None,
            Bar::Short(start, _) => u64::from(*start),
            Bar::Long(start, _) => *start,
        };
        Some(start + u64::from(place))
    }

    /// Returns whether registers can be at this address.
    pub fn has(&self, address: u64) -> bool {
        self.bars.iter().any(|bar| {
            let (start, size) = match bar {
                Bar::None | Bar::Ports(_) => return false,
                Bar::Short(start, size) => (u64::from(*start), *size),
                Bar::Long(start, size) => (*start, *size),
            };
            (start..start + u64::from(size)).contains(&address)
        })
    }

    /// Returns the bytes of the settings.
    pub fn settings(&self) -> Vec<u8> {
        let mut bytes = vec![0; 4_096];
        let mut set = |place: usize, new: &[u8]| {
            bytes[place..place + new.len()].copy_from_slice(new);
        };
        set(0, &0x1af4_u16.to_le_bytes());
        set(2, &self.model.to_le_bytes());
        // Registers answer, and there is a list.
        set(4, &[2, 0, 0x10, 0]);
        set(8, &[1, 0, 0, 1]);
        for (number, bar) in self.bars.iter().enumerate() {
            let place = 0x10 + 4 * number;
            match bar {
                Bar::None => {}
                Bar::Ports(start) => set(place, &(start | 1).to_le_bytes()),
                Bar::Short(start, _) => set(place, &start.to_le_bytes()),
                Bar::Long(start, _) => set(place, &(start | 0xc).to_le_bytes()),
            }
        }
        let mut place = 0x40;
        set(0x34, &[0x40]);
        // The table with the messages comes first. Nothing says that it is last.
        let [low, high] = (self.messages - 1).to_le_bytes();
        let table = self.table.1 | u32::from(self.table.0);
        set(place, &[0x11, 0x4c, low, high]);
        set(place + 4, &table.to_le_bytes());
        set(place + 8, &(table + 0x800).to_le_bytes());
        place += 0x0c;
        let own = [
            (COMMON, self.common),
            (NOTIFY, self.notify),
            (REASON, self.reason),
            (OWN, self.own),
        ];
        let entries: Vec<_> = self.before.iter().chain(&own).chain(&self.after).collect();
        for (index, (kind, (bar, start, length))) in entries.iter().enumerate() {
            let size = 20 + self.padding;
            let next = place + usize::from(size);
            let is_last = index + 1 == entries.len();
            let link = if is_last {
                0
            } else {
                u8::try_from(next).unwrap()
            };
            set(place, &[0x09, link, size, *kind, *bar, 0, 0, 0]);
            set(place + 8, &start.to_le_bytes());
            set(place + 12, &length.to_le_bytes());
            set(place + 16, &self.multiplier.to_le_bytes());
            place = next;
        }
        for (place, new) in &self.patches {
            set(*place, new);
        }
        bytes
    }
}
