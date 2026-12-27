//! What happens each time something wakes the program.
//!
//! [`Driver::handle`] does one round, and never waits: it looks at the card, talks to `net`, takes
//! what has arrived, and gives the card what there is to send. A round has at most 64 packets in each
//! direction. So nobody can keep the driver in it, however many packets come.

use protocol::network_cards::{
    CardNumber, FIRST_TO_SEND, MAX_PACKET, MIN_PACKET, PACKET_START, PLACE_SIZE as BUFFER_PLACE,
};
use virtio::Device;

use crate::hardware::{Hardware, Signals};
use crate::outcome::End;
use crate::queue::{HEADER_SIZE, MOST_BYTES, PLACE_SIZE};
use crate::ready::{Line, Ready, TIME_LIMIT, end, read_cable};
use crate::server::{Net, Offer};
use crate::trouble::Trouble;

/// What the program does before the next call of [`Driver::handle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// It waits for a signal, as long as that takes.
    Wait,
    /// It calls again without waiting, with the signals that have come already. There is more to
    /// send.
    Again,
    /// It calls again after a short pause, such as 20 ms, without signals. Something is due at a
    /// certain time, and there is no clock that would wake the program then.
    Soon,
}

/// The driver, with a card that works.
#[derive(Debug)]
pub struct Driver<H: Hardware> {
    /// The card, and everything else outside.
    device: Device<H>,
    /// The number of the card.
    card: CardNumber,
    /// The largest packet that the network takes.
    largest: u64,
    /// Whether the card says if the cable is plugged in.
    shows_cable: bool,
    /// The queue to receive.
    receive: Line,
    /// The queue to send.
    send: Line,
    /// How far the driver is with `net`.
    net: Net,
    /// Since when all places for sending are full and none has got free, with the cable plugged in.
    stuck: Option<u64>,
    /// When the alarm comes that is set, or something earlier that was due then.
    alarm: Option<u64>,
}

impl<H: Hardware> Driver<H> {
    /// Begins with a card that is ready.
    pub(crate) fn new(mut device: Device<H>, ready: Ready) -> Self {
        let Ready {
            card,
            largest,
            shows_cable,
            receive,
            send,
        } = ready;
        device.hardware().log(format_args!(
            "virtio-net: the card {card}, for packets with up to {largest} bytes"
        ));
        let now = device.hardware().now();
        Self {
            device,
            card,
            largest,
            shows_cable,
            receive,
            send,
            net: Net::Lost { again: now },
            stuck: None,
            alarm: None,
        }
    }

    /// Returns what the driver has from outside.
    pub const fn hardware(&mut self) -> &mut H {
        self.device.hardware()
    }

    /// Does one round. The program calls this once after [`start`](crate::start), and then each time
    /// something has woken it, also an interrupt of the card.
    ///
    /// # Errors
    /// [`End::Broken`]. The log has the reason then, and the driver has reset the card. It must not
    /// be used any more.
    pub fn handle(&mut self, signals: Signals) -> Result<Next, End> {
        self.round(signals)
            .map_err(|trouble| end(&mut self.device, trouble))
    }

    /// Does one round.
    fn round(&mut self, signals: Signals) -> Result<Next, Trouble> {
        if signals.alarm || signals.clock_ended {
            self.alarm = None;
        }
        if signals.net_ended {
            self.net.end(self.device.hardware());
        }
        if let Net::Serving(serving) = &mut self.net {
            serving.has_signalled |= signals.net_signalled;
        }

        if !self.device.is_working() {
            return Err(Trouble::Stopped);
        }
        let offer = Offer {
            card: self.card,
            largest: self.largest,
            has_cable: self.has_cable(),
        };
        let has_sent = self.take_sent()?;
        self.net.meet(self.device.hardware(), offer);
        let arrived = self.take_arrived()?;
        let room = self.send.queue.room().into();
        let hardware = self.device.hardware();
        let count = self.net.exchange(hardware, arrived, room);
        self.send(count)?;

        let has_new_room = self.check_progress(offer.has_cable, has_sent)?;
        let is_full = self.send.queue.room() == 0;
        // A server that says there is more, but gives nothing, does not get another round for that.
        if (count > 0 || has_new_room) && self.net.has_more() && !is_full {
            return Ok(Next::Again);
        }
        Ok(self.plan())
    }

    /// Returns whether the cable is plugged in, as far as anybody can know.
    fn has_cable(&self) -> bool {
        !self.shows_cable || read_cable(&self.device)
    }

    /// Takes back the places whose packets the card has sent. Returns whether there were any.
    fn take_sent(&mut self) -> Result<bool, Trouble> {
        let mut has_sent = false;
        // The card writes nothing there, so whatever it says about the length means nothing.
        while self.send.queue.take_back()?.is_some() {
            has_sent = true;
        }
        Ok(has_sent)
    }

    /// Takes the packets that have arrived, and gives their places back to the card. If `net` has the
    /// card, they go into its buffer. Otherwise they are dropped. Returns how many are in the buffer.
    fn take_arrived(&mut self) -> Result<u64, Trouble> {
        let is_wanted = matches!(self.net, Net::Serving(_));
        let queue = &mut self.receive.queue;
        let mut places = 0_u64;
        let mut count = 0;
        // The card gets no place back before all are taken. So there are at most 64.
        while let Some((place, written)) = queue.take_back()? {
            places |= 1 << place;
            let written = usize::try_from(written).map_err(|_| Trouble::Nonsense)?;
            if !(HEADER_SIZE..=MOST_BYTES).contains(&written) {
                return Err(Trouble::Nonsense);
            }
            let length = written - HEADER_SIZE;
            if !is_wanted || length < MIN_PACKET {
                continue;
            }
            let mut bytes = [0; PLACE_SIZE];
            let arrived = bytes.get_mut(..written).ok_or(Trouble::Nonsense)?;
            queue.read(place, arrived)?;
            let packet = arrived.get(HEADER_SIZE..).ok_or(Trouble::Nonsense)?;
            #[cfg(feature = "testing")]
            crash_if_asked(packet);
            // The whole place, so that nothing of an older packet stays there.
            let place = in_buffer(packet).ok_or(Trouble::Nonsense)?;
            self.device
                .hardware()
                .write_buffer(count * BUFFER_PLACE, &place);
            count += 1;
        }
        if places == 0 {
            return Ok(0);
        }
        while places != 0 {
            let place = u16::try_from(places.trailing_zeros()).map_err(|_| Trouble::Nonsense)?;
            // With zeros. If the card says that it has written more than it has, nothing of an older
            // packet is there.
            queue.give(place, &[0; PLACE_SIZE], MOST_BYTES)?;
            places &= places - 1;
        }
        queue.publish()?;
        self.device.notify(self.receive.notify);
        Ok(count)
    }

    /// Gives the card so many packets that are in the buffer of `net`. There is room for them.
    fn send(&mut self, count: u64) -> Result<(), Trouble> {
        let mut has_new = false;
        for number in 0..count {
            // `net` can change its buffer at any time. So the driver copies the place once, and uses
            // only the copy.
            let mut copy = [0; PLACE_SIZE];
            let place = (FIRST_TO_SEND + number) * BUFFER_PLACE;
            self.device.hardware().read_buffer(place, &mut copy);
            let Some((bytes, length)) = for_card(&copy, self.largest) else {
                continue;
            };
            let queue = &mut self.send.queue;
            let place = queue.free_place().ok_or(Trouble::Nonsense)?;
            queue.give(place, &bytes, length)?;
            has_new = true;
        }
        if has_new {
            self.send.queue.publish()?;
            self.device.notify(self.send.notify);
        }
        Ok(())
    }

    /// Checks that the card sends something, if all places are full and it has a cable. The round has
    /// found out before whether it has a cable, and whether it has sent something.
    ///
    /// Returns whether the card has sent something since then.
    fn check_progress(&mut self, has_cable: bool, has_sent: bool) -> Result<bool, Trouble> {
        if self.send.queue.room() > 0 || !has_cable {
            self.stuck = None;
            return Ok(false);
        }
        let now = self.device.hardware().now();
        let since = *self.stuck.get_or_insert(now);
        if has_sent {
            self.stuck = Some(now);
        } else if now.saturating_sub(since) >= TIME_LIMIT {
            // `net` can have taken long for its answer. So the card gets a last look after the time.
            let has_sent = self.take_sent()?;
            if !has_sent && self.has_cable() {
                return Err(Trouble::Stuck);
            }
            self.stuck = None;
            return Ok(has_sent);
        }
        Ok(false)
    }

    /// Makes sure that something wakes the program when the next thing is due.
    fn plan(&mut self) -> Next {
        let limit = self.stuck.map(|since| since.saturating_add(TIME_LIMIT));
        let Some(due) = limit.into_iter().chain(self.net.due()).min() else {
            return Next::Wait;
        };
        if self.alarm.is_some_and(|alarm| alarm <= due) {
            return Next::Wait;
        }
        let hardware = self.device.hardware();
        let now = hardware.now();
        let rest = due.saturating_sub(now).div_ceil(1_000).max(1);
        if hardware.set_alarm(u32::try_from(rest).unwrap_or(u32::MAX)) {
            self.alarm = Some(due);
            return Next::Wait;
        }
        self.alarm = None;
        // Nobody would wake the program, so it must not wait, however long this lasts.
        Next::Soon
    }
}

/// Returns a place of the buffer with this packet: its length, and zeros around it.
fn in_buffer(packet: &[u8]) -> Option<[u8; PLACE_SIZE]> {
    let mut place = [0; PLACE_SIZE];
    let length = u16::try_from(packet.len()).ok()?;
    place.get_mut(..2)?.copy_from_slice(&length.to_le_bytes());
    let start = usize::try_from(PACKET_START).ok()?;
    let end = start.checked_add(packet.len())?;
    place.get_mut(start..end)?.copy_from_slice(packet);
    Some(place)
}

/// Returns what the card gets for a packet at this place of the buffer, and how many bytes of that it
/// may read. The rest is zeros. `None` if no packet can have this length, or if it is larger than the
/// largest one that the network takes.
fn for_card(place: &[u8; PLACE_SIZE], largest: u64) -> Option<([u8; PLACE_SIZE], usize)> {
    let [low, high, ..] = *place;
    let length = usize::from(u16::from_le_bytes([low, high]));
    if !(MIN_PACKET..=MAX_PACKET).contains(&length) || length as u64 > largest {
        return None;
    }
    let start = usize::try_from(PACKET_START).ok()?;
    let packet = place.get(start..start + length)?;
    let mut bytes = [0; PLACE_SIZE];
    let end = HEADER_SIZE + length;
    bytes.get_mut(HEADER_SIZE..end)?.copy_from_slice(packet);
    Some((bytes, end))
}

/// Panics at a packet of the protocol 0x88b5, which is kept free for experiments, with the name of
/// this program behind it. So a test of the whole system can see what `init` does then.
#[cfg(feature = "testing")]
#[expect(clippy::panic, reason = "the test asks for a crash")]
fn crash_if_asked(packet: &[u8]) {
    let is_asked = packet
        .get(12..)
        .is_some_and(|rest| rest.starts_with(b"\x88\xb5virtio-net crash"));
    if is_asked {
        panic!("a packet has asked for it");
    }
}
