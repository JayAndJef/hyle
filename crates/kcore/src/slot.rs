//! Slots: the 64-byte places that hold capabilities.
//!
//! | Bytes | Hold |
//! |---|---|
//! | 0 to 7 | Small [`Fields`] of the capability, one byte each. Byte 7 is not used |
//! | 8, 16, 24, 32 | The links `prev`, `next`, `first_child` and `last_child` |
//! | 40, 48, 56 | The three words of [`Fields`], whose meaning depends on the kind |
//!
//! An empty slot is all zero (rule 15 of the invariants).

use crate::addr::{PhysAddr, SizeBits};
use crate::cap::{Cap, Fields, Mapping, Reader};
use crate::mem::Window;

/// The address of a slot.
///
/// It says where a slot is, not what it holds. It goes stale when the container
/// around the slot is finished, so look slots up again after every call that
/// takes a [`Budget`](crate::ops::Budget).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SlotAddr(PhysAddr);

impl SlotAddr {
    /// The size of a slot in bytes.
    pub const SIZE: u64 = 64;

    /// Wraps the address of a slot.
    pub(crate) const fn new(address: PhysAddr) -> Self {
        Self(address)
    }

    /// Returns slot `index` of the container at `container`. Index 0 is its
    /// header. The caller checks that the container has such a slot.
    pub(crate) const fn in_container(container: PhysAddr, index: u64) -> Self {
        // A slot that exists has an address that fits. Any other address ends up
        // at the limit, which is outside every window.
        let offset = index.saturating_mul(Self::SIZE);
        Self(PhysAddr::new(container.raw().saturating_add(offset)))
    }

    /// Returns the address of the slot's first byte.
    #[must_use]
    pub const fn address(self) -> PhysAddr {
        self.0
    }

    /// Returns the address of the byte `offset` bytes into the slot.
    const fn byte(self, offset: u64) -> PhysAddr {
        self.0.plus(offset)
    }
}

/// Where a slot is in the derivation tree. All are `None` in an empty slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Links {
    /// The previous sibling, or the parent of a first child.
    pub prev: Option<SlotAddr>,
    /// The next sibling, or the parent of a last child.
    pub next: Option<SlotAddr>,
    /// The first child.
    pub first_child: Option<SlotAddr>,
    /// The last child.
    pub last_child: Option<SlotAddr>,
}

/// Names one link of a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    /// The previous sibling, or the parent of a first child.
    Prev,
    /// The next sibling, or the parent of a last child.
    Next,
    /// The first child.
    FirstChild,
    /// The last child.
    LastChild,
    /// In the header of a dying object: the one before it in the list.
    Older,
    /// In the header of a dying object: the one after it in the list.
    Newer,
}

impl Link {
    /// Returns where in a slot the link is stored.
    const fn offset(self) -> u64 {
        match self {
            Self::Prev => 8,
            Self::Next => 16,
            Self::FirstChild => 24,
            Self::LastChild => 32,
            // The first and the third word of `Fields`.
            Self::Older => 40,
            Self::Newer => THIRD,
        }
    }
}

/// Where the second word of [`Fields`] is: `used` of an Untyped, `position` of a
/// dying object, or a badge.
const SECOND: u64 = 48;

/// Where the third word of [`Fields`] is: where a Page or PageTable is mapped, or
/// the link `newer` of a dying object.
const THIRD: u64 = 56;

/// Turns the address of something that may not exist into the number that is
/// stored for it: 0 for none, otherwise the address plus 1. Adding 1 allows
/// something at address 0, such as the header of a container.
pub(crate) const fn encode_address(address: Option<PhysAddr>) -> u64 {
    match address {
        // The address is a multiple of 8 or more, so this never saturates.
        Some(address) => address.raw().saturating_add(1),
        None => 0,
    }
}

/// Undoes [`encode_address`] for something that starts at a multiple of `size`.
/// Stops the kernel if it does not.
pub(crate) fn decode_address(stored: u64, size: SizeBits) -> Option<PhysAddr> {
    let address = PhysAddr::new(stored.checked_sub(1)?);
    assert!(
        address.is_aligned(size),
        "a link points to {address:?}, where nothing can start"
    );
    Some(address)
}

/// Turns the place where something is mapped into the number that is stored for it. 0 stands
/// for none. Otherwise it is the address of the entry plus 1 if the processor reads it, or
/// plus 2 if the IOMMUs do. An entry starts at a multiple of 8, so there is room for that.
pub(crate) const fn encode_mapping(mapping: Option<Mapping>) -> u64 {
    match mapping {
        Some(Mapping { entry, reader }) => {
            let reader = match reader {
                Reader::Processor => 1,
                Reader::Iommu => 2,
            };
            entry.raw().saturating_add(reader)
        }
        None => 0,
    }
}

/// Undoes [`encode_mapping`]. Stops the kernel if no entry can be there.
pub(crate) fn decode_mapping(stored: u64) -> Option<Mapping> {
    let (reader, stored) = if stored & 0b11 == 2 {
        (Reader::Iommu, stored.saturating_sub(1))
    } else {
        (Reader::Processor, stored)
    };
    let entry = decode_address(stored, SizeBits::ENTRY)?;
    Some(Mapping { entry, reader })
}

/// Turns a link into the number that is stored for it.
pub(crate) const fn encode_link(link: Option<SlotAddr>) -> u64 {
    match link {
        Some(slot) => encode_address(Some(slot.address())),
        None => 0,
    }
}

/// Undoes [`encode_link`]. Stops the kernel if the number cannot be a link.
pub(crate) fn decode_link(stored: u64) -> Option<SlotAddr> {
    let address = decode_address(stored, SizeBits::SMALL_OBJECT)?;
    Some(SlotAddr::new(address))
}

/// Reads one link of a slot.
pub(crate) fn load_link(mem: &Window, slot: SlotAddr, link: Link) -> Option<SlotAddr> {
    decode_link(mem.read_word(slot.byte(link.offset())))
}

/// Changes one link of a slot and nothing else.
pub(crate) fn store_link(mem: &mut Window, slot: SlotAddr, link: Link, to: Option<SlotAddr>) {
    mem.write_word(slot.byte(link.offset()), encode_link(to));
}

/// Reads the four links that place a slot in the derivation tree.
pub(crate) fn load_links(mem: &Window, slot: SlotAddr) -> Links {
    Links {
        prev: load_link(mem, slot, Link::Prev),
        next: load_link(mem, slot, Link::Next),
        first_child: load_link(mem, slot, Link::FirstChild),
        last_child: load_link(mem, slot, Link::LastChild),
    }
}

/// Reads what a slot holds. Stops the kernel if the bytes are not valid.
pub(crate) fn load_cap(mem: &Window, slot: SlotAddr) -> Cap {
    Cap::decode(Fields {
        kind: mem.read_byte(slot.byte(0)),
        size: mem.read_byte(slot.byte(1)),
        read: mem.read_byte(slot.byte(2)),
        write: mem.read_byte(slot.byte(3)),
        extra: mem.read_byte(slot.byte(4)),
        device: mem.read_byte(slot.byte(5)),
        container: mem.read_byte(slot.byte(6)),
        first: mem.read_word(slot.byte(40)),
        second: mem.read_word(slot.byte(SECOND)),
        third: mem.read_word(slot.byte(THIRD)),
    })
}

/// Writes what a slot holds and leaves its links alone.
pub(crate) fn store_cap(mem: &mut Window, slot: SlotAddr, cap: Cap) {
    let fields = cap.encode();
    mem.write_byte(slot.byte(0), fields.kind);
    mem.write_byte(slot.byte(1), fields.size);
    mem.write_byte(slot.byte(2), fields.read);
    mem.write_byte(slot.byte(3), fields.write);
    mem.write_byte(slot.byte(4), fields.extra);
    mem.write_byte(slot.byte(5), fields.device);
    mem.write_byte(slot.byte(6), fields.container);
    mem.write_word(slot.byte(40), fields.first);
    mem.write_word(slot.byte(SECOND), fields.second);
    mem.write_word(slot.byte(THIRD), fields.third);
}

/// Changes how much of the Untyped in `slot` is not free, and nothing else.
pub(crate) fn store_used(mem: &mut Window, slot: SlotAddr, used: u64) {
    mem.write_word(slot.byte(SECOND), used);
}

/// Changes where the Page or PageTable in `slot` is mapped, and nothing else.
pub(crate) fn store_mapped(mem: &mut Window, slot: SlotAddr, mapping: Option<Mapping>) {
    mem.write_word(slot.byte(THIRD), encode_mapping(mapping));
}

/// Reads where the Page or PageTable in `slot` is mapped, and nothing else.
pub(crate) fn load_mapped(mem: &Window, slot: SlotAddr) -> Option<Mapping> {
    decode_mapping(mem.read_word(slot.byte(THIRD)))
}

/// Changes which slot of a dying container is next, and nothing else in its
/// header.
pub(crate) fn store_position(mem: &mut Window, header: SlotAddr, position: u64) {
    mem.write_word(header.byte(SECOND), position);
}

/// Makes a slot empty. The caller has already taken it out of the tree.
pub(crate) fn clear_slot(mem: &mut Window, slot: SlotAddr) {
    mem.clear(slot.address(), SlotAddr::SIZE);
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::mem::testing::with_window;

    #[test]
    fn a_link_to_address_0_differs_from_no_link() {
        let slot = Some(SlotAddr::new(PhysAddr::new(0)));
        assert_ne!(encode_link(slot), encode_link(None));
        assert_eq!(decode_link(encode_link(slot)), slot);
        assert_eq!(decode_link(0), None);
    }

    #[test]
    fn a_mapping_differs_from_none_and_names_its_reader() {
        for address in [0, 8, 0x8a018] {
            let entry = PhysAddr::new(address);
            let [processor, iommu] = [Reader::Processor, Reader::Iommu].map(|reader| {
                let mapping = Some(Mapping { entry, reader });
                assert_eq!(decode_mapping(encode_mapping(mapping)), mapping);
                encode_mapping(mapping)
            });
            assert!(processor != iommu && processor != 0 && iommu != 0);
        }
        assert_eq!(decode_mapping(encode_mapping(None)), None);
    }

    #[test]
    fn no_other_number_is_a_mapping() {
        for stored in [3, 4, 5, 6, 7, 8] {
            let result = std::panic::catch_unwind(|| decode_mapping(stored));
            assert!(result.is_err(), "{stored}");
        }
    }

    #[test]
    fn links_and_capability_do_not_overlap() {
        with_window(0, 1, |mut mem| {
            let place = |index| SlotAddr::in_container(PhysAddr::new(0), index);
            let slot = place(1);
            clear_slot(&mut mem, slot);
            let cap = Cap::Dying {
                container: crate::cap::Container::Thread(crate::cap::ThreadSize::Large),
                position: 3,
                older: Some(place(2)),
                newer: Some(place(3)),
            };
            store_cap(&mut mem, slot, cap);
            store_link(&mut mem, slot, Link::Prev, Some(place(4)));
            store_link(&mut mem, slot, Link::Next, Some(place(5)));
            store_link(&mut mem, slot, Link::FirstChild, Some(place(6)));
            store_link(&mut mem, slot, Link::LastChild, Some(place(7)));
            assert_eq!(load_cap(&mem, slot), cap);
            let links = Links {
                prev: Some(place(4)),
                next: Some(place(5)),
                first_child: Some(place(6)),
                last_child: Some(place(7)),
            };
            assert_eq!(load_links(&mem, slot), links);
            assert_eq!(load_link(&mem, slot, Link::Older), Some(place(2)));
            assert_eq!(load_link(&mem, slot, Link::Newer), Some(place(3)));
        });
    }

    #[test]
    #[should_panic(expected = "not a valid capability")]
    fn dead_ram_is_not_a_slot() {
        with_window(0, 1, |mut mem| {
            let slot = SlotAddr::new(PhysAddr::new(64));
            // What `retire` writes in a debug build. Under Miri it would leave
            // the bytes uninitialised, and reading them would end the test run.
            mem.write_bytes(slot.address(), &[0xa5; 64]);
            load_cap(&mem, slot);
        });
    }
}
