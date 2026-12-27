//! Carries out what the library decides, with system calls.
//!
//! The library has checked everything before. So if the kernel refuses one of these calls,
//! that is a mistake in the root program, and it stops.

use abi::{BootInfo, COMBINE, SlotName, object, rights};
use protocol::memory::{Access, DeviceAccess};
use protocol::programs::{
    Amount, INTERRUPT_SLOTS, Interrupt, MORE_PORTS_SLOTS, MessageInterrupt, ObjectKind, PORTS_SLOT,
    PortRange, Priority, ROOT_SLOT, ROOT_TIME, StartAddress,
};
use protocol::{Badge, ProgramNumber, ThreadNumber, pci};
use root::frames::{Run, address_of};
use root::machine::{
    Borrowed, Chunk, Contents, DeviceCopy, DeviceNode, DevicePage, Frame, Machine, Parts, Place,
};
use root::program_machine::{
    CannotSignal, Capability, Connection, NewThread, ProgramMachine, ShareNumber,
};
use runtime::kernel;

use crate::window;
use root::slots::{self, ARRIVED, ENDPOINT, Part, Rooms, TEMPORARY};

/// All rights. For kinds without rights, the kernel ignores them.
const ALL: u64 = rights::READ | rights::WRITE | rights::EXTRA;
/// What a client needs: to send, also with a capability.
const SEND: u64 = rights::WRITE | rights::EXTRA;
/// The size of a Page.
const PAGE: usize = 4096;

/// The capability for all shares of the processor's time.
const SHARES: SlotName = SlotName::own(BootInfo::SHARES);

/// The capability for the places of all devices.
const DEVICES: SlotName = SlotName::own(BootInfo::DEVICES);

/// The kernel.
pub struct Real {
    /// The archive.
    archive: &'static [u8],
    /// Whether the processor has AVX-512.
    has_avx512: bool,
    /// Where the rooms for borrowed Pages are.
    rooms: Rooms,
    /// How many Untypeds of RAM the kernel has given. Those of device memory are behind them.
    untypeds: u32,
    /// Where the chunks lie.
    runs: &'static [Run],
    /// Whether the kernel uses an IOMMU.
    has_iommu: bool,
    /// Whether the kernel can protect others from untrusted programs.
    can_protect: bool,
}

/// Stops the root program if the kernel has refused a call.
#[track_caller]
fn must(result: Result<(), abi::Error>) {
    assert_eq!(result, Ok(()), "the kernel has refused a call");
}

/// Makes one object from a block.
#[track_caller]
fn make(block: Frame, kind: u64, size: u64, target: SlotName) {
    must(kernel::retype(slots::block(block), kind, size, 1, target));
}

/// Returns the slot with a capability that a program gets a copy of.
pub fn slot_of(capability: Capability) -> SlotName {
    match capability {
        Capability::Endpoint(place) => slots::part(place, Part::Receive),
        Capability::Object { place, index } => slots::object(place, index),
        Capability::Connection(connection) => slots::connection(connection),
    }
}

impl Real {
    /// Finds out what the processor can do.
    pub fn new(
        archive: &'static [u8],
        rooms: Rooms,
        untypeds: u32,
        runs: &'static [Run],
        has_iommu: bool,
        can_protect: bool,
    ) -> Self {
        // The kernel looks at the size before it looks at the slots. This one is empty, so
        // the call never makes anything.
        let result = kernel::retype(TEMPORARY, object::THREAD, 12, 1, ARRIVED);
        Self {
            archive,
            has_avx512: result == Err(abi::Error::EmptySlot),
            rooms,
            untypeds,
            runs,
            has_iommu,
            can_protect,
        }
    }

    /// Returns the slot with an Untyped of device memory.
    fn device(&self, node: DeviceNode) -> SlotName {
        slots::device_node(node, self.untypeds)
    }
}

/// Gives the root program its own share of the processor's time. All Threads that it starts
/// use it too, unless it says something else before.
pub fn take_own_share() {
    let thread = SlotName::own(BootInfo::THREAD);
    let share = ShareNumber::ROOT.get();
    must(kernel::set_share(SHARES, share, ROOT_TIME.get()));
    must(kernel::use_share(thread, SHARES, share));
}

/// Returns one of the slots that a new program has for this. The library never gives more than
/// there are. The kernel would refuse the slot that this returns then.
fn slot_at(slots: &[SlotName], index: usize) -> SlotName {
    let nowhere = SlotName::own(u32::MAX);
    slots.get(index).copied().unwrap_or(nowhere)
}

/// Puts a copy of a kept capability into the CapTable of a new program, into the slot that
/// the program calls `slot`.
fn give(kept: SlotName, place: Place, slot: SlotName) {
    // The kernel finds slots only in tables whose capability is in the own CapTable, and not
    // in one that is in the kept table.
    must(kernel::copy(
        slots::part(place, Part::Table),
        TEMPORARY,
        ALL,
        0,
    ));
    let table = u32::try_from(TEMPORARY.index()).unwrap_or(u32::MAX);
    let slot = u32::try_from(slot.index()).unwrap_or(u32::MAX);
    must(kernel::copy(kept, SlotName::new(table, slot), ALL, 0));
    must(kernel::delete(TEMPORARY));
}

/// Deletes a kept capability with every copy that has been made from it.
fn take_back(kept: SlotName) {
    must(kernel::revoke(kept));
    must(kernel::delete(kept));
}

impl Machine for Real {
    fn split(&mut self, chunk: Chunk, parts: Parts) {
        let source = slots::chunk(chunk);
        let first = chunk.0.saturating_mul(4);
        let make = |offset, size, count| {
            let target = slots::block(Frame(first.saturating_add(offset)));
            must(kernel::retype(source, object::UNTYPED, size, count, target));
        };
        match parts {
            Parts::Halves => {
                make(0, 13, 1);
                make(2, 13, 1);
            }
            Parts::Quarters => make(0, 12, 4),
        }
    }

    fn join(&mut self, chunk: Chunk) {
        must(kernel::revoke(slots::chunk(chunk)));
    }

    fn clear(&mut self, block: Frame) {
        must(kernel::revoke(slots::block(block)));
    }

    fn device_address(&self, frame: Frame) -> u64 {
        let address = address_of(self.runs, frame);
        assert!(address.is_some(), "{frame:?} lies nowhere");
        address.unwrap_or(0)
    }

    fn make_page(&mut self, frame: Frame, contents: Contents) {
        let page = slots::made(frame);
        make(frame, object::PAGE, 0, page);
        match contents {
            // The kernel has cleared it.
            Contents::Empty => {}
            Contents::Archive(number) => {
                let number = usize::try_from(number).unwrap_or(usize::MAX);
                let rest = self.archive.get(number.saturating_mul(PAGE)..);
                window::write(page, rest.unwrap_or(&[]));
            }
            Contents::CopyOf(source) => window::copy(page, slots::made(source)),
        }
    }

    fn make_kept_table(&mut self, block: Frame, place: Place) {
        make(block, object::CAP_TABLE, 13, slots::kept_table(place));
    }

    fn move_kept_table(&mut self, from: Place, to: Place) {
        // Everything that the root program keeps for a program lies in this table.
        must(kernel::move_cap(
            slots::kept_table(from),
            slots::kept_table(to),
        ));
    }

    fn make_cap_table(&mut self, chunk: Chunk, place: Place) {
        let target = slots::part(place, Part::Table);
        must(kernel::retype(
            slots::chunk(chunk),
            object::CAP_TABLE,
            14,
            1,
            target,
        ));
    }

    fn make_address_space(&mut self, block: Frame, place: Place) {
        make(
            block,
            object::ADDRESS_SPACE,
            0,
            slots::part(place, Part::Space),
        );
    }

    fn map_table(&mut self, block: Frame, place: Place, address: u64) {
        let table = slots::made(block);
        make(block, object::PAGE_TABLE, 0, table);
        must(kernel::map_table(
            table,
            slots::part(place, Part::Space),
            address,
        ));
    }

    fn map_page(&mut self, page: Frame, place: Place, address: u64, access: Access) {
        let space = slots::part(place, Part::Space);
        must(kernel::map_page(
            slots::made(page),
            space,
            address,
            access.bits(),
        ));
    }

    /// The slot follows from the block, and `map_borrowed` names the block too.
    fn make_borrowed(&mut self, block: Frame, _: Place, _: u8, _: u8) {
        make(block, object::CAP_TABLE, 13, self.rooms.slot(block));
    }

    fn map_borrowed(&mut self, page: Frame, to: Borrowed, address: u64, access: Access) {
        let copy = self.rooms.borrowed(to);
        must(kernel::copy(slots::made(page), copy, access.bits(), 0));
        let space = slots::part(to.place, Part::Space);
        must(kernel::map_page(copy, space, address, access.bits()));
    }

    fn split_device(&mut self, node: DeviceNode, size: u32, lower: u8) {
        // The kernel places the lower half first.
        let target = self.device(DeviceNode::Half(lower));
        let source = self.device(node);
        must(kernel::retype(
            source,
            object::UNTYPED,
            size.into(),
            2,
            target,
        ));
    }

    fn clear_device(&mut self, node: DeviceNode) {
        must(kernel::revoke(self.device(node)));
    }

    fn make_device_pages(&mut self, node: DeviceNode, first: DevicePage, count: u16) {
        let target = slots::device_page(first);
        let source = self.device(node);
        must(kernel::retype(
            source,
            object::PAGE,
            0,
            count.into(),
            target,
        ));
    }

    fn map_device(&mut self, page: DevicePage, place: Place, address: u64, access: DeviceAccess) {
        let access = match access {
            DeviceAccess::Registers => rights::READ | rights::WRITE,
            DeviceAccess::Combine => rights::READ | rights::WRITE | COMBINE,
        };
        let space = slots::part(place, Part::Space);
        must(kernel::map_page(
            slots::device_page(page),
            space,
            address,
            access,
        ));
    }

    fn unmap_device(&mut self, page: DevicePage) {
        must(kernel::unmap(slots::device_page(page)));
    }

    fn has_iommu(&self) -> bool {
        self.has_iommu
    }

    fn can_limit(&self, device: pci::Place) -> bool {
        // The kernel looks at the device before it looks at the slot. This one is empty, so the
        // call never changes anything.
        match kernel::connect_device(DEVICES, device.0.into(), TEMPORARY.raw()) {
            Err(abi::Error::EmptySlot) => true,
            result => {
                assert_eq!(result, Err(abi::Error::InvalidDevice), "a wrong answer");
                false
            }
        }
    }

    fn make_copy_table(&mut self, chunk: Chunk) {
        let target = self.rooms.copy_table(chunk);
        let source = slots::chunk(chunk);
        must(kernel::retype(source, object::CAP_TABLE, 14, 1, target));
    }

    fn make_device_space(&mut self, block: Frame) {
        make(block, object::DEVICE_SPACE, 0, slots::made(block));
    }

    fn map_device_table(&mut self, block: Frame, space: Frame, address: u64) {
        let table = slots::made(block);
        make(block, object::PAGE_TABLE, 0, table);
        must(kernel::map_table(table, slots::made(space), address));
    }

    fn connect_device(&mut self, device: pci::Place, space: Frame) {
        let space = slots::made(space).raw();
        must(kernel::connect_device(DEVICES, device.0.into(), space));
    }

    fn disconnect_device(&mut self, device: pci::Place) {
        must(kernel::connect_device(DEVICES, device.0.into(), 0));
    }

    fn map_for_device(&mut self, page: Frame, copy: DeviceCopy, space: Frame, address: u64) {
        let access = rights::READ | rights::WRITE;
        let copy = self.rooms.device_copy(copy);
        must(kernel::copy(slots::made(page), copy, access, 0));
        must(kernel::map_page(copy, slots::made(space), address, access));
    }
}

impl ProgramMachine for Real {
    fn has_avx512(&self) -> bool {
        self.has_avx512
    }

    fn can_protect(&self) -> bool {
        self.can_protect
    }

    fn make_thread(&mut self, frame: Frame, place: Place, thread: NewThread) {
        let slot = slots::part(place, Part::Thread);
        make(
            frame,
            object::THREAD,
            if thread.avx512 { 12 } else { 11 },
            slot,
        );
        must(kernel::attach(slot, 1, slots::part(place, Part::Table)));
        must(kernel::attach(slot, 2, slots::part(place, Part::Space)));
        self.rename_thread(place, thread.number, thread.priority);
    }

    fn rename_thread(&mut self, place: Place, number: ProgramNumber, priority: Priority) {
        let slot = slots::part(place, Part::Thread);
        let badge = Badge::Fault {
            program: number,
            thread: ThreadNumber::default(),
        };
        must(kernel::copy(
            ENDPOINT,
            TEMPORARY,
            rights::WRITE,
            badge.raw(),
        ));
        // What the slot has held before is deleted.
        must(kernel::attach(slot, 3, TEMPORARY));
        // The Thread keeps its copy.
        must(kernel::delete(TEMPORARY));
        must(kernel::set_priority(slot, priority.get()));
    }

    fn distrust(&mut self, place: Place) {
        // If the kernel refuses, the root program stops, so the Thread never runs without its mark.
        must(kernel::distrust(slots::part(place, Part::Thread)));
    }

    fn give_root(&mut self, place: Place, number: ProgramNumber) {
        let kept = slots::part(place, Part::Root);
        let badge = Badge::Request(number).raw();
        must(kernel::copy(ENDPOINT, kept, SEND, badge));
        give(kept, place, ROOT_SLOT);
    }

    fn take_root(&mut self, place: Place) {
        take_back(slots::part(place, Part::Root));
    }

    fn give_ports(&mut self, place: Place, ports: PortRange) {
        let kept = slots::part(place, Part::Ports);
        let all = SlotName::own(BootInfo::PORTS);
        must(kernel::narrow(all, kept, ports.first(), ports.count()));
        give(kept, place, PORTS_SLOT);
    }

    fn take_ports(&mut self, place: Place) {
        take_back(slots::part(place, Part::Ports));
    }

    fn give_more_ports(&mut self, place: Place, index: usize, ports: PortRange) {
        let kept = slots::more_ports(place, index);
        let all = SlotName::own(BootInfo::PORTS);
        must(kernel::narrow(all, kept, ports.first(), ports.count()));
        give(kept, place, slot_at(&MORE_PORTS_SLOTS, index));
    }

    fn take_more_ports(&mut self, place: Place, index: usize) {
        take_back(slots::more_ports(place, index));
    }

    fn give_interrupt(&mut self, place: Place, index: usize, interrupt: Interrupt) {
        let kept = slots::interrupt(place, index);
        let all = SlotName::own(BootInfo::INTERRUPTS);
        must(kernel::narrow(all, kept, interrupt.get(), 1));
        give(kept, place, slot_at(&INTERRUPT_SLOTS, index));
    }

    fn take_interrupt(&mut self, place: Place, index: usize) {
        take_back(slots::interrupt(place, index));
    }

    fn interrupt_message(&mut self, interrupt: MessageInterrupt, device: pci::Place) -> (u64, u64) {
        let all = SlotName::own(BootInfo::INTERRUPTS);
        let number = interrupt.get().get();
        let message = kernel::message_of(all, number, DEVICES, device.0.into());
        must(message.map(drop));
        message.unwrap_or_default()
    }

    fn set_share(&mut self, share: ShareNumber, amount: Amount) {
        must(kernel::set_share(SHARES, share.get(), amount.get()));
    }

    fn end_share(&mut self, share: ShareNumber) {
        must(kernel::set_share(SHARES, share.get(), 0));
    }

    fn use_share(&mut self, place: Place, share: ShareNumber) {
        let thread = slots::part(place, Part::Thread);
        must(kernel::use_share(thread, SHARES, share.get()));
    }

    fn time_used(&self, share: ShareNumber) -> u64 {
        let time = kernel::time_used(SHARES, share.get());
        must(time.map(drop));
        time.unwrap_or(0)
    }

    fn start(&mut self, place: Place, start: StartAddress, stack: u64, argument: u64) {
        let thread = slots::part(place, Part::Thread);
        must(kernel::set_registers(thread, start.get(), stack, argument));
        must(kernel::start(thread));
    }

    fn make_endpoint(&mut self, frame: Frame, place: Place) {
        let endpoint = slots::part(place, Part::Endpoint);
        make(frame, object::ENDPOINT, 0, endpoint);
        let receive = slots::part(place, Part::Receive);
        must(kernel::copy(endpoint, receive, rights::READ, 0));
    }

    fn make_object(&mut self, frame: Frame, place: Place, index: usize, kind: ObjectKind) {
        let kind = match kind {
            ObjectKind::Notification => object::NOTIFICATION,
            ObjectKind::Reply => object::REPLY,
        };
        make(frame, kind, 0, slots::object(place, index));
    }

    fn connect(&mut self, connection: Connection, server: Place, number: ProgramNumber) {
        let endpoint = slots::part(server, Part::Endpoint);
        let kept = slots::connection(connection);
        must(kernel::copy(
            endpoint,
            kept,
            SEND,
            Badge::Request(number).raw(),
        ));
    }

    fn disconnect(&mut self, connection: Connection) {
        take_back(slots::connection(connection));
    }

    fn keep_arrived(&mut self, place: Place) -> Result<(), CannotSignal> {
        kernel::signal(ARRIVED).map_err(|_| CannotSignal)?;
        let kept = slots::part(place, Part::Notification);
        must(kernel::delete(kept));
        // Nobody can have taken it back since the signal, because no program has run.
        must(kernel::move_cap(ARRIVED, kept));
        Ok(())
    }

    fn signal(&mut self, place: Place) -> Result<(), CannotSignal> {
        let kept = slots::part(place, Part::Notification);
        kernel::signal(kept).map_err(|_| {
            must(kernel::delete(kept));
            CannotSignal
        })
    }

    fn drop_notification(&mut self, place: Place) {
        must(kernel::delete(slots::part(place, Part::Notification)));
    }

    fn discard_arrived(&mut self) {
        must(kernel::delete(ARRIVED));
    }
}
