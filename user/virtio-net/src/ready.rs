//! Getting the card ready, as sections 3.1.1 and 5.1.5 of the specification say.

use protocol::network_cards::{CardNumber, MAX_PACKET, MIN_PACKET};
use protocol::pci::Width;
use runtime::root::{Root, RootCalls};
use virtio::{ACCESS_PLATFORM, Device, Kind, Notify, VERSION_1};

use crate::driver::Driver;
use crate::hardware::Hardware;
use crate::outcome::End;
use crate::queue::{Direction, MOST_BYTES, MOST_PLACES, PLACE_SIZE, Queue};
use crate::trouble::Trouble;

/// How long the card may take for a reset, or to send something, in millionths of a second.
pub const TIME_LIMIT: u64 = 5_000_000;

/// How long the driver waits between two looks at a card in a reset, in thousandths of a second.
const STEP: u32 = 10;

/// What this driver is for. The first 6 bytes of the settings are the number of the card.
const KIND: Kind = Kind {
    models: [0x1041, 0x1000],
    smallest: 6,
};

/// The settings of the card: whether the cable is plugged in.
const STATUS: u64 = 6;
/// The bit for that.
const HAS_CABLE: u32 = 1 << 0;
/// The size of the largest packet, without the 14 bytes at its front.
const MTU: u64 = 10;

/// Feature: the card names the size of the largest packet.
const HAS_MTU: u64 = 1 << 3;
/// Feature: the card has a number.
const HAS_NUMBER: u64 = 1 << 5;
/// Feature: the card says whether the cable is plugged in.
const HAS_STATUS: u64 = 1 << 16;

/// The least that every network must take, without the 14 bytes.
const LEAST_MTU: u32 = 576;

/// A queue that the card uses, and how to tell it of something new there.
#[derive(Debug)]
pub struct Line {
    /// The queue.
    pub queue: Queue,
    /// Tells the card.
    pub notify: Notify,
}

/// A card that works.
#[derive(Debug)]
pub struct Ready {
    /// Its number.
    pub card: CardNumber,
    /// The largest packet that the network takes, with everything that a packet has.
    pub largest: u64,
    /// Whether it says if the cable is plugged in.
    pub shows_cable: bool,
    /// The queue to receive. The card has all its places.
    pub receive: Line,
    /// The queue to send. The driver has all its places.
    pub send: Line,
}

/// Only resets the card. The driver never switches it on, and uses no interrupt.
///
/// The result is [`End::Done`] only if the card has finished the reset.
pub fn reset(hardware: impl Hardware) -> End {
    let mut device = Device::new(hardware, KIND);
    match reset_device(&mut device) {
        Ok(()) => End::Done,
        Err(trouble) => {
            report(&mut device, trouble);
            match trouble.end() {
                // Whatever has kept the driver from the reset, the card can still write to RAM.
                End::Unusable => End::Broken,
                end => end,
            }
        }
    }
}

/// Resets the card and gets it ready. The interrupt is connected already, and wakes the program.
///
/// The first call of [`Driver::handle`] should follow at once. The driver has not talked to `net`
/// before.
///
/// # Errors
/// All apart from [`End::Done`]. The log has the reason then.
pub fn start<H: Hardware>(root: &Root<impl RootCalls>, hardware: H) -> Result<Driver<H>, End> {
    let mut device = Device::new(hardware, KIND);
    if let Err(trouble) = reset_device(&mut device) {
        report(&mut device, trouble);
        return Err(trouble.end());
    }
    match set_up(root, &mut device) {
        Ok(ready) => Ok(Driver::new(device, ready)),
        Err(trouble) => Err(end(&mut device, trouble)),
    }
}

/// Ends the work with a card that has finished a reset before. Writes the reason to the log, and
/// resets the card once more. Returns how the program ends.
pub fn end<H: Hardware>(device: &mut Device<H>, trouble: Trouble) -> End {
    report(device, trouble);
    match (reset_device(device), trouble.end()) {
        // The other codes say that the card is quiet, or say nothing about that.
        (Err(_), End::Unusable) => End::Broken,
        (_, end) => end,
    }
}

/// Writes the reason for the end to the log.
fn report<H: Hardware>(device: &mut Device<H>, trouble: Trouble) {
    device
        .hardware()
        .log(format_args!("ERROR virtio-net: {trouble}"));
}

/// Resets the card, and waits until that is done.
fn reset_device<H: Hardware>(device: &mut Device<H>) -> Result<(), Trouble> {
    device.begin_reset()?;
    let begin = device.hardware().now();
    loop {
        // The time first, so that the card gets a last look after it.
        let passed = device.hardware().now().saturating_sub(begin);
        if device.is_reset() {
            return Ok(());
        }
        if passed >= TIME_LIMIT {
            return Err(Trouble::NoReset);
        }
        device.hardware().pause(STEP);
    }
}

/// Gets a card ready that has finished its reset.
fn set_up<H: Hardware>(
    root: &Root<impl RootCalls>,
    device: &mut Device<H>,
) -> Result<Ready, Trouble> {
    let (offered, own_size) = device.greet(MTU + 2)?;
    if offered & HAS_NUMBER == 0 {
        return Err(Trouble::NoNumber);
    }
    // With an IOMMU, `greet` has checked that the card offers the last one. Without, a card that
    // offers it can still refuse a driver that leaves it out.
    let mut accepted = VERSION_1 | HAS_NUMBER | (offered & ACCESS_PLATFORM);
    // Without the register for it, neither of the other two can be read.
    if own_size >= STATUS + 2 {
        accepted |= offered & HAS_STATUS;
    }
    let mut largest = MAX_PACKET as u64;
    if offered & HAS_MTU != 0 && own_size >= MTU + 2 {
        // Section 3.1.1 allows to read this before both have agreed.
        let mtu = device.read_own(MTU, Width::Two);
        let size = u64::from(mtu) + MIN_PACKET as u64;
        if mtu < LEAST_MTU {
            return Err(Trouble::SmallPackets(mtu));
        }
        if size <= largest {
            accepted |= HAS_MTU;
            largest = size;
        }
    }
    device.agree(accepted)?;
    device.switch_on()?;

    let number = device.read_steady(|device| {
        [0, 1, 2, 3, 4, 5].map(|place| {
            let [byte, ..] = device.read_own(place, Width::One).to_le_bytes();
            byte
        })
    })?;
    let card = CardNumber::from_bytes(number).ok_or(Trouble::NoNumber)?;

    let mut receive = add_queue(root, device, 0, Direction::Receive)?;
    let send = add_queue(root, device, 1, Direction::Send)?;
    while let Some(place) = receive.queue.free_place() {
        receive.queue.give(place, &[0; PLACE_SIZE], MOST_BYTES)?;
    }
    receive.queue.publish()?;
    device.begin()?;
    device.notify(receive.notify);
    Ok(Ready {
        card,
        largest,
        shows_cable: accepted & HAS_STATUS != 0,
        receive,
        send,
    })
}

/// Makes a queue, and tells the card where it is.
fn add_queue<H: Hardware>(
    root: &Root<impl RootCalls>,
    device: &mut Device<H>,
    number: u16,
    direction: Direction,
) -> Result<Line, Trouble> {
    let size = MOST_PLACES.min(device.queue_size(number)?);
    if size == 0 {
        return Err(Trouble::NoQueue);
    }
    let queue = Queue::new(root, direction, size)?;
    let notify = device.add_queue(number, size, queue.addresses())?;
    Ok(Line { queue, notify })
}

/// Returns whether the cable is plugged in. The card shows that.
pub fn read_cable<H: Hardware>(device: &Device<H>) -> bool {
    device.read_own(STATUS, Width::Two) & HAS_CABLE != 0
}
