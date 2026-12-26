//! A stand-in for the kernel: the model, with tables and commands as `hand` writes them. The
//! tests run on it first. That shows that they, the model and the paper IOMMU agree with each
//! other, and it is what the tests of the tests damage.

use std::collections::{BTreeMap, HashMap};

use crate::hand;
use crate::machine::X86;
use crate::model::{Model, Spot};
use crate::numbers::*;
use crate::os::boot_amd;
use crate::unit::Iommu;

/// Where the tables for messages are, 4 KiB apart.
const MESSAGE_TABLES: u64 = 0x9_0000_0000;

/// Where the answer of a wait is written.
const ANSWER: u64 = 0x9_1000_0000;

/// The domain of the first set of areas. Those of connections are smaller.
const AREA_DOMAIN: u16 = 0x1000;

/// The stand-in.
pub struct Pretend {
    model: Model,
    /// The number of the connection for each device, and the address of its DeviceSpace, as the
    /// IOMMU has heard last.
    told: BTreeMap<u16, (u8, u64)>,
    told_owners: BTreeMap<u64, u16>,
    told_mappings: Vec<(u64, u64, u64)>,
    /// The devices whose areas have ended.
    told_touched: Vec<u16>,
    /// The devices with areas, and the domains of these.
    areas: Vec<(u16, u16)>,
    /// The entries that are not empty, by their addresses.
    entries: HashMap<u64, u64>,
}

impl Pretend {
    pub fn new(scene: &Scene) -> Self {
        Self {
            model: Model::new(scene),
            told: BTreeMap::new(),
            told_owners: BTreeMap::new(),
            told_mappings: Vec::new(),
            told_touched: Vec::new(),
            areas: { scene.areas.iter() }
                .map(|area| (area.0, AREA_DOMAIN + u16::from(scene.area_set(*area))))
                .collect(),
            entries: HashMap::new(),
        }
    }

    /// Writes the entries as the model wants them.
    fn write_entries(&mut self) {
        let entry = |(spot, target): (Spot, u64)| {
            let word = match spot.level {
                0 => hand::page(target, spot.can_write),
                level => hand::table(target, level),
            };
            (address_of(spot), word)
        };
        self.entries = self.model.mappings().map(entry).collect();
    }

    /// Returns all entries that are in use, as three numbers that tell them apart.
    fn mappings(&self) -> Vec<(u64, u64, u64)> {
        let entry = |(spot, at)| (address_of(spot), at, u64::from(spot.can_write));
        let mut all: Vec<_> = self.model.mappings().map(entry).collect();
        all.sort_unstable();
        all
    }
}

fn address_of(spot: Spot) -> u64 {
    spot.table + 8 * spot.index
}

impl Kernel for Pretend {
    fn call(&mut self, number: u64, arguments: &[u64], _: u32) -> Option<Answer> {
        let error = self.model.call(number, arguments).err().unwrap_or(0);
        self.write_entries();
        let message = match (number, self.model.has_iommu()) {
            (MESSAGE_OF, true) => (MESSAGE_START, arguments[1].wrapping_sub(FIRST_MESSAGE)),
            _ => {
                let number = arguments.get(1).copied().unwrap_or(0);
                (X86.message_address, vector_of(0).wrapping_add(number))
            }
        };
        Some(Answer { error, message })
    }

    fn sweep(&mut self) -> bool {
        self.model.sweep();
        self.write_entries();
        true
    }

    fn round(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        let connected = self.model.connected();
        let old = self.told.clone();
        // Who has ended, and who is new or has another DeviceSpace.
        self.told.retain(|place, _| connected.contains(place));
        let mut changed = Vec::new();
        for place in &connected {
            let top = self.model.space_of(*place).unwrap();
            let is_free = |number: &u8| self.told.values().all(|(used, _)| used != number);
            let number = match self.told.get(place) {
                Some((number, _)) => *number,
                None => (0..64).find(is_free).unwrap(),
            };
            if self.told.insert(*place, (number, top)) != Some((number, top)) {
                changed.push((*place, number, top));
            }
        }
        let mut ended: Vec<u16> = { old.keys() }
            .filter(|place| !connected.contains(place))
            .copied()
            .collect();
        let mut left = Vec::new();
        for (place, domain) in &self.areas {
            if self.model.is_touched(*place) && !self.told_touched.contains(place) {
                self.told_touched.push(*place);
                left.push(hand::forget_domain(*domain));
                if !connected.contains(place) {
                    ended.push(*place);
                }
            }
        }
        // Numbers.
        let mut heard = Vec::new();
        for number in FIRST_MESSAGE..AFTER_MESSAGES {
            let (before, after) = (
                self.told_owners.get(&number).copied(),
                self.model.owner(number),
            );
            if before == after {
                continue;
            }
            let index = u8::try_from(number - FIRST_MESSAGE).unwrap();
            if let Some(place) = before {
                let (connection, _) = old[&place];
                let value = 0;
                heard.push(place);
                steps.push(Step::Message {
                    connection,
                    index,
                    value,
                });
                self.told_owners.remove(&number);
            }
            if let Some(place) = after {
                let (connection, _) = self.told[&place];
                let value = hand::message(u32::try_from(vector_of(number)).unwrap());
                heard.push(place);
                steps.push(Step::Message {
                    connection,
                    index,
                    value,
                });
                self.told_owners.insert(number, place);
            }
        }
        // Entries of devices.
        let mut places = ended.clone();
        for place in ended {
            let [first, second, third, _] = hand::blocked();
            let words = [first, second];
            steps.push(Step::Memory { place, words });
            steps.push(Step::Interrupts { place, word: third });
        }
        for (place, number, top) in changed {
            let words = hand::memory(top, u64::from(number));
            let word = hand::interrupts(self.message_table(number));
            steps.push(Step::Memory { place, words });
            steps.push(Step::Interrupts { place, word });
            places.push(place);
        }
        // Commands.
        let mappings = self.mappings();
        let has_new_mappings = mappings != self.told_mappings;
        self.told_mappings = mappings;
        let mut commands: Vec<[u64; 2]> = Vec::new();
        commands.extend(places.iter().map(|place| hand::forget_device(*place)));
        for number in 0..64 {
            let is_mine = |(_, (own, _)): &(&u16, &(u8, u64))| *own == number;
            let users: Vec<_> = old.iter().chain(&self.told).filter(is_mine).collect();
            let has_changed = users.iter().any(|(place, _)| places.contains(place));
            if !users.is_empty() && (has_new_mappings || has_changed) {
                commands.push(hand::forget_domain(u16::from(number)));
            }
        }
        commands.extend(left);
        heard.extend(places);
        heard.sort_unstable();
        heard.dedup();
        commands.extend(heard.iter().map(|place| hand::forget_messages(*place)));
        if !commands.is_empty() {
            commands.push(hand::wait(ANSWER));
        }
        steps.extend(commands.into_iter().map(Step::Command));
        steps
    }

    fn word(&self, at: u64) -> Option<u64> {
        if !(POOL_START..POOL_START + (1 << POOL_BITS)).contains(&at) {
            return None;
        }
        Some(self.entries.get(&at).copied().unwrap_or(0))
    }

    fn iommu(&self, scene: &Scene) -> Box<dyn Iommu> {
        boot_amd(self, scene)
    }
}

impl Tables for Pretend {
    fn blocked_entry(&self) -> [u64; 4] {
        hand::blocked()
    }

    fn message_table(&self, connection: u8) -> u64 {
        MESSAGE_TABLES + 4096 * u64::from(connection)
    }

    fn area_device(&self, top: u64, set: u8) -> [u64; 4] {
        let domain = u64::from(AREA_DOMAIN) + u64::from(set);
        let [first, second] = hand::memory(top, domain);
        [first, second, hand::blocked()[2], 0]
    }

    fn area_page(&self, at: u64) -> u64 {
        hand::page(at, true)
    }

    fn area_table(&self, at: u64, level: u64) -> u64 {
        hand::table(at, level)
    }
}
